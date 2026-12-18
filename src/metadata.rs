//! Per-source metadata capture from a caller-selected input.

use {
    crate::{
        emit::{GraphEmitter, QuadSender, SourceEmitter},
        iri::{ColumnNumber, SourceIris, ViewNumber},
        source::{FileDescription, Fingerprint, SourceKind},
    },
    anyhow::{Context as _, ensure},
    csv_async::{AsyncReaderBuilder, ByteRecord},
    oxrdf::NamedNode,
    std::sync::Arc,
    tokio::io::{AsyncRead, AsyncReadExt},
};

const MAX_HEADER_BYTES: u64 = 1024 * 1024;

/// Supported delimited metadata formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DelimitedFormat {
    Csv,
    Tsv,
}

impl DelimitedFormat {
    fn kind(self) -> SourceKind {
        match self {
            Self::Csv => SourceKind::Csv,
            Self::Tsv => SourceKind::Tsv,
        }
    }

    fn delimiter(self) -> u8 {
        match self {
            Self::Csv => b',',
            Self::Tsv => b'\t',
        }
    }

    async fn read_header(self, prefix: &[u8]) -> anyhow::Result<ByteRecord> {
        let mut reader = AsyncReaderBuilder::new()
            .delimiter(self.delimiter())
            .has_headers(false)
            .create_reader(prefix);
        let mut record = ByteRecord::new();
        reader.read_byte_record(&mut record).await?;
        ensure!(
            reader.position().byte() <= MAX_HEADER_BYTES,
            "delimited header exceeds {MAX_HEADER_BYTES} bytes"
        );
        Ok(record)
    }
}

/// File metadata and the physical columns named by its first record.
#[derive(Debug)]
pub struct DelimitedSource {
    format:   DelimitedFormat,
    location: NamedNode,
    name:     String,
    size:     u64,
}

impl DelimitedSource {
    /// Supply the location of this source occurrence and the input byte size.
    ///
    /// An immutable repository URL can locate the exact revision and path.
    pub fn new(
        format: DelimitedFormat,
        location: NamedNode,
        name: String,
        size: u64,
    ) -> Self {
        Self { format, location, name, size }
    }

    /// Send structured quads to a concurrently drained Triplify channel.
    ///
    /// The first CSV or TSV record is the header, capped at 1 MiB. The rest
    /// of the input contributes to the checksum and is never parsed as cells.
    /// A size mismatch or read error is reported before any quads are sent.
    /// Content-derived IRIs identify the source and its columns. Use a
    /// different `graph` for each observed location to preserve provenance
    /// when several locations contain identical bytes.
    pub async fn capture(
        &self,
        input: impl AsyncRead + Unpin,
        graph: NamedNode,
        sender: QuadSender,
    ) -> anyhow::Result<()> {
        let limit = self
            .size
            .checked_add(1)
            .context("source byte size overflow")?;
        let mut input = input.take(limit);
        let mut prefix = Vec::new();
        (&mut input)
            .take(MAX_HEADER_BYTES + 1)
            .read_to_end(&mut prefix)
            .await?;
        let header = self.format.read_header(&prefix).await?;

        let mut fingerprint = Fingerprint::new(self.size);
        fingerprint.observe(&prefix);
        let (digest, git_blob) = fingerprint.read(&mut input).await?;
        ensure!(
            input.limit() == 1,
            "source byte length differs from the expected {}",
            self.size
        );

        let iris = SourceIris::new(digest);
        let source = Arc::new(iris.source());
        let mut out = GraphEmitter::new(graph, sender);
        FileDescription {
            kind: self.format.kind(),
            size: self.size,
            digest,
            location: Some(&self.location),
            name: Some(&self.name),
            modified: None,
            git_blob: Some(&git_blob),
            compression: None,
        }
        .emit(&source, &iris, &mut out);
        let mut emitter = SourceEmitter::new(iris, out);
        {
            let mut view = emitter.view(ViewNumber(1), None)?;
            for (index, field) in header.iter().enumerate() {
                let number = u32::try_from(index + 1)?;
                let label = String::from_utf8_lossy(field);
                view.column(ColumnNumber(number), Some(label.trim()));
                view.out().flush_if_full().await?;
            }
        }
        emitter.out().flush().await?;
        Ok(())
    }
}
