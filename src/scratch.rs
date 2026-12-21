//! Where a run keeps extracted archives: a directory of its own, with one
//! directory per archive that is removed with the archive's last member.

use {
    async_fs_io::{FsError, TempDir},
    std::path::Path,
    tokio::runtime::Handle,
    tokio_util::task::TaskTracker,
    tracing::warn,
};

/// The temporary directory of one run, which only this user can enter.
pub(crate) struct Scratch {
    dir:      TempDir,
    removals: TaskTracker,
}

impl Scratch {
    pub(crate) async fn create() -> Result<Self, FsError> {
        Ok(Self {
            dir:      TempDir::create_private(
                std::env::temp_dir(),
                "triplify-",
            )
            .await?,
            removals: TaskTracker::new(),
        })
    }

    /// A new directory, removed when it is dropped.
    pub(crate) async fn directory(&self) -> Result<ScratchDir, FsError> {
        Ok(ScratchDir {
            dir:      Some(TempDir::create(self.dir.path()).await?),
            removals: self.removals.clone(),
            runtime:  Handle::current(),
        })
    }

    /// Remove everything. Directories already being removed are awaited
    /// first, so that no tree is removed twice at once.
    pub(crate) async fn remove(self) {
        self.removals.close();
        self.removals.wait().await;
        // The output is what it is, whether or not this succeeds.
        if let Err(e) = self.dir.remove().await {
            warn!("cannot remove the extracted archives: {e}");
        }
    }
}

/// One archive's directory in the run's [`Scratch`].
#[derive(Debug)]
pub(crate) struct ScratchDir {
    dir:      Option<TempDir>,
    removals: TaskTracker,
    runtime:  Handle,
}

impl ScratchDir {
    pub(crate) fn path(&self) -> &Path {
        self.dir.as_ref().expect("present until dropped").path()
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        if let Some(dir) = self.dir.take() {
            let removal = async move {
                if let Err(e) = dir.remove().await {
                    warn!("cannot remove an extracted archive: {e}");
                }
            };
            // Readers drop their source on threads of their own, too.
            self.removals.spawn_on(removal, &self.runtime);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn an_archives_directory_goes_before_the_run_ends() {
        let scratch = Scratch::create().await.unwrap();
        let root = scratch.dir.path().to_owned();
        let kept = scratch.directory().await.unwrap();
        let gone = scratch.directory().await.unwrap();
        let path = gone.path().to_owned();
        async_fs_io::write_bytes(path.join("member"), b"x")
            .await
            .unwrap();
        // From a thread that knows no runtime.
        std::thread::spawn(move || drop(gone)).join().unwrap();
        scratch.removals.close();
        scratch.removals.wait().await;
        assert!(!async_fs_io::try_exists(&path).await.unwrap());
        assert!(async_fs_io::try_exists(kept.path()).await.unwrap());
        drop(kept);
        scratch.remove().await;
        assert!(!async_fs_io::try_exists(&root).await.unwrap());
    }
}
