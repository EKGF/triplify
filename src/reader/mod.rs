//! Format readers. Each reader walks its input once, in physical order, and
//! feeds cells into a [`TableBuilder`]; nothing is mapped or interpreted.

mod arrow;
mod avro;
mod csv;
mod json;
mod mysql_dump;
mod native;
mod orc;
mod parquet;
mod pg_dump;
mod ranged;
mod spreadsheet;
mod xml;

use {
    crate::{
        dialect::CsvOptions,
        emit::{CellValue, Header, Node, SourceEmitter, ViewEmitter},
        formula::{Formula, R1C1},
        iri::{ColumnNumber, ContentDigest, FileIris, RowNumber},
        s3::{S3Store, S3Url},
        source::{Input, Origin, Source, SourceKind},
        temporal::XsdLexical as _,
    },
    anyhow::Context as _,
    async_fs_io::{AsyncFile, BlockingFs},
    oxrdf::NamedNode,
    std::{
        collections::{BTreeMap, BTreeSet},
        sync::Arc,
    },
    tokio::io::AsyncRead,
};

/// The SQL dump formats a `.sql` file can be, told apart by the comment
/// each dump tool writes in its first lines. Other `.sql` files, such as
/// migrations and schemas, are not sources.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SqlDialect {
    Postgres,
    Mysql,
}

impl SqlDialect {
    /// How many leading bytes of a compressed file are decompressed for
    /// [`Self::HEAD_BYTES`] of content.
    const COMPRESSED_HEAD_BYTES: u64 = 64 * 1024;
    /// How many leading bytes [`Self::sniff`] looks at.
    pub const HEAD_BYTES: u64 = 4096;

    /// The dump format of a file starting with `head`, if any.
    pub fn sniff(head: &[u8]) -> Option<Self> {
        if pg_dump::has_signature(head) {
            Some(Self::Postgres)
        } else if mysql_dump::has_signature(head) {
            Some(Self::Mysql)
        } else {
            None
        }
    }

    /// The dump format of a file whose first stored bytes are `raw`, if any;
    /// a compressed file's head is decompressed first.
    fn sniff_stored(name: &str, raw: &[u8]) -> Option<Self> {
        match crate::compression::Compression::of_name(name) {
            Some((c, _)) => {
                Self::sniff(&c.head(raw, Self::HEAD_BYTES as usize))
            },
            None => Self::sniff(raw),
        }
    }

    fn stored_head_bytes(name: &str) -> u64 {
        if crate::compression::Compression::of_name(name).is_some() {
            Self::COMPRESSED_HEAD_BYTES
        } else {
            Self::HEAD_BYTES
        }
    }

    /// The dump format of the local file at `path`, if any.
    pub fn of_file(fs: &BlockingFs, path: &std::path::Path) -> Option<Self> {
        use std::io::Read as _;
        let name = path.file_name()?.to_str()?;
        let mut head = Vec::new();
        fs.open(path)
            .ok()?
            .take(Self::stored_head_bytes(name))
            .read_to_end(&mut head)
            .ok()?;
        Self::sniff_stored(name, &head)
    }

    /// The dump format of the S3 object at `url`, read from its first bytes.
    pub async fn of_object(
        store: &S3Store,
        url: &S3Url,
    ) -> anyhow::Result<Option<Self>> {
        let meta = store.head(url).await?;
        let end = meta.size.min(Self::stored_head_bytes(url.file_name()));
        if end == 0 {
            return Ok(None);
        }
        let head = store
            .get(url, &meta, Some((0, end)))
            .await?
            .collect()
            .await?
            .into_bytes();
        Ok(Self::sniff_stored(url.file_name(), &head))
    }

    pub fn kind(self) -> SourceKind {
        match self {
            Self::Postgres => SourceKind::PgDump,
            Self::Mysql => SourceKind::MysqlDump,
        }
    }
}

/// Read `input` completely, emitting into `emitter`.
pub async fn read(
    input: &Input,
    emitter: SourceEmitter,
    store: &Arc<S3Store>,
    options: CsvOptions,
) -> anyhow::Result<SourceEmitter> {
    match input {
        Input::File(source) => read_file(source, emitter, store, options).await,
        Input::Dataset(dataset) => {
            let parts = dataset
                .parts()
                .iter()
                .map(|p| {
                    let iris = emitter.iris().part(p.number());
                    let node = Arc::new(iris.file());
                    PartInput::new(p.source().clone(), Some(node), &iris)
                })
                .collect::<Vec<_>>();
            read_parts(dataset.kind(), parts, emitter, store, options).await
        },
    }
}

