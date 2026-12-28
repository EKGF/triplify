//! The single writer: writes the text of every file's pipeline as it arrives.
//!
//! The text of one file keeps its order. Nothing is promised about the order
//! of files, whose text alternates: RDF is a set of statements, and canonical
//! output sorts them all. Only the checksum trailer has a fixed place, at the
//! end.
//!
//! Format follows the output file name: `.nq`, `.nt`, `.trig`, `.n3`, `.rdf`,
//! `.jsonld`, each optionally followed by `.gz`. `.nt`, `.n3` and `.rdf` write
//! the union of all graphs.
//! An `http(s)://` output is an RDF store, loaded over the Graph Store
//! Protocol (see [`crate::gsp`]).
//! With `canonical`, output is RDFC-1.0 canonical N-Quads/N-Triples, sorted
//! on disk when it outgrows its memory budget (see [`crate::canonical`]);
//! everything else streams.

use {
    crate::{
        canonical::{CanonicalSorter, SortMemory},
        checksum::{ChecksumMode, Digesting, TrailerIris, TrailerSpec},
        encode::Encoding,
        gsp::{GspEndpoint, GspTarget, GspUpload},
        gzip::{Compressed, GzipPieces},
        location::Location,
        mapping::Mapping,
        path_record::LocalPath,
        s3::{S3Store, S3Upload, S3Url},
        structural::GroupedSyntax,
        term::Node,
        text::{BUFFER_BYTES, Statements, TextReceiver},
    },
    anyhow::Context,
    async_fs_io::AsyncFile,
    std::{io::Write as _, path::PathBuf, pin::Pin, sync::Arc},
    tokio::io::{AsyncWrite, AsyncWriteExt, BufWriter},
    tokio_util::sync::CancellationToken,
};

const UNWRITABLE: &str = "cannot encode the output";

/// Where the writer puts bytes.
pub type Sink = Pin<Box<dyn AsyncWrite + Send>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Syntax {
    NTriples,
    NQuads,
    TriG,
    /// Notation3: the union of all graphs, grouped as in TriG.
    N3,
    /// RDF/XML: the union of all graphs.
    RdfXml,
    /// Expanded JSON-LD, with named graphs.
    JsonLd,
}

impl Syntax {
    /// A syntax that groups its statements.
    pub(crate) fn grouped(self) -> Option<GroupedSyntax> {
        match self {
            Self::TriG => Some(GroupedSyntax::TriG),
            Self::N3 => Some(GroupedSyntax::N3),
            Self::RdfXml => Some(GroupedSyntax::RdfXml),
            Self::JsonLd => Some(GroupedSyntax::JsonLd),
            Self::NQuads | Self::NTriples => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::NQuads => "N-Quads",
            Self::NTriples => "N-Triples",
            Self::TriG => "TriG",
            Self::N3 => "N3",
            Self::RdfXml => "RDF/XML",
            Self::JsonLd => "JSON-LD",
        }
    }

    /// The IANA media type.
    fn media_type(self) -> &'static str {
        match self {
            Self::NQuads => "application/n-quads",
            Self::NTriples => "application/n-triples",
            Self::TriG => "application/trig",
            Self::N3 => "text/n3",
            Self::RdfXml => "application/rdf+xml",
            Self::JsonLd => "application/ld+json",
        }
    }

    /// The encoding of a line-based syntax.
    pub(crate) fn encoding(self) -> Option<Encoding> {
        match self {
            Self::TriG | Self::N3 | Self::RdfXml | Self::JsonLd => None,
            Self::NQuads => Some(Encoding::NQuads),
            Self::NTriples => Some(Encoding::NTriples),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Stdout,
    File(PathBuf),
    S3(S3Url),
    /// An RDF store, over the Graph Store Protocol.
    Store(GspTarget),
}

/// What `-o` names: a file or S3 object, or an RDF store endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Destination {
    Location(Location),
    Store(GspEndpoint),
}

impl std::str::FromStr for Destination {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if GspEndpoint::looks_like(s) {
            Ok(Self::Store(s.parse()?))
        } else {
            Ok(Self::Location(s.parse()?))
        }
    }
}

/// An output being uploaded: published only when the run succeeded.
enum Upload {
    S3(S3Upload),
    Store(Box<GspUpload>),
}

