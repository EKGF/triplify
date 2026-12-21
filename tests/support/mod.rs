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

/// An RDF store that takes the first bytes of one request and then nothing
/// until it is released.
pub struct StallingStore {
    addr:    std::net::SocketAddr,
    stalled: tokio::sync::watch::Receiver<bool>,
    release: tokio::sync::oneshot::Sender<()>,
    body:    tokio::task::JoinHandle<Vec<u8>>,
}

impl StallingStore {
    /// Stall after about `first` bytes.
    pub async fn start(first: usize) -> Self {
        let listener =
            tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (tell, stalled) = tokio::sync::watch::channel(false);
        let (release, released) = tokio::sync::oneshot::channel();
        let body = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let request = Self::answer(stream, first, tell, released);
            request.await.unwrap()
        });
        Self { addr, stalled, release, body }
    }

    pub fn url(&self) -> String { format!("http://{}/store", self.addr) }

    /// Wait until the store takes nothing more.
    pub async fn stalled(&self) {
        let mut stalled = self.stalled.clone();
        stalled.wait_for(|stalled| *stalled).await.unwrap();
    }

    /// Take the rest and return the whole body.
    pub async fn release(self) -> Vec<u8> {
        self.release.send(()).unwrap();
        self.body.await.unwrap()
    }

    /// Close the connection.
    pub async fn close(self) {
        self.body.abort();
        let _ = self.body.await;
    }

    async fn answer(
        stream: tokio::net::TcpStream,
        first: usize,
        stalled: tokio::sync::watch::Sender<bool>,
        released: tokio::sync::oneshot::Receiver<()>,
    ) -> std::io::Result<Vec<u8>> {
        use tokio::io::{
            AsyncBufReadExt as _,
            AsyncReadExt as _,
            AsyncWriteExt as _,
        };
        let mut stream = tokio::io::BufReader::new(stream);
        let mut line = String::new();
        while line != "\r\n" {
            line.clear();
            stream.read_line(&mut line).await?;
        }
        let mut body = Vec::new();
        let mut released = Some(released);
        loop {
            line.clear();
            stream.read_line(&mut line).await?;
            let size = usize::from_str_radix(line.trim_end(), 16)
                .map_err(std::io::Error::other)?;
            if size == 0 {
                break;
            }
            let start = body.len();
            body.resize(start + size, 0);
            stream.read_exact(&mut body[start..]).await?;
            stream.read_line(&mut line).await?;
            if body.len() >= first &&
                let Some(released) = released.take()
            {
                stalled.send_replace(true);
                released.await.map_err(std::io::Error::other)?;
            }
        }
        stream.read_line(&mut line).await?;
        let answer = b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n";
        stream.write_all(answer).await?;
        Ok(body)
    }
}
