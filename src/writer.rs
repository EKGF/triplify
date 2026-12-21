//! The single writer task: serializes quad batches as they arrive.
//!
//! Format follows the output file name: `.nq`, `.nt`, `.trig`, each
//! optionally followed by `.gz`. `.nt` writes the union of all graphs.
//! An `http(s)://` output is an RDF store, loaded over the Graph Store
//! Protocol (see [`crate::gsp`]).
//! With `canonical`, output is RDFC-1.0 canonical N-Quads/N-Triples, sorted
//! on disk when it outgrows its memory budget (see [`crate::canonical`]);
//! everything else streams.

use {
    crate::{
        canonical::{CanonicalSorter, SortMemory},
        checksum::{
            ChecksumMode,
            Digesting,
            SharedDigesting,
            TrailerIris,
            TrailerSpec,
        },
        emit::QuadBatch,
        encode::Encoding,
        gsp::{GspEndpoint, GspTarget, GspUpload},
        location::Location,
        s3::{S3Store, S3Upload, S3Url},
    },
    anyhow::Context,
    async_compression::tokio::write::GzipEncoder,
    async_fs_io::AsyncFile,
    iri_namespace::PrefixLabel,
    iri_rfc3987::Iri,
    oxrdf::NamedNode,
    rdf_turtle_codec::{RdfVersion, TurtleWriter, WriterLimits},
    std::{num::NonZeroUsize, path::PathBuf, pin::Pin, sync::Arc},
    tokio::io::{AsyncWrite, AsyncWriteExt, BufWriter},
    tokio_util::sync::CancellationToken,
};

const PREFIXES: &[(&str, &str)] = &[
    ("raw", crate::vocab::raw::NS),
    ("rdfs", "http://www.w3.org/2000/01/rdf-schema#"),
    ("xsd", "http://www.w3.org/2001/XMLSchema#"),
    ("prov", "http://www.w3.org/ns/prov#"),
    ("dcat", "http://www.w3.org/ns/dcat#"),
    ("dcterms", "http://purl.org/dc/terms/"),
    ("spdx", "http://spdx.org/rdf/terms#"),
];

/// Where the writer puts bytes.
pub type Sink = Pin<Box<dyn AsyncWrite + Send>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Syntax {
    NTriples,
    NQuads,
    TriG,
}

impl Syntax {
    /// An RDF 1.1 TriG writer. Cells have no maximum size, so neither do
    /// the statements that hold them.
    pub(crate) fn trig_writer<W: AsyncWrite + Unpin>(
        sink: W,
    ) -> anyhow::Result<TurtleWriter<W>> {
        // Triplify mints IRIs only; the scope would name blank nodes.
        let scope = Iri::parse("urn:triplify:document")?.into();
        Ok(TurtleWriter::with_limits(
            sink,
            scope,
            RdfVersion::V11,
            WriterLimits {
                item_bytes: NonZeroUsize::MAX,
                prefixes:   PREFIXES.len(),
            },
        ))
    }