impl Upload {
    async fn start(
        target: &Target,
        store: &S3Store,
        content_type: &'static str,
    ) -> anyhow::Result<Option<Self>> {
        Ok(match target {
            Target::S3(url) => {
                Some(Self::S3(
                    S3Upload::start(store, url, content_type).await?,
                ))
            },
            Target::Store(t) => {
                Some(Self::Store(Box::new(
                    GspUpload::start(t, content_type).await?,
                )))
            },
            Target::Stdout | Target::File(_) => None,
        })
    }

    fn writer(&mut self) -> Sink {
        match self {
            Self::S3(u) => Box::pin(u.writer()),
            Self::Store(u) => u.writer(),
        }
    }

    /// Publish the output. A store's request is cancelled, and its
    /// connection dropped, if `cancel` fires while it waits for the store.
    async fn commit(self, cancel: &CancellationToken) -> anyhow::Result<()> {
        match self {
            Self::S3(u) => u.commit().await,
            Self::Store(u) => {
                cancel
                    .run_until_cancelled(u.commit())
                    .await
                    .unwrap_or_else(|| Err(Cancelled.into()))
            },
        }
    }

    /// Discard the output; returns an error worth reporting instead of
    /// the writer's own, if the destination gave one.
    async fn abort(self) -> Option<anyhow::Error> {
        match self {
            Self::S3(u) => {
                u.abort().await;
                None
            },
            Self::Store(u) => u.abort().await,
        }
    }
}

/// Fully resolved output: where, which syntax, compressed, canonical.
#[derive(Debug, Clone)]
pub struct Output {
    target:    Target,
    syntax:    Syntax,
    gzip:      bool,
    canonical: bool,
    memory:    SortMemory,
    checksum:  ChecksumMode,
}

/// The run was stopped before the output was complete.
#[derive(Debug, thiserror::Error)]
#[error("the run was cancelled; the output is incomplete")]
pub struct Cancelled;

fn self_target(t: &Target) -> String {
    match t {
        Target::Stdout => "stdout".into(),
        Target::File(p) => p.display().to_string(),
        Target::S3(u) => u.to_string(),
        Target::Store(t) => t.endpoint().to_string(),
    }
}

impl Output {
    pub fn stdout(canonical: bool) -> Self {
        Self {
            target: Target::Stdout,
            syntax: Syntax::NQuads,
            gzip: false,
            canonical,
            memory: SortMemory::default(),
            checksum: ChecksumMode::default(),
        }
    }

    pub fn file(path: PathBuf, canonical: bool) -> anyhow::Result<Self> {
        Self::to(Location::Local(path), canonical)
    }

    /// Output to a local file or an S3 object; the syntax follows from the
    /// name (`.nq`, `.nt`, `.trig`, `.n3`, `.rdf`, `.jsonld`, each
    /// optionally `.gz`).
    pub fn to(location: Location, canonical: bool) -> anyhow::Result<Self> {
        let name = location
            .file_name()
            .context("output has no file name")?
            .to_ascii_lowercase();
        let (stem, gzip) = match name.strip_suffix(".gz") {
            Some(stem) => (stem.to_owned(), true),
            None => (name, false),
        };
        let syntax = match stem.rsplit_once('.').map(|(_, e)| e) {
            Some("nq") => Syntax::NQuads,
            Some("nt") => Syntax::NTriples,
            Some("trig") => Syntax::TriG,
            Some("n3") => Syntax::N3,
            Some("rdf") => Syntax::RdfXml,
            Some("jsonld") => Syntax::JsonLd,
            other => {
                anyhow::bail!(
                    "unsupported output extension {other:?}; use .nq, .nt, \
                     .trig, .n3, .rdf or .jsonld (optionally .gz)"
                )
            },
        };
        anyhow::ensure!(
            !canonical || syntax.encoding().is_some(),
            "RDFC-1.0 canonical output is N-Quads or N-Triples, not {}",
            syntax.name()
        );
        let target = match location {
            Location::Local(path) => Target::File(path),
            Location::S3(url) => Target::S3(url),
        };
        Ok(Self {
            target,
            syntax,
            gzip,
            canonical,
            memory: SortMemory::default(),
            checksum: ChecksumMode::default(),
        })
    }

    /// Load the output into an RDF store: N-Quads to its dataset endpoint,
    /// or N-Triples into one graph when the target names one. No checksum
    /// trailer: there is no file to verify.
    pub fn to_store(target: GspTarget, canonical: bool) -> Self {
        let syntax = if target.has_graph() {
            Syntax::NTriples
        } else {
            Syntax::NQuads
        };
        Self {
            target: Target::Store(target),
            syntax,
            gzip: false,
            canonical,
            memory: SortMemory::default(),
            checksum: ChecksumMode::None,
        }
    }