/// Read one or more parts of a tabular format into one view.
async fn read_parts(
    kind: SourceKind,
    parts: Vec<PartInput>,
    emitter: SourceEmitter,
    store: &Arc<S3Store>,
    options: CsvOptions,
) -> anyhow::Result<SourceEmitter> {
    match kind {
        SourceKind::Csv => {
            csv::read(&parts, csv::Format::Csv, options, store, emitter).await
        },
        SourceKind::Tsv => {
            csv::read(&parts, csv::Format::Tsv, options, store, emitter).await
        },
        SourceKind::Parquet => {
            parquet::read(parts, Arc::clone(store), emitter).await
        },
        other => anyhow::bail!("{other:?} files cannot be partitioned"),
    }
}

async fn read_file(
    source: &Source,
    emitter: SourceEmitter,
    store: &Arc<S3Store>,
    options: CsvOptions,
) -> anyhow::Result<SourceEmitter> {
    match (source.kind(), source.origin()) {
        (SourceKind::Csv | SourceKind::Tsv | SourceKind::Parquet, _) => {
            let part = PartInput::new(source.clone(), None, emitter.iris());
            read_parts(source.kind(), vec![part], emitter, store, options).await
        },
        (SourceKind::PgDump, _) => {
            pg_dump::read(open_stream(source, store).await?, emitter).await
        },
        (SourceKind::MysqlDump, _) => {
            mysql_dump::read(open_stream(source, store).await?, emitter).await
        },
        (SourceKind::Sql, _) => {
            anyhow::bail!("{}: not a recognised SQL dump", source.display())
        },
        (
            SourceKind::Orc,
            Origin::Local { path, .. } | Origin::Member { path, .. },
        ) => {
            let path = path.clone();
            let open = move |fs: &BlockingFs| {
                native::FileRanges::open(fs, &path)
                    .with_context(|| format!("cannot open {}", path.display()))
            };
            orc::read(open, emitter).await
        },
        (SourceKind::Orc, Origin::S3 { url, meta }) => {
            let ranges = ranged::S3Ranges::new(
                Arc::clone(store),
                url.clone(),
                (**meta).clone(),
            );
            orc::read(|_| Ok(ranges), emitter).await
        },
        (
            SourceKind::Avro,
            Origin::Local { path, .. } | Origin::Member { path, .. },
        ) => {
            let path = path.clone();
            let open = move |fs: &BlockingFs| {
                let file = fs.open(&path).with_context(|| {
                    format!("cannot open {}", path.display())
                })?;
                Ok(std::io::BufReader::new(file))
            };
            avro::read(open, emitter).await
        },
        (SourceKind::Avro, Origin::S3 { url, meta }) => {
            let body = store.get(url, meta, None).await?.into_async_read();
            let body = Verified::new(body, source.digest());
            let body = tokio_util::io::SyncIoBridge::new(body);
            avro::read(|_| Ok(std::io::BufReader::new(body)), emitter).await
        },
        (SourceKind::Json | SourceKind::JsonLines, _) => {
            let layout = match source.kind() {
                SourceKind::JsonLines => json::Layout::Lines,
                _ => json::Layout::Document,
            };
            let input = open_blocking(source, store).await?;
            layout.read(input, emitter).await
        },
        (SourceKind::Xml, _) => {
            xml::read(|| open_blocking(source, store), emitter).await
        },
        (
            SourceKind::Xlsx | SourceKind::Xls | SourceKind::Ods,
            Origin::Local { path, .. } | Origin::Member { path, .. },
        ) => {
            spreadsheet::read(spreadsheet::Input::Path(path.clone()), emitter)
                .await
        },
        (
            SourceKind::Xlsx | SourceKind::Xls | SourceKind::Ods,
            Origin::S3 { url, meta },
        ) => {
            // A workbook is a zip whose index is at its end: buffer it.
            let bytes = store
                .get(url, meta, None)
                .await?
                .collect()
                .await?
                .into_bytes();
            verify(&bytes, source.digest(), url)?;
            spreadsheet::read(spreadsheet::Input::Bytes(bytes), emitter).await
        },
    }
}

