//! Files of the integration tests, read and written through async-fs-io
//! like those of the crate itself.

#![allow(dead_code, reason = "each test binary uses some of these")]

use std::path::Path;

/// More than any file these tests read.
const MAX_BYTES: usize = 1 << 30;

pub async fn write(path: impl AsRef<Path>, content: impl AsRef<[u8]>) {
    async_fs_io::write_bytes(path, content.as_ref())
        .await
        .unwrap();
}

/// Like [`write`], creating the directories the file is in.
pub async fn write_below(path: &Path, content: impl AsRef<[u8]>) {
    async_fs_io::ensure_dir(path.parent().unwrap())
        .await
        .unwrap();
    write(path, content).await;
}

pub async fn read(path: impl AsRef<Path>) -> Vec<u8> {
    async_fs_io::read_bounded(path, MAX_BYTES).await.unwrap()
}

pub async fn read_to_string(path: impl AsRef<Path>) -> String {
    async_fs_io::read_string_bounded(path, MAX_BYTES)
        .await
        .unwrap()
}

/// The paths of a directory's entries; none when it cannot be listed.
pub async fn entries(dir: impl AsRef<Path>) -> Vec<std::path::PathBuf> {
    let mut paths = Vec::new();
    if let Ok(mut dir) = async_fs_io::DirectoryReader::open(dir).await {
        while let Ok(Some(entry)) = dir.next().await {
            paths.push(entry.path().to_owned());
        }
    }
    paths
}