    fn is_store(&self) -> bool { matches!(self.target, Target::Store(_)) }

    /// Apply `--checksum`: unset means a trailer for files and stdout and
    /// none for a store; a trailer requested for a store is an error.
    pub fn with_requested_checksum(
        self,
        requested: Option<ChecksumMode>,
    ) -> anyhow::Result<Self> {
        let mode = match requested {
            Some(ChecksumMode::Trailer) if self.is_store() => {
                anyhow::bail!(
                    "--checksum trailer needs a file: an RDF store output has \
                     none to verify"
                )
            },
            Some(mode) => mode,
            None if self.is_store() => ChecksumMode::None,
            None => ChecksumMode::Trailer,
        };
        Ok(self.with_checksum(mode))
    }

    /// How much memory canonical output may sort in; other output does not
    /// sort.
    pub fn with_sort_memory(mut self, memory: SortMemory) -> Self {
        self.memory = memory;
        self
    }

    /// Whether to end the output with a checksum of its own leading bytes.
    pub fn with_checksum(mut self, checksum: ChecksumMode) -> Self {
        self.checksum = checksum;
        self
    }

    /// Where the output can be fetched: an `s3:` IRI, or nothing for
    /// stdout, a store and a local file, whose path is private (see
    /// [`Self::local_path`]).
    pub fn download_url(&self) -> Option<Node> {
        match &self.target {
            Target::S3(u) => Node::parse(&u.to_string()).ok(),
            Target::Stdout | Target::Store(_) | Target::File(_) => None,
        }
    }

    /// The canonical path of a local output file: its directory resolved,
    /// as the file itself may not exist yet.
    pub async fn local_path(&self) -> anyhow::Result<Option<LocalPath>> {
        let Target::File(p) = &self.target else {
            return Ok(None)
        };
        let absolute = std::path::absolute(p)?;
        let (Some(dir), Some(name)) = (absolute.parent(), absolute.file_name())
        else {
            return Ok(None);
        };
        let dir = async_fs_io::canonicalize(dir)
            .await
            .with_context(|| format!("cannot resolve {}", dir.display()))?;
        Ok(LocalPath::absolute(dir.join(name)))
    }

    /// The store endpoint the output was loaded through (credentials
    /// removed), for a store output.
    pub fn access_url(&self) -> Option<Node> {
        match &self.target {
            Target::Store(t) => t.endpoint().access_url(),
            _ => None,
        }
    }

    /// The IANA media type of the RDF syntax, before any compression.
    pub fn media_type(&self) -> &'static str { self.syntax.media_type() }

    pub fn is_gzip(&self) -> bool { self.gzip }