/// A source's content as a blocking, buffered stream, for readers that run
/// on a blocking thread: [`open_stream`] bridged to synchronous reads.
async fn open_blocking(
    source: &Source,
    store: &S3Store,
) -> anyhow::Result<Box<dyn std::io::BufRead + Send>> {
    const BUFFER: usize = 256 * 1024;
    // The shared stream opener verifies S3 content, reads archive members
    // and decompresses `.gz`/`.zst` files; bridged here for blocking reads.
    let stream = open_stream(source, store).await?;
    Ok(Box::new(std::io::BufReader::with_capacity(
        BUFFER,
        tokio_util::io::SyncIoBridge::new(stream),
    )))
}

/// One file read into a view: a whole source, or a part of a partitioned
/// dataset with the node its rows name in `raw:fromPart`.
#[derive(Debug, Clone)]
pub(crate) struct PartInput {
    source:  Source,
    /// The part's node in a partitioned dataset; none for a single file.
    node:    Option<Node>,
    /// The file's own node and its dialect's.
    file:    NamedNode,
    dialect: NamedNode,
}

impl PartInput {
    fn new(source: Source, node: Option<Node>, iris: &impl FileIris) -> Self {
        Self {
            source,
            node,
            file: iris.file(),
            dialect: iris.dialect(),
        }
    }

    fn file(&self) -> &NamedNode { &self.file }

    fn dialect(&self) -> &NamedNode { &self.dialect }

    fn source(&self) -> &Source { &self.source }

    fn node(&self) -> Option<Node> { self.node.clone() }

    /// For error messages.
    fn label(&self) -> String { self.source.display() }

    /// The file's bytes as a stream; S3 content is verified against the
    /// digest its IRIs were minted from.
    async fn open_text(
        &self,
        store: &S3Store,
    ) -> anyhow::Result<Box<dyn AsyncRead + Unpin + Send>> {
        open_stream(&self.source, store).await
    }
}

/// Re-hashes bytes as they are consumed and fails at the end if they are
/// not the bytes the source's IRIs were minted from.
struct Verified<R> {
    inner:    R,
    hasher:   Option<sha2::Sha256>,
    expected: ContentDigest,
}

impl<R> Verified<R> {
    fn new(inner: R, expected: ContentDigest) -> Self {
        use sha2::Digest as _;
        Self { inner, hasher: Some(sha2::Sha256::new()), expected }
    }
}

/// Fail unless `bytes` are the bytes the source's IRIs were minted from.
fn verify(
    bytes: &[u8],
    expected: ContentDigest,
    what: &S3Url,
) -> anyhow::Result<()> {
    use sha2::Digest as _;
    let got = ContentDigest::new(sha2::Sha256::digest(bytes).into());
    anyhow::ensure!(
        got == expected,
        "{what}: content does not match its SHA-256 ({expected})"
    );
    Ok(())
}

impl<R: AsyncRead + Unpin> AsyncRead for Verified<R> {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        use {sha2::Digest as _, std::task::Poll};
        let before = buf.filled().len();
        let this = &mut *self;
        match std::pin::Pin::new(&mut this.inner).poll_read(cx, buf) {
            Poll::Ready(Ok(())) => {
                let new = &buf.filled()[before..];
                if !new.is_empty() {
                    if let Some(h) = this.hasher.as_mut() {
                        h.update(new);
                    }
                } else if let Some(h) = this.hasher.take() {
                    let got = ContentDigest::new(h.finalize().into());
                    if got != this.expected {
                        return Poll::Ready(Err(std::io::Error::other(
                            format!(
                                "content does not match its SHA-256 ({})",
                                this.expected
                            ),
                        )));
                    }
                }
                Poll::Ready(Ok(()))
            },
            other => other,
        }
    }
}

