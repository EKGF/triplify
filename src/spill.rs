//! Temporary files for what does not fit in memory, read and written
//! without blocking the runtime.
//!
//! `SpillFile` is the only place that touches the disk for a view's
//! suggested values ([`crate::suggest::spool`]) and its row keys
//! ([`crate::mapping::KeyLedger`]). Both collect in plain memory and only write
//! at the points where a reader also waits for the output, so one await
//! gives back-pressure for all of it.
//!
//! Readers that run on a thread of their own (Parquet, workbooks, JSON, ...)
//! use the same code through `wait_on_thread`.

use {
    async_fs_io::{AsyncFile, FsError},
    std::{io::SeekFrom, path::PathBuf},
};

/// A spill that could not be written or read back.
#[derive(Debug, thiserror::Error)]
pub enum SpillError {
    #[error(transparent)]
    File(#[from] FsError),
    /// The file does not hold what was written to it.
    #[error("a temporary file is corrupt: {0}")]
    Corrupt(&'static str),
    #[error("a reader's thread has no Tokio runtime to wait on")]
    NoRuntime(#[from] tokio::runtime::TryCurrentError),
}

/// Bytes in a [`SpillFile`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct Extent {
    start: u64,
    len:   usize,
}

impl Extent {
    pub(crate) fn new(start: u64, len: usize) -> Self { Self { start, len } }

    pub(crate) fn start(self) -> u64 { self.start }

    pub(crate) fn len(self) -> usize { self.len }
}

/// An append-only anonymous temporary file that exists only once something
/// is written. It has no name, so the operating system removes it when it is
/// closed: after success, a failure, a dropped future or a killed process.
#[derive(Default)]
pub(crate) struct SpillFile {
    file:      Option<AsyncFile>,
    end:       u64,
    /// Where the file's cursor is, unless an operation was given up on.
    cursor:    Option<u64>,
    /// Instead of the system's temporary directory.
    directory: Option<PathBuf>,
}

impl SpillFile {
    #[cfg(test)]
    pub(crate) fn new_in(directory: PathBuf) -> Self {
        Self { directory: Some(directory), ..Self::default() }
    }

    /// The number of bytes written.
    pub(crate) fn end(&self) -> u64 { self.end }

    /// Append `bytes`, returning once the operating system has them. If the
    /// future is dropped, nothing was appended: the next append overwrites
    /// whatever part was.
    pub(crate) async fn append(
        &mut self,
        bytes: &[u8],
    ) -> Result<Extent, SpillError> {
        let file = match &mut self.file {
            Some(file) => file,
            none => {
                let directory =
                    self.directory.clone().unwrap_or_else(std::env::temp_dir);
                none.insert(AsyncFile::anonymous(directory).await?)
            },
        };
        if self.cursor.take() != Some(self.end) {
            file.seek(SeekFrom::Start(self.end)).await?;
        }
        file.write_all(bytes).await?;
        file.flush().await?;
        let extent = Extent::new(self.end, bytes.len());
        self.end += bytes.len() as u64;
        self.cursor = Some(self.end);
        Ok(extent)
    }

    /// The bytes of `extent`, in `buffer`'s allocation.
    pub(crate) async fn read(
        &mut self,
        extent: Extent,
        mut buffer: Vec<u8>,
    ) -> Result<Vec<u8>, SpillError> {
        let file = self
            .file
            .as_mut()
            .ok_or(SpillError::Corrupt("nothing was written to it"))?;
        if self.cursor.take() != Some(extent.start) {
            file.seek(SeekFrom::Start(extent.start)).await?;
        }
        buffer.resize(extent.len, 0);
        file.read_exact(&mut buffer).await?;
        self.cursor = Some(extent.start + extent.len as u64);
        Ok(buffer)
    }
}

impl std::fmt::Debug for SpillFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SpillFile")
            .field("open", &self.file.is_some())
            .field("end", &self.end)
            .finish_non_exhaustive()
    }
}

/// Complete `work` on the calling thread, which must be one a reader has to
/// itself (a native job). Panics on a thread that runs async tasks.
pub(crate) fn wait_on_thread<F: Future>(
    work: F,
) -> Result<F::Output, SpillError> {
    Ok(tokio::runtime::Handle::try_current()?.block_on(work))
}

/// A disk that answers no request until it is released.
///
/// Tokio runs file operations on its blocking pool. The test runtime has one
/// such thread, and this occupies it, so an operation started on the runtime
/// waits exactly as it would for a slow disk. Code that does the I/O itself
/// is not held up, and so completes without ever being pending.
#[cfg(test)]
pub(crate) struct StalledDisk {
    release: std::sync::mpsc::Sender<()>,
}

