//! Files of the integration tests, read and written through async-fs-io
//! like those of the crate itself.

#![allow(dead_code, reason = "each test binary uses some of these")]

pub mod cli;

/// What `vocab` is made of here: oxrdf's terms, as oxrdf reads the output.
pub mod term {
    pub use oxrdf::NamedNodeRef as NodeRef;
}

/// Triplify's vocabulary.
#[path = "../../src/vocab.rs"]
pub mod vocab;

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

/// How a [`SilentStore`] treats the request it accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Silence {
    /// Accepts the connection and never reads from it until `finish`.
    NeverReads,
    /// Reads the request, and never answers it.
    NeverAnswers,
}

/// What a [`SilentStore`] saw of its one request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Seen {
    /// The final chunk arrived: the body looked complete.
    pub complete: bool,
    /// The client closed the connection.
    pub closed:   bool,
}

/// An RDF store that accepts one request and never answers it.
pub struct SilentStore {
    addr:     std::net::SocketAddr,
    received: tokio::sync::watch::Receiver<bool>,
    accepted: tokio::sync::watch::Receiver<bool>,
    go:       tokio::sync::oneshot::Sender<()>,
    seen:     tokio::task::JoinHandle<Seen>,
}

impl SilentStore {
    const END: &'static [u8] = b"0\r\n\r\n";

    pub async fn start(silence: Silence) -> Self {
        let listener =
            tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (tell, received) = tokio::sync::watch::channel(false);
        let (accept, accepted) = tokio::sync::watch::channel(false);
        let (go, wait) = tokio::sync::oneshot::channel();
        let seen = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            accept.send_replace(true);
            if silence == Silence::NeverReads {
                let _ = wait.await;
            }
            Self::read(stream, tell).await
        });
        Self { addr, received, accepted, go, seen }
    }

    pub fn url(&self) -> String { format!("http://{}/store", self.addr) }

    /// Wait until the store has accepted the connection.
    pub async fn accepted(&self) {
        let mut accepted = self.accepted.clone();
        accepted.wait_for(|accepted| *accepted).await.unwrap();
    }

    /// Wait until the whole body, up to its final chunk, has arrived.
    pub async fn received(&self) {
        let mut received = self.received.clone();
        received.wait_for(|received| *received).await.unwrap();
    }

    /// Start reading, if it did not yet, and report what arrived until the
    /// client closed the connection.
    pub async fn finish(self) -> Seen {
        let _ = self.go.send(());
        tokio::time::timeout(std::time::Duration::from_secs(10), self.seen)
            .await
            .expect("the client closed the connection")
            .unwrap()
    }

    async fn read(
        mut stream: tokio::net::TcpStream,
        received: tokio::sync::watch::Sender<bool>,
    ) -> Seen {
        use tokio::io::AsyncReadExt as _;
        let mut head: Vec<u8> = Vec::new();
        let mut length: Option<usize> = None;
        let mut body = 0_usize;
        let mut tail: Vec<u8> = Vec::new();
        let mut chunk = vec![0; 1 << 16];
        let mut complete = false;
        let closed = loop {
            let n = match stream.read(&mut chunk).await {
                Ok(0) | Err(_) => break true,
                Ok(n) => n,
            };
            let mut data = &chunk[..n];
            if head.is_empty() || !head.ends_with(b"\r\n\r\n") {
                // Still in the request head.
                head.extend_from_slice(data);
                let Some(end) = head
                    .windows(4)
                    .position(|w| w == b"\r\n\r\n")
                    .map(|i| i + 4)
                else {
                    continue;
                };
                let text = String::from_utf8_lossy(&head[..end]).to_lowercase();
                length = text.lines().find_map(|l| {
                    l.strip_prefix("content-length:")?.trim().parse().ok()
                });
                let extra = head.len() - end;
                head.truncate(end);
                data = &chunk[n - extra..n];
            }
            body += data.len();
            tail.extend_from_slice(data);
            let keep = tail.len().saturating_sub(Self::END.len());
            tail.drain(..keep);
            // A sized body is complete at its length, a chunked one at its
            // final chunk.
            let whole = match length {
                Some(length) => body >= length,
                None => tail == Self::END,
            };
            if whole && !complete {
                complete = true;
                received.send_replace(true);
            }
        };
        Seen { complete, closed }
    }
}