/// Turns a row-major stream of `(physical row, physical column, cell)` into
/// raw columns, rows and values. The first physical row seen is the header.
///
/// The cells of one row are buffered until the row ends, so that a key
/// column (`--mapping`) can name the row before any of its values.
pub(crate) struct TableBuilder<'v, 'e> {
    header_mode:     Header,
    view:            &'v mut ViewEmitter<'e>,
    header_row:      Option<u64>,
    header:          BTreeMap<u32, String>,
    header_done:     bool,
    /// The data row being buffered, with its 0-based physical row.
    current_row:     Option<(RowNumber, u64)>,
    cells:           Vec<PendingCell>,
    column_formulas: BTreeMap<u32, BTreeSet<R1C1>>,
}

/// A cell of the current row, not yet emitted.
struct PendingCell {
    column:  ColumnNumber,
    cell:    CellValue,
    formula: Option<(Formula, R1C1)>,
}

impl<'v, 'e> TableBuilder<'v, 'e> {
    pub fn new(view: &'v mut ViewEmitter<'e>, header: Header) -> Self {
        Self {
            view,
            header_mode: header,
            header_row: None,
            header: BTreeMap::new(),
            // Without a header row there is nothing to wait for.
            header_done: header == Header::Absent,
            current_row: None,
            cells: Vec::new(),
            column_formulas: BTreeMap::new(),
        }
    }

    pub fn view(&mut self) -> &mut ViewEmitter<'e> { self.view }

    /// Declare the next column now, labelled `label`, for formats without a
    /// header row whose columns appear as the data is read (JSON keys, XML
    /// element names). Returns its 0-based physical column for
    /// [`Self::cell`].
    pub fn declare_column(&mut self, label: &str) -> anyhow::Result<u32> {
        anyhow::ensure!(
            self.header_mode == Header::Absent,
            "columns are declared on the fly only without a header row"
        );
        let number = ColumnNumber(
            self.header.keys().next_back().copied().unwrap_or(0) + 1,
        );
        self.header.insert(number.0, label.to_owned());
        self.view.column(number, Some(label));
        Ok(number.0 - 1)
    }

    /// `row` and `column` are 0-based physical positions.
    pub fn cell(
        &mut self,
        row: u64,
        column: u32,
        cell: CellValue,
    ) -> anyhow::Result<()> {
        self.put(row, column, cell, None)
    }

    /// A cell computed by `formula`; `cached` is the value the workbook
    /// stored for it, if any.
    pub fn formula_cell(
        &mut self,
        row: u64,
        column: u32,
        cached: Option<CellValue>,
        formula: Formula,
    ) -> anyhow::Result<()> {
        let cell = cached.unwrap_or(CellValue::Null { source_text: None });
        self.put(row, column, cell, Some(formula))
    }

    fn put(
        &mut self,
        row: u64,
        column: u32,
        cell: CellValue,
        formula: Option<Formula>,
    ) -> anyhow::Result<()> {
        // The first physical row seen: the header row, or data row 0.
        let first = *self.header_row.get_or_insert(row);
        let physical = (row, column);
        let column = ColumnNumber(column + 1);
        let row = match self.header_mode {
            Header::FirstRow => {
                if row <= first {
                    if row == first {
                        self.header.insert(column.0, cell.header_text());
                    }
                    return Ok(());
                }
                self.finish_header();
                RowNumber(row - first - 1)
            },
            Header::Absent => {
                if row < first {
                    return Ok(());
                }
                RowNumber(row - first)
            },
        };
        // Nulls, empty text and null markers are no value (counted by a
        // profile); a formula cell still is one.
        if formula.is_none() && self.view.is_absent(&cell) {
            self.view.note_absent(column);
            return Ok(());
        }
        if self.current_row.map(|(r, _)| r) != Some(row) {
            self.flush_row()?;
            self.current_row = Some((row, physical.0));
        }
        let formula = formula.map(|f| {
            let r1c1 = f.to_r1c1(physical.0, physical.1);
            (f, r1c1)
        });
        self.cells.push(PendingCell { column, cell, formula });
        Ok(())
    }

    /// Switch to the next part of a partitioned dataset (or none). The
    /// buffered row belongs to the previous part, so it is emitted first.
    pub fn set_part(&mut self, part: Option<Node>) -> anyhow::Result<()> {
        self.flush_row()?;
        self.view.set_part(part);
        Ok(())
    }