    /// The Content-Type of the output object.
    fn content_type(&self) -> &'static str {
        if self.gzip {
            "application/gzip"
        } else {
            self.media_type()
        }
    }

    async fn sink(&self, upload: Option<Sink>) -> anyhow::Result<Sink> {
        let raw: Sink = match &self.target {
            Target::S3(_) | Target::Store(_) => {
                upload.context("upload output without an upload")?
            },
            Target::Stdout => Box::pin(Self::buffered(tokio::io::stdout())),
            Target::File(p) => {
                let file = AsyncFile::create(p).await.with_context(|| {
                    format!("cannot create {}", p.display())
                })?;
                Box::pin(Self::buffered(file))
            },
        };
        Ok(raw)
    }

    /// Gathers what is smaller than a full buffer of a pipeline. A full one
    /// goes straight to the output, without another copy.
    fn buffered<W: AsyncWrite>(out: W) -> BufWriter<W> {
        BufWriter::with_capacity(BUFFER_BYTES, out)
    }

    pub(crate) fn syntax(&self) -> Syntax { self.syntax }

    /// Refuse a mapping whose predicates this output cannot write, before
    /// anything is read: RDF/XML writes a predicate as an XML name.
    pub(crate) fn check_mapping(
        &self,
        mapping: &Mapping,
    ) -> anyhow::Result<()> {
        let Some(grouped) = self.syntax.grouped() else {
            return Ok(())
        };
        for predicate in mapping.predicates() {
            grouped
                .check_predicate(predicate.as_ref())
                .with_context(|| {
                    format!("the mapping's predicate {}", predicate.as_ref())
                })?;
        }
        Ok(())
    }

    /// Write all text; returns the number of quads received. An S3 or
    /// store output is published only if everything was written and
    /// `verdict` says the run succeeded; otherwise its upload is aborted, so
    /// a failed run never creates the object (or its S3 event) and never
    /// posts to the store (unless streamed: see [`crate::gsp`]). Cancelling
    /// `cancel` stops the writer with [`Cancelled`]; it returns once its
    /// upload and temporary files are gone.
    pub(crate) async fn run(
        self,
        texts: TextReceiver,
        store: Arc<S3Store>,
        verdict: tokio::sync::oneshot::Receiver<bool>,
        trailer: TrailerIris,
        cancel: CancellationToken,
    ) -> anyhow::Result<u64> {
        anyhow::ensure!(
            !(self.is_store() && self.checksum.is_trailer()),
            "a checksum trailer needs a file, not an RDF store output"
        );
        let mut sorter = if self.canonical {
            Some(CanonicalSorter::new(self.memory).await?)
        } else {
            None
        };
        let mut upload =
            Upload::start(&self.target, &store, self.content_type()).await?;
        let pipe = upload.as_mut().map(Upload::writer);
        let target = self.target.clone();
        let written = cancel
            .run_until_cancelled(self.write(
                texts,
                pipe,
                trailer,
                sorter.as_mut(),
            ))
            .await;
        let mut result = written.unwrap_or_else(|| Err(Cancelled.into()));
        if let Some(sorter) = sorter {
            let closed = sorter.close().await;
            result = result.and_then(|count| closed.map(|()| count));
        }
        match (upload, result) {
            (Some(upload), Ok(count)) => {
                if verdict.await.unwrap_or(false) {
                    upload.commit(&cancel).await?;
                } else {
                    upload.abort().await;
                    tracing::warn!(
                        "{}: not published, the run failed",
                        self_target(&target)
                    );
                }
                Ok(count)
            },
            (Some(upload), Err(e)) => {
                match upload.abort().await {
                    Some(cause) => {
                        tracing::debug!("writer: {e:#}");
                        Err(cause)
                    },
                    None => Err(e),
                }
            },
            (None, result) => result,
        }
    }

    /// The trailer, if this output gets one.
    fn trailer_spec(&self, iris: TrailerIris) -> Option<TrailerSpec> {
        self.checksum.is_trailer().then_some(TrailerSpec {
            iris,
            syntax: self.syntax,
            gzip: self.gzip,
        })
    }

    async fn write(
        self,
        texts: TextReceiver,
        pipe: Option<Sink>,
        trailer: TrailerIris,
        sorter: Option<&mut CanonicalSorter>,
    ) -> anyhow::Result<u64> {
        let spec = self.trailer_spec(trailer);
        if self.gzip {
            return self.write_gzip(texts, pipe, spec, sorter).await;
        }
        let mut sink = Digesting::new(self.sink(pipe).await?, spec.is_some());
        let mut count = self.write_body(&mut sink, texts, sorter).await?;
        sink.flush().await?;
        let (mut raw, digest) = sink.into_parts();
        if let (Some(spec), Some(digest)) = (spec, digest) {
            let (bytes, quads) = spec.render(digest)?;
            raw.write_all(&bytes).await?;
            count += quads;
        }
        raw.shutdown().await?;
        Ok(count)
    }

    async fn write_body<W: AsyncWrite + Unpin + Send>(
        &self,
        sink: &mut W,
        texts: TextReceiver,
        sorter: Option<&mut CanonicalSorter>,
    ) -> anyhow::Result<u64> {
        match sorter {
            Some(sorter) => Self::write_canonical(sink, texts, sorter).await,
            None => self.write_streaming(sink, texts).await,
        }
    }

    /// The text of each pipeline as it arrives. Each piece is written
    /// completely before the next, so no statement is ever split.
    async fn write_streaming<W: AsyncWrite + Unpin + Send>(
        &self,
        sink: &mut W,
        mut texts: TextReceiver,
    ) -> anyhow::Result<u64> {
        let grouped = self.syntax.grouped();
        if let Some(grouped) = grouped {
            sink.write_all(&grouped.prologue()?).await?;
        }
        let separator = grouped.map_or(&b""[..], GroupedSyntax::separator);
        // Nothing before the first piece.
        let mut before = &b""[..];
        let mut count = 0u64;
        while let Some(text) = texts.recv().await {
            let text = text.context(UNWRITABLE)?;
            sink.write_all(before).await?;
            sink.write_all(text.statements().as_bytes()).await?;
            before = separator;
            count += text.quads();
        }
        if self.checksum.is_trailer() {
            // The trailer is the last piece, and closes the document.
            sink.write_all(before).await?;
        } else if let Some(grouped) = grouped {
            sink.write_all(&grouped.epilogue()?).await?;
        }
        Ok(count)
    }

    /// RDFC-1.0: the encoded lines, sorted and without duplicates.
    async fn write_canonical<W: AsyncWrite + Unpin + Send>(
        sink: &mut W,
        mut texts: TextReceiver,
        sorter: &mut CanonicalSorter,
    ) -> anyhow::Result<u64> {
        let mut count = 0u64;
        while let Some(text) = texts.recv().await {
            let text = text.context(UNWRITABLE)?;
            let Statements::Lines(lines) = text.statements() else {
                anyhow::bail!("grouped text sent to the canonical sort");
            };
            sorter.push(lines).await?;
            count += text.quads();
        }
        sorter.write_to(sink).await?;
        Ok(count)
    }

    /// The same text through the compressor, which writes to the target
    /// itself, on a thread of its own.
    async fn write_gzip(
        &self,
        texts: TextReceiver,
        pipe: Option<Sink>,
        spec: Option<TrailerSpec>,
        sorter: Option<&mut CanonicalSorter>,
    ) -> anyhow::Result<u64> {
        let (mut text, pieces) = GzipPieces::new();
        let write = async move {
            let count = self.write_body(text.sink(), texts, sorter).await?;
            text.finish().await?;
            anyhow::Ok(count)
        };
        let (written, compressed) =
            tokio::join!(write, self.compress(pieces, pipe, spec));
        // If the compressor failed, the writer only noticed that it was gone.
        let trailer = compressed?;
        Ok(written? + trailer)
    }

    /// Compress `pieces` and write the trailer; returns its quad count.
    async fn compress(
        &self,
        pieces: GzipPieces,
        pipe: Option<Sink>,
        spec: Option<TrailerSpec>,
    ) -> anyhow::Result<u64> {
        let compress = move |out| -> anyhow::Result<u64> {
            let Some(Compressed { mut out, digest }) =
                pieces.compress(out, spec.is_some())?
            else {
                return Ok(0);
            };
            let mut count = 0;
            if let (Some(spec), Some(digest)) = (spec, digest) {
                let (bytes, quads) = spec.render(digest)?;
                out.write_all(&bytes)?;
                count = quads;
            }
            out.flush()?;
            Ok(count)
        };
        let out: Box<dyn std::io::Write + Send> = match &self.target {
            Target::File(p) => {
                let file = AsyncFile::create(p).await.with_context(|| {
                    format!("cannot create {}", p.display())
                })?;
                return file
                    .with_blocking_io(move |file| {
                        // The compressor owns what it writes to.
                        compress(Box::new(file.try_clone()?))
                    })
                    .await;
            },
            Target::Stdout => Box::new(std::io::stdout()),
            Target::S3(_) | Target::Store(_) => {
                Box::new(tokio_util::io::SyncIoBridge::new(
                    pipe.context("upload output without an upload")?,
                ))
            },
        };
        tokio::task::spawn_blocking(move || compress(out)).await?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extensions() {
        let o = Output::file("x/out.nt.gz".into(), false).unwrap();
        assert_eq!((o.syntax, o.gzip), (Syntax::NTriples, true));
        let o = Output::file("out.NQ".into(), true).unwrap();
        assert_eq!((o.syntax, o.gzip), (Syntax::NQuads, false));
        let o = Output::file("out.n3.gz".into(), false).unwrap();
        assert_eq!((o.syntax, o.gzip), (Syntax::N3, true));
        assert_eq!(o.media_type(), "text/n3");
        let o = Output::file("out.RDF".into(), false).unwrap();
        assert_eq!((o.syntax, o.gzip), (Syntax::RdfXml, false));
        assert_eq!(o.media_type(), "application/rdf+xml");
        let o = Output::file("out.jsonld.gz".into(), false).unwrap();
        assert_eq!((o.syntax, o.gzip), (Syntax::JsonLd, true));
        assert_eq!(o.media_type(), "application/ld+json");
        for grouped in ["out.trig", "out.n3", "out.rdf", "out.jsonld"] {
            assert!(Output::file(grouped.into(), true).is_err());
        }
        assert!(Output::file("out.ttl".into(), false).is_err());
    }
}
