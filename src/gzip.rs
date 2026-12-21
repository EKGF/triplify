//! Gzip output, compressed in pieces on several threads.
//!
//! This is the one place where the output is cut into pieces: one gzip stream
//! keeps up with a fraction of what the pipelines write. The pieces share
//! their predecessor's dictionary, as in `pigz`, and form a single standard
//! gzip member, so every gzip reader can decompress it. Only a bounded number
//! of them is in flight; beyond that, the writer waits.

use {
    crate::checksum::{ByteDigest, SharedDigesting},
    gzp::{
        ZWriter as _,
        deflate::Gzip,
        par::compress::{ParCompress, ParCompressBuilder},
    },
    std::io::{Read as _, Write},
    tokio::{
        io::{AsyncWriteExt as _, DuplexStream},
        sync::oneshot,
    },
    tokio_util::io::SyncIoBridge,
};

/// Text waiting to be cut into pieces.
const PIPE_BYTES: usize = 256 << 10;

/// The start of the compressor: what is written here is compressed.
pub(crate) struct GzipText {
    text:     DuplexStream,
    complete: oneshot::Sender<Complete>,
}

/// The text ended because all of it was written, not because its writer
/// failed or was cancelled.
struct Complete;

impl GzipText {
    pub(crate) fn sink(&mut self) -> &mut DuplexStream { &mut self.text }

    /// All text was written.
    pub(crate) async fn finish(mut self) -> std::io::Result<()> {
        self.text.shutdown().await?;
        // If the compressor is gone, it says why itself.
        let _ = self.complete.send(Complete);
        Ok(())
    }
}

/// Compresses what is written to its [`GzipText`].
pub(crate) struct GzipPieces {
    text:     SyncIoBridge<DuplexStream>,
    complete: oneshot::Receiver<Complete>,
}

/// The output after its data member, open for the trailer.
pub(crate) struct Compressed {
    pub(crate) out:    Box<dyn Write + Send>,
    pub(crate) digest: Option<ByteDigest>,
}

impl GzipPieces {
    pub(crate) fn new() -> (GzipText, Self) {
        let (text, compressor) = tokio::io::duplex(PIPE_BYTES);
        let (complete, completed) = oneshot::channel();
        (GzipText { text, complete }, Self {
            text:     SyncIoBridge::new(compressor),
            complete: completed,
        })
    }

    /// Compress until the text ends, on this thread and one more for every
    /// core. `None` if the text ended early: its writer knows why.
    pub(crate) fn compress(
        mut self,
        out: Box<dyn Write + Send>,
        hash: bool,
    ) -> anyhow::Result<Option<Compressed>> {
        let (out, kept) = SharedDigesting::new(out, hash);
        let threads =
            std::thread::available_parallelism().map_or(4, |n| n.get());
        // Level 6, as gzip and the single-threaded encoder default to. With
        // zlib-ng it costs half the CPU of zlib at a slightly better ratio.
        let mut gz: ParCompress<Gzip, _> = ParCompressBuilder::new()
            .compression_level(gzp::Compression::new(6))
            .num_threads(threads)
            .map_err(|e| anyhow::anyhow!("gzip threads: {e}"))?
            .from_writer(out);
        let mut buffer = vec![0; PIPE_BYTES];
        loop {
            let read = self.text.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            gz.write_all(&buffer[..read])?;
        }
        gz.finish().map_err(|e| anyhow::anyhow!("gzip: {e}"))?;
        if self.complete.blocking_recv().is_err() {
            return Ok(None);
        }
        let (out, digest) = kept.into_parts()?;
        Ok(Some(Compressed { out, digest }))
    }
}