    /// The encoding of a line-based syntax, whose batches are encoded apart.
    pub(crate) fn encoding(self) -> Option<Encoding> {
        match self {
            Self::TriG => None,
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

    async fn commit(self) -> anyhow::Result<()> {
        match self {
            Self::S3(u) => u.commit().await,
            Self::Store(u) => u.commit().await,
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

/// How many threads encode, and how many batches wait between stages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Pipeline {
    pub(crate) encoders: usize,
    pub(crate) depth:    usize,
}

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
    /// name (`.nq`, `.nt`, `.trig`, each optionally `.gz`).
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
            other => {
                anyhow::bail!(
                    "unsupported output extension {other:?}; use .nq, .nt or \
                     .trig (optionally .gz)"
                )
            },
        };
        anyhow::ensure!(
            !canonical || syntax != Syntax::TriG,
            "RDFC-1.0 canonical output is N-Quads or N-Triples, not TriG"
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

    /// Where the output can be fetched: a `file:` or `s3:` IRI, or nothing
    /// for stdout and a store.
    pub fn download_url(&self) -> Option<NamedNode> {
        let url = match &self.target {
            Target::Stdout | Target::Store(_) => return None,
            Target::File(p) => {
                url::Url::from_file_path(std::path::absolute(p).ok()?)
                    .ok()
                    .map(String::from)?
            },
            Target::S3(u) => u.to_string(),
        };
        NamedNode::new(url).ok()
    }

    /// The store endpoint the output was loaded through (credentials
    /// removed), for a store output.
    pub fn access_url(&self) -> Option<NamedNode> {
        match &self.target {
            Target::Store(t) => Some(t.endpoint().access_url()),
            _ => None,
        }
    }

    /// The IANA media type of the RDF syntax, before any compression.
    pub fn media_type(&self) -> &'static str {
        match self.syntax {
            Syntax::NQuads => "application/n-quads",
            Syntax::NTriples => "application/n-triples",
            Syntax::TriG => "application/trig",
        }
    }

    pub fn is_gzip(&self) -> bool { self.gzip }

    /// The Content-Type of the output object.
    fn content_type(&self) -> &'static str {
        match (self.gzip, self.syntax) {
            (true, _) => "application/gzip",
            (false, Syntax::NQuads) => "application/n-quads",
            (false, Syntax::NTriples) => "application/n-triples",
            (false, Syntax::TriG) => "application/trig",
        }
    }

    async fn sink(&self, upload: Option<Sink>) -> anyhow::Result<Sink> {
        let raw: Sink = match &self.target {
            Target::S3(_) | Target::Store(_) => {
                upload.context("upload output without an upload")?
            },
            // Unbuffered stdout costs one write system call per quad.
            Target::Stdout => {
                Box::pin(BufWriter::with_capacity(
                    1 << 20,
                    tokio::io::stdout(),
                ))
            },
            Target::File(p) => {
                Box::pin(BufWriter::with_capacity(
                    1 << 20,
                    AsyncFile::create(p).await.with_context(|| {
                        format!("cannot create {}", p.display())
                    })?,
                ))
            },
        };
        Ok(raw)
    }

    /// The encoding producers apply themselves: line-based syntaxes stream
    /// pre-encoded bytes; TriG needs structured triples.
    pub fn encoding(&self) -> Option<Encoding> { self.syntax.encoding() }

    /// The stages before this writer. Sorting is slower than encoding, so
    /// its queues are always full: keep them short, or they would hold more
    /// than the sort itself.
    pub(crate) fn pipeline(&self, concurrency: usize) -> Pipeline {
        if self.canonical {
            Pipeline { encoders: concurrency.min(4), depth: 2 }
        } else {
            Pipeline { encoders: concurrency, depth: concurrency * 4 }
        }
    }

    /// Consume all batches; returns the number of quads received. An S3 or
    /// store output is published only if everything was written and
    /// `verdict` says the run succeeded; otherwise its upload is aborted, so
    /// a failed run never creates the object (or its S3 event) and never
    /// posts to the store (unless streamed: see [`crate::gsp`]). Cancelling
    /// `cancel` stops the writer with [`Cancelled`]; it returns once its
    /// upload and temporary files are gone.
    pub async fn run(
        self,
        rx: flume::Receiver<QuadBatch>,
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
            .run_until_cancelled(self.write(rx, pipe, trailer, sorter.as_mut()))
            .await;
        let mut result = written.unwrap_or_else(|| Err(Cancelled.into()));
        if let Some(sorter) = sorter {
            let closed = sorter.close().await;
            result = result.and_then(|count| closed.map(|()| count));
        }
        match (upload, result) {
            (Some(upload), Ok(count)) => {
                if verdict.await.unwrap_or(false) {
                    upload.commit().await?;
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
        rx: flume::Receiver<QuadBatch>,
        pipe: Option<Sink>,
        trailer: TrailerIris,
        sorter: Option<&mut CanonicalSorter>,
    ) -> anyhow::Result<u64> {
        let spec = self.trailer_spec(trailer);
        if self.gzip && self.encoding().is_some() && sorter.is_none() {
            return self.write_encoded_parallel_gzip(rx, pipe, spec).await;
        }
        let mut sink = Digesting::new(self.sink(pipe).await?, spec.is_some());
        let mut count = if self.gzip {
            // The encoder's shutdown ends the gzip member; Digesting keeps
            // the sink itself open for the trailer member.
            let mut gz = GzipEncoder::new(sink);
            let count = self.write_body(&mut gz, rx, sorter).await?;
            gz.shutdown().await?;
            sink = gz.into_inner();
            count
        } else {
            let count = self.write_body(&mut sink, rx, sorter).await?;
            sink.flush().await?;
            count
        };
        let (mut raw, digest) = sink.into_parts();
        if let (Some(spec), Some(digest)) = (spec, digest) {
            let (bytes, quads) = spec.render(digest).await?;
            raw.write_all(&bytes).await?;
            count += quads;
        }
        raw.shutdown().await?;
        Ok(count)
    }

    async fn write_body<W: AsyncWrite + Unpin + Send>(
        &self,
        sink: &mut W,
        rx: flume::Receiver<QuadBatch>,
        sorter: Option<&mut CanonicalSorter>,
    ) -> anyhow::Result<u64> {
        match sorter {
            Some(sorter) => Self::write_canonical(sink, rx, sorter).await,
            None => self.write_streaming(sink, rx).await,
        }
    }

    async fn write_streaming<W: AsyncWrite + Unpin + Send>(
        &self,
        sink: &mut W,
        rx: flume::Receiver<QuadBatch>,
    ) -> anyhow::Result<u64> {
        if self.encoding().is_some() {
            Self::write_encoded(sink, rx).await
        } else {
            self.write_serialized(sink, rx).await
        }
    }

    /// Line-based output: producers already encoded every batch, so the
    /// writer only moves bytes.
    async fn write_encoded<W: AsyncWrite + Unpin + Send>(
        sink: &mut W,
        rx: flume::Receiver<QuadBatch>,
    ) -> anyhow::Result<u64> {
        let mut count = 0u64;
        while let Ok(batch) = rx.recv_async().await {
            let QuadBatch::Encoded(lines) = batch else {
                anyhow::bail!("structured batch sent to a line-based writer");
            };
            sink.write_all(lines.as_bytes()).await?;
            count += lines.quads();
        }
        Ok(count)
    }

    /// Gzipped line-based output on a thread of its own, since the
    /// compressor writes synchronously.
    async fn write_encoded_parallel_gzip(
        &self,
        rx: flume::Receiver<QuadBatch>,
        pipe: Option<Sink>,
        spec: Option<TrailerSpec>,
    ) -> anyhow::Result<u64> {
        let pipe: Box<dyn std::io::Write + Send> = match &self.target {
            Target::File(p) => {
                let file = AsyncFile::create(p).await.with_context(|| {
                    format!("cannot create {}", p.display())
                })?;
                return file
                    .with_blocking_io(move |file| {
                        // The compressor owns what it writes to.
                        let out = Box::new(file.try_clone()?);
                        Self::compress_parallel(out, &rx, spec)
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
        tokio::task::spawn_blocking(move || {
            Self::compress_parallel(pipe, &rx, spec)
        })
        .await?
    }

    /// Encoded lines, compressed on all cores into a single
    /// standard gzip member (blocks share their predecessor's dictionary,
    /// like pigz), so every gzip reader can decompress it.
    fn compress_parallel(
        out: Box<dyn std::io::Write + Send>,
        rx: &flume::Receiver<QuadBatch>,
        spec: Option<TrailerSpec>,
    ) -> anyhow::Result<u64> {
        use {
            gzp::{
                ZWriter,
                deflate::Gzip,
                par::compress::{ParCompress, ParCompressBuilder},
            },
            std::io::Write as _,
        };
        let (out, kept) = SharedDigesting::new(out, spec.is_some());
        let threads =
            std::thread::available_parallelism().map_or(4, |n| n.get());
        // Level 6, as gzip and the single-threaded encoder default to. With
        // zlib-ng it costs half the CPU of zlib at a slightly better ratio.
        let mut gz: ParCompress<Gzip, _> = ParCompressBuilder::new()
            .compression_level(gzp::Compression::new(6))
            .num_threads(threads)
            .map_err(|e| anyhow::anyhow!("gzip threads: {e}"))?
            .from_writer(out);
        let mut count = 0u64;
        for batch in rx.iter() {
            let QuadBatch::Encoded(lines) = batch else {
                anyhow::bail!("structured batch sent to a line-based writer");
            };
            gz.write_all(lines.as_bytes())?;
            count += lines.quads();
        }
        gz.finish().map_err(|e| anyhow::anyhow!("gzip: {e}"))?;
        let (mut out, digest) = kept.into_parts()?;
        if let (Some(spec), Some(digest)) = (spec, digest) {
            // On a blocking thread; rendering into memory never waits.
            let (bytes, quads) = tokio::runtime::Handle::current()
                .block_on(spec.render(digest))?;
            out.write_all(&bytes)?;
            count += quads;
        }
        out.flush()?;
        Ok(count)
    }

    /// TriG: serialized here, where prefixes and graph blocks are known.
    async fn write_serialized<W: AsyncWrite + Unpin + Send>(
        &self,
        sink: &mut W,
        rx: flume::Receiver<QuadBatch>,
    ) -> anyhow::Result<u64> {
        let mut trig = Syntax::trig_writer(sink)?;
        for (prefix, ns) in PREFIXES {
            trig.write_prefix(
                &PrefixLabel::try_new(*prefix)?,
                &Iri::parse(ns)?.into(),
            )
            .await?;
        }
        let mut count = 0u64;
        while let Ok(batch) = rx.recv_async().await {
            count += batch.quad_count();
            batch.write_trig(&mut trig).await?;
        }
        trig.finish().await?;
        Ok(count)
    }

    /// RDFC-1.0: the encoded lines, sorted and without duplicates.
    async fn write_canonical<W: AsyncWrite + Unpin + Send>(
        sink: &mut W,
        rx: flume::Receiver<QuadBatch>,
        sorter: &mut CanonicalSorter,
    ) -> anyhow::Result<u64> {
        let mut count = 0u64;
        while let Ok(batch) = rx.recv_async().await {
            let QuadBatch::Encoded(lines) = batch else {
                anyhow::bail!("structured batch sent to a line-based writer");
            };
            count += lines.quads();
            sorter.push(lines).await?;
        }
        sorter.write_to(sink).await?;
        Ok(count)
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
        assert!(Output::file("out.trig".into(), true).is_err());
        assert!(Output::file("out.ttl".into(), false).is_err());
    }
}