    /// Resolve the view's mapping rule, once its header is known.
    fn resolve_mapping(&mut self) -> anyhow::Result<()> {
        if !self.view.needs_mapping_resolved() {
            return Ok(());
        }
        let headers = self
            .header
            .iter()
            .map(|(c, h)| (ColumnNumber(*c), h.clone()))
            .collect();
        self.view.resolve_mapping(&headers)
    }

    /// Emit the buffered row.
    fn flush_row(&mut self) -> anyhow::Result<()> {
        let Some((row, physical)) = self.current_row.take() else {
            return Ok(());
        };
        self.resolve_mapping()?;
        let mut cells = std::mem::take(&mut self.cells);
        {
            let refs: Vec<(ColumnNumber, &CellValue)> =
                cells.iter().map(|p| (p.column, &p.cell)).collect();
            self.view.row(row, physical + 1, &refs)?;
        }
        for p in cells.drain(..) {
            self.view.value(row, p.column, &p.cell)?;
            if let Some((formula, r1c1)) = p.formula {
                self.view.formula(row, p.column, &formula, &r1c1);
                let forms = self.column_formulas.entry(p.column.0).or_default();
                if forms.len() < 2 {
                    forms.insert(r1c1);
                }
            }
            self.view.profile(p.column, p.cell);
        }
        // The next row uses its memory.
        self.cells = cells;
        Ok(())
    }

    fn finish_header(&mut self) {
        if self.header_done {
            return;
        }
        self.header_done = true;
        let max = self.header.keys().next_back().copied().unwrap_or(0);
        for c in 1..=max {
            self.view.column(
                ColumnNumber(c),
                self.header.get(&c).map(String::as_str),
            );
        }
    }

    /// [`Self::finish`] for a reader on a thread of its own.
    pub fn finish_blocking(self) -> anyhow::Result<()> {
        crate::spill::wait_on_thread(self.finish())?
    }

    pub async fn finish(mut self) -> anyhow::Result<()> {
        self.finish_header();
        self.flush_row()?;
        // Columns without any row are mapped too.
        if self.view.column_count() > 0 {
            self.resolve_mapping()?;
        }
        self.view.finish_mapping().await?;
        self.view.finish_profiles().await?;
        for (column, forms) in std::mem::take(&mut self.column_formulas) {
            if let [single] = forms.into_iter().collect::<Vec<_>>().as_slice() {
                self.view.column_formula(ColumnNumber(column), single);
            }
        }
        Ok(())
    }
}

impl CellValue {
    fn header_text(&self) -> String {
        match self {
            Self::Text(s) | Self::Duration(s) => s.trim().to_owned(),
            Self::Integer(i) => i.to_string(),
            Self::Double(d) => d.to_string(),
            Self::Boolean(b) => b.to_string(),
            Self::DateTime(dt) => {
                format!(
                    "{} {}",
                    dt.date().xsd_lexical(),
                    dt.time().xsd_lexical()
                )
            },
            Self::Date(d) => d.xsd_lexical(),
            Self::DateTimeUtc(dt) => {
                format!("{}+00:00", dt.civil().xsd_lexical())
            },
            Self::Decimal(s) => s.clone(),
            Self::Time(t) => t.xsd_lexical(),
            Self::Binary(b) => hex::encode_upper(b),
            Self::Null { source_text } => {
                source_text.clone().unwrap_or_default()
            },
            // Header rows come from CSV and workbooks, whose cells are
            // never composite.
            Self::List(_) | Self::Struct(_) | Self::Map(_) => String::new(),
        }
    }
}

/// A source's content as a stream: S3 content is verified against the
/// digest its IRIs were minted from, and a compressed file is decompressed.
async fn open_stream(
    source: &Source,
    store: &S3Store,
) -> anyhow::Result<Box<dyn AsyncRead + Unpin + Send>> {
    let raw: Box<dyn AsyncRead + Unpin + Send> =
        match source.origin() {
            Origin::Local { path, .. } | Origin::Member { path, .. } => {
                Box::new(AsyncFile::open(path).await.with_context(|| {
                    format!("cannot open {}", path.display())
                })?)
            },
            Origin::S3 { url, meta } => {
                let body = store.get(url, meta, None).await?.into_async_read();
                Box::new(Verified::new(body, source.digest()))
            },
        };
    Ok(match source.compression() {
        Some(c) => c.decoder(raw),
        None => raw,
    })
}
