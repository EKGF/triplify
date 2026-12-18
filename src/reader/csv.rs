//! CSV / TSV: every field is an `xsd:string`, empty fields are absent.
//!
//! Each file's dialect (encoding, delimiter, quote) is read from its first
//! bytes, recorded as its `csvw:dialect`, and its text decoded to UTF-8; text
//! invalid in its encoding fails the source (see [`crate::dialect`]).
//!
//! A partitioned dataset's parts are read in order into one view. With a
//! header row, every part repeats it: the first part's names the columns,
//! and every other part's must be identical, byte for byte.

use {
    super::{PartInput, TableBuilder},
    crate::{
        dialect::{CsvDialect, CsvOptions, Decoding, Delimiter},
        emit::{CellValue, Header, SourceEmitter},
        iri::ViewNumber,
        s3::S3Store,
    },
    anyhow::Context as _,
    futures::StreamExt,
    std::sync::Arc,
    tokio::io::AsyncReadExt as _,
};

/// Which delimited format, by extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// `.csv`: the delimiter is read from the file.
    Csv,
    /// `.tsv`: tab-delimited.
    Tsv,
}

impl Format {
    fn default_delimiter(self) -> Delimiter {
        match self {
            Self::Csv => Delimiter::COMMA,
            Self::Tsv => Delimiter::TAB,
        }
    }
}

pub async fn read(
    parts: &[PartInput],
    format: Format,
    options: CsvOptions,
    store: &Arc<S3Store>,
    mut emitter: SourceEmitter,
) -> anyhow::Result<SourceEmitter> {
    {
        let mut view = emitter.view(ViewNumber(1), None)?;
        let header = view.header();
        let mut table = TableBuilder::new(&mut view, header);
        let mut cursor = Cursor {
            format,
            options,
            dialect: None,
            header,
            next_row: 0,
            names: None,
        };
        for part in parts {
            table.set_part(part.node())?;
            cursor.feed(part, store, &mut table).await?;
        }
        table.set_part(None)?;
        table.finish()?;
        let mut pending = view.take_suggestions();
        while view.emit_suggestions(&mut pending) {
            view.out().flush_if_full().await?;
        }
    }
    emitter.out().flush().await?;
    Ok(emitter)
}

/// Where the next part's rows go in the view.
struct Cursor {
    format:   Format,
    options:  CsvOptions,
    /// The first part's dialect; every other part must have the same.
    dialect:  Option<CsvDialect>,
    header:   Header,
    /// The physical row the next data record is fed as.
    next_row: u64,
    /// The header record of the first part that had one.
    names:    Option<csv_async::ByteRecord>,
}

impl Cursor {
    async fn feed(
        &mut self,
        part: &PartInput,
        store: &Arc<S3Store>,
        table: &mut TableBuilder<'_, '_>,
    ) -> anyhow::Result<()> {
        let mut input = part.open_text(store).await?;
        let mut head = Vec::with_capacity(CsvDialect::HEAD_BYTES);
        (&mut input)
            .take(CsvDialect::HEAD_BYTES as u64)
            .read_to_end(&mut head)
            .await
            .with_context(|| format!("cannot read {}", part.label()))?;
        let dialect = CsvDialect::sniff(
            &head,
            self.format.default_delimiter(),
            self.format == Format::Csv,
            self.options,
        )
        .with_context(|| part.label())?;
        match self.dialect {
            None => self.dialect = Some(dialect),
            Some(first) => {
                anyhow::ensure!(
                    first == dialect,
                    "{}: dialect {dialect:?} differs from the first part's \
                     {first:?}",
                    part.label()
                )
            },
        }
        dialect.describe(
            part.file(),
            part.dialect(),
            self.header == Header::FirstRow,
            table.view().out(),
        );
        let text = Decoding::new(
            std::io::Cursor::new(head).chain(input),
            dialect.encoding,
        );
        let mut reader = csv_async::AsyncReaderBuilder::new()
            .delimiter(dialect.delimiter.byte())
            .quote(dialect.quote)
            .has_headers(false)
            .flexible(true)
            .create_reader(text);
        let mut records = reader.byte_records();
        let mut first = true;
        while let Some(record) = records.next().await {
            let record = record.with_context(|| part.label())?;
            if first {
                first = false;
                if self.header == Header::FirstRow {
                    match &self.names {
                        None => self.names = Some(record.clone()),
                        Some(names) => {
                            anyhow::ensure!(
                                names.iter().eq(record.iter()),
                                "{}: header {:?} differs from the first \
                                 part's {:?}",
                                part.label(),
                                Fields(&record),
                                Fields(names),
                            );
                            continue;
                        },
                    }
                }
            }
            for (col, field) in record.iter().enumerate() {
                if field.is_empty() {
                    continue;
                }
                // Decoded text is valid UTF-8, and the delimiter and quote
                // are ASCII, so every field is too.
                let text = std::str::from_utf8(field)?.to_owned();
                table.cell(
                    self.next_row,
                    u32::try_from(col)?,
                    CellValue::Text(text),
                )?;
            }
            self.next_row += 1;
            table.view().out().flush_if_full().await?;
        }
        Ok(())
    }
}

/// A record's fields as text, for error messages.
struct Fields<'a>(&'a csv_async::ByteRecord);

impl std::fmt::Debug for Fields<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list()
            .entries(self.0.iter().map(String::from_utf8_lossy))
            .finish()
    }
}
