//! CSV / TSV: every field is an `xsd:string`, empty fields are absent.
//!
//! A partitioned dataset's parts are read in order into one view. With a
//! header row, every part repeats it: the first part's names the columns,
//! and every other part's must be identical, byte for byte.

use {
    super::{PartInput, TableBuilder},
    crate::{
        emit::{CellValue, Header, SourceEmitter},
        iri::ViewNumber,
        s3::S3Store,
    },
    futures::StreamExt,
    std::sync::Arc,
};

const BOM: &[u8] = b"\xEF\xBB\xBF";

pub async fn read(
    parts: &[PartInput],
    delimiter: u8,
    store: &Arc<S3Store>,
    mut emitter: SourceEmitter,
) -> anyhow::Result<SourceEmitter> {
    {
        let mut view = emitter.view(ViewNumber(1), None);
        let header = view.header();
        let mut table = TableBuilder::new(&mut view, header);
        let mut cursor = Cursor { delimiter, header, next_row: 0, names: None };
        for part in parts {
            table.view().set_part(part.node());
            cursor.feed(part, store, &mut table).await?;
        }
        table.view().set_part(None);
        table.finish();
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
    delimiter: u8,
    header:    Header,
    /// The physical row the next data record is fed as.
    next_row:  u64,
    /// The header record of the first part that had one.
    names:     Option<csv_async::ByteRecord>,
}

impl Cursor {
    async fn feed(
        &mut self,
        part: &PartInput,
        store: &Arc<S3Store>,
        table: &mut TableBuilder<'_, '_>,
    ) -> anyhow::Result<()> {
        let input = part.open_text(store).await?;
        let mut reader = csv_async::AsyncReaderBuilder::new()
            .delimiter(self.delimiter)
            .has_headers(false)
            .flexible(true)
            .create_reader(input);
        let mut records = reader.byte_records();
        let mut first = true;
        while let Some(record) = records.next().await {
            let mut record = record?;
            if first {
                first = false;
                if let Some(f) = record.get(0).and_then(|f| f.strip_prefix(BOM))
                {
                    let mut stripped = csv_async::ByteRecord::new();
                    stripped.push_field(f);
                    for field in record.iter().skip(1) {
                        stripped.push_field(field);
                    }
                    record = stripped;
                }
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
                let text = String::from_utf8_lossy(field).into_owned();
                table.cell(
                    self.next_row,
                    u32::try_from(col)?,
                    CellValue::Text(text),
                );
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