#[cfg(test)]
impl StalledDisk {
    /// A current-thread runtime whose disk can be stalled.
    pub(crate) fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .max_blocking_threads(1)
            .build()
            .unwrap()
    }

    /// Nothing is left in `dir`, which this removes: that fails otherwise.
    pub(crate) fn assert_empty(dir: &std::path::Path) {
        Self::runtime()
            .block_on(async_fs_io::remove_dir(dir))
            .unwrap();
    }

    pub(crate) fn stall() -> Self {
        let (release, released) = std::sync::mpsc::channel();
        tokio::task::spawn_blocking(move || released.recv());
        Self { release }
    }

    pub(crate) fn release(self) { self.release.send(()).unwrap(); }

    /// Run `work`, which needs the stalled disk, next to another task on the
    /// same thread. The disk answers only after that task has made progress,
    /// which it cannot while `work` blocks the thread.
    pub(crate) async fn assert_not_blocked_by<F: Future>(
        self,
        work: F,
    ) -> F::Output {
        const TICKS: usize = 100;
        let ticks = std::rc::Rc::new(std::cell::Cell::new(0));
        let other = async {
            while ticks.get() < TICKS {
                ticks.set(ticks.get() + 1);
                tokio::task::yield_now().await;
            }
            self.release();
        };
        let work = async {
            let output = work.await;
            assert_eq!(
                ticks.get(),
                TICKS,
                "the spill completed without waiting for the disk, so it \
                 blocked the runtime's thread"
            );
            output
        };
        tokio::join!(work, other).0
    }

    /// Wait until every operation given up on has ended.
    pub(crate) async fn settled() {
        tokio::task::spawn_blocking(|| ()).await.unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extents_come_back_and_nothing_is_left() {
        let dir = tempfile::tempdir().unwrap();
        StalledDisk::runtime().block_on(async {
            let mut spill = SpillFile::new_in(dir.path().to_owned());
            let disk = StalledDisk::stall();
            let a = disk
                .assert_not_blocked_by(spill.append(b"first"))
                .await
                .unwrap();
            let b = spill.append(b"second").await.unwrap();
            let disk = StalledDisk::stall();
            let read = disk
                .assert_not_blocked_by(spill.read(b, Vec::new()))
                .await
                .unwrap();
            assert_eq!(read, b"second");
            assert_eq!(spill.read(a, read).await.unwrap(), b"first");
        });
        StalledDisk::assert_empty(dir.path());
    }

    /// Dropping the future at any await leaves the spill usable, with only
    /// what was appended before.
    #[test]
    fn a_dropped_append_is_not_appended_and_leaves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        StalledDisk::runtime().block_on(async {
            let mut spill = SpillFile::new_in(dir.path().to_owned());
            // While the file is being created, and while it is written.
            for kept in [&b""[..], b"kept"] {
                if !kept.is_empty() {
                    spill.append(kept).await.unwrap();
                }
                let disk = StalledDisk::stall();
                let mut append = Box::pin(spill.append(b"given up"));
                assert!(futures::poll!(append.as_mut()).is_pending());
                drop(append);
                disk.release();
                StalledDisk::settled().await;
                assert_eq!(spill.end(), kept.len() as u64);
            }
            spill.append(b"!").await.unwrap();
            let all = spill.read(Extent::new(0, 5), Vec::new()).await;
            assert_eq!(all.unwrap(), b"kept!");
        });
        StalledDisk::assert_empty(dir.path());
    }

    #[test]
    fn a_missing_directory_fails_with_its_name() {
        let dir = tempfile::tempdir().unwrap();
        let gone = dir.path().join("gone");
        StalledDisk::runtime().block_on(async {
            let mut spill = SpillFile::new_in(gone.clone());
            let error = spill.append(b"x").await.unwrap_err();
            assert!(matches!(
                error,
                SpillError::File(FsError::AnonymousIo { .. })
            ));
            assert!(error.to_string().contains("gone"), "{error}");
        });
    }

    /// A reader's own thread waits on the same code.
    #[test]
    fn a_thread_waits_for_the_same_operations() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .max_blocking_threads(2)
            .build()
            .unwrap();
        let read = runtime.block_on(async {
            tokio::task::spawn_blocking(|| {
                let mut spill = SpillFile::default();
                let x = wait_on_thread(spill.append(b"x")).unwrap().unwrap();
                wait_on_thread(spill.read(x, Vec::new())).unwrap()
            })
            .await
            .unwrap()
        });
        assert_eq!(read.unwrap(), b"x");
        assert!(matches!(
            wait_on_thread(async {}),
            Err(SpillError::NoRuntime(_))
        ));
    }
}
