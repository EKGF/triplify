//! Digest manifest (`--skip-known`, `--write-manifest`): the content
//! SHA-256 of every source already captured, so a re-run over a daily dump
//! skips what an earlier run triplified.
//!
//! Format: UTF-8 text, one lowercase hex SHA-256 per line. Blank lines and
//! lines starting with `#` are ignored; anything else fails with its line
//! number. A partitioned dataset is listed by its dataset digest.

use {
    crate::{
        iri::{ContentDigest, InvalidContentDigest},
        location::Location,
        s3::{S3Store, S3Upload},
    },
    anyhow::Context as _,
    async_fs_io::{AsyncFile, FsError, with_blocking_fs},
    std::{
        collections::BTreeSet,
        ffi::OsString,
        fmt,
        num::NonZeroUsize,
        path::PathBuf,
    },
    tokio::io::{
        AsyncBufReadExt as _,
        AsyncRead,
        AsyncWriteExt as _,
        BufReader,
    },
};

/// 1-based line number in a manifest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LineNumber(pub NonZeroUsize);

impl fmt::Display for LineNumber {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// A line that is neither blank, a comment nor a digest.
#[derive(Debug, thiserror::Error)]
#[error("line {line}: {source}")]
pub struct MalformedLine {
    pub line:   LineNumber,
    #[source]
    pub source: InvalidContentDigest,
}

/// A set of content digests, kept sorted so a written manifest is stable.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DigestManifest {
    digests: BTreeSet<ContentDigest>,
}

impl DigestManifest {
    /// Parse manifest text.
    pub fn parse(text: &str) -> Result<Self, MalformedLine> {
        let mut manifest = Self::default();
        for (number, line) in (1..).zip(text.lines()) {
            manifest.add_line(number, line)?;
        }
        Ok(manifest)
    }

    /// Take the digest, if any, on the 1-based line `number`.
    fn add_line(
        &mut self,
        number: usize,
        line: &str,
    ) -> Result<(), MalformedLine> {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            return Ok(());
        }
        let digest = line.parse().map_err(|source| {
            MalformedLine {
                line: LineNumber(
                    NonZeroUsize::new(number).expect("starts at 1"),
                ),
                source,
            }
        })?;
        self.digests.insert(digest);
        Ok(())
    }

    /// Parse manifest text as it is read, keeping only the digests.
    async fn read(input: impl AsyncRead + Unpin) -> anyhow::Result<Self> {
        let mut manifest = Self::default();
        let mut lines = BufReader::with_capacity(1 << 18, input).lines();
        let mut number = 0;
        while let Some(line) = lines.next_line().await? {
            number += 1;
            manifest.add_line(number, &line)?;
        }
        Ok(manifest)
    }

    /// Read and parse a manifest from a local file or an S3 object.
    pub async fn load(
        location: &Location,
        store: &S3Store,
    ) -> anyhow::Result<Self> {
        match location {
            Location::Local(path) => {
                let file = AsyncFile::open(path).await.with_context(|| {
                    format!("cannot read manifest {}", path.display())
                })?;
                Self::read(file).await
            },
            Location::S3(url) => {
                let meta = store.head(url).await?;
                let body = store.get(url, &meta, None).await?;
                Self::read(body.into_async_read()).await
            },
        }
        .with_context(|| format!("manifest {location}"))
    }

    pub fn contains(&self, digest: &ContentDigest) -> bool {
        self.digests.contains(digest)
    }

    pub fn insert(&mut self, digest: ContentDigest) {
        self.digests.insert(digest);
    }

    pub fn len(&self) -> usize { self.digests.len() }

    pub fn is_empty(&self) -> bool { self.digests.is_empty() }

    pub fn iter(&self) -> impl Iterator<Item = &ContentDigest> {
        self.digests.iter()
    }

    /// The manifest as text: a comment line, then sorted digests.
    pub fn render(&self) -> String {
        let mut text = String::with_capacity(80 + self.digests.len() * 65);
        text.push_str("# triplify digest manifest: content SHA-256 per line\n");
        for d in &self.digests {
            text.push_str(&d.hex());
            text.push('\n');
        }
        text
    }

    /// Replace the manifest at `location` atomically: a local file is
    /// written to a temporary file beside it and renamed; an S3 object is
    /// published only once the upload completes.
    pub async fn save(
        &self,
        location: &Location,
        store: &S3Store,
    ) -> anyhow::Result<()> {
        let text = self.render();
        match location {
            Location::Local(path) => {
                // Beside the target, so that the rename replaces it at once.
                let mut temporary =
                    path.file_name().map(OsString::from).unwrap_or_default();
                temporary.push(format!(".tmp.{}", uuid::Uuid::now_v7()));
                let temporary = path.with_file_name(temporary);
                Self::replace(path.clone(), temporary, text)
                    .await
                    .with_context(|| {
                        format!("cannot write manifest {}", path.display())
                    })
            },
            Location::S3(url) => {
                let mut upload =
                    S3Upload::start(store, url, "text/plain; charset=utf-8")
                        .await?;
                let mut w = upload.writer();
                if let Err(e) = w.write_all(text.as_bytes()).await {
                    upload.abort().await;
                    return Err(e).with_context(|| {
                        format!("cannot write manifest {url}")
                    });
                }
                if let Err(e) = w.shutdown().await {
                    upload.abort().await;
                    return Err(e).with_context(|| {
                        format!("cannot write manifest {url}")
                    });
                }
                drop(w);
                upload.commit().await
            },
        }
    }

    /// Write `text` to `temporary`, sync it and rename it to `path`. One
    /// native job, so a cancelled run leaves no half-finished replacement.
    async fn replace(
        path: PathBuf,
        temporary: PathBuf,
        text: String,
    ) -> Result<(), FsError> {
        with_blocking_fs(move |fs| {
            let written = fs
                .write_new_synced(&temporary, text.as_bytes())
                .and_then(|()| fs.rename(&temporary, &path));
            let Err(primary) = written else {
                return Ok(());
            };
            Err(match fs.try_exists(&temporary) {
                Ok(false) => primary,
                _ => {
                    match fs.remove_file(&temporary) {
                        Ok(()) => primary,
                        Err(cleanup) => {
                            FsError::Cleanup {
                                primary: Box::new(primary),
                                cleanup: Box::new(cleanup),
                            }
                        },
                    }
                },
            })
        })
        .await
    }
}

impl Extend<ContentDigest> for DigestManifest {
    fn extend<I: IntoIterator<Item = ContentDigest>>(&mut self, iter: I) {
        self.digests.extend(iter);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str =
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
    const B: &str =
        "2c26b46b68ffc68ff99b453c1d30413413422d706483bfa0f98a5e886266e7ae";

    #[test]
    fn parses_digests_comments_and_blank_lines() {
        let m = DigestManifest::parse(&format!(
            "# header\n\n{A}\n  {B}  \n# {A}\n{A}\n"
        ))
        .unwrap();
        assert_eq!(m.len(), 2);
        assert!(m.contains(&A.parse().unwrap()));
        assert!(m.contains(&B.parse().unwrap()));
    }

    #[test]
    fn empty_text_is_an_empty_manifest() {
        assert!(DigestManifest::parse("").unwrap().is_empty());
    }

    #[test]
    fn malformed_line_reports_its_number() {
        for bad in [
            &A[..63],
            &A.to_uppercase(),
            "not a digest",
            &format!("{A}0"),
        ] {
            let e = DigestManifest::parse(&format!("# c\n{A}\n\n{bad}\n"))
                .unwrap_err();
            assert_eq!(e.line.0.get(), 4, "{bad}");
            assert!(e.to_string().starts_with("line 4: "), "{e}");
        }
    }

    #[test]
    fn render_round_trips_sorted() {
        let m = DigestManifest::parse(&format!("{A}\n{B}\n")).unwrap();
        let text = m.render();
        let lines: Vec<&str> =
            text.lines().filter(|l| !l.starts_with('#')).collect();
        assert_eq!(lines, [B, A]);
        assert_eq!(DigestManifest::parse(&text).unwrap(), m);
    }

    #[tokio::test]
    async fn save_replaces_a_local_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known.txt");
        async_fs_io::write_bytes(&path, b"garbage").await.unwrap();
        let m = DigestManifest::parse(A).unwrap();
        let loc = Location::Local(path.clone());
        m.save(&loc, &S3Store::default()).await.unwrap();
        let back = DigestManifest::load(&loc, &S3Store::default())
            .await
            .unwrap();
        assert_eq!(back, m);
        assert_eq!(entries(dir.path()).await, 1);
    }

    #[tokio::test]
    async fn a_failed_save_leaves_no_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known.txt");
        // A directory that is not empty cannot be replaced by a file.
        async_fs_io::ensure_dir(path.join("sub")).await.unwrap();
        let e = DigestManifest::parse(A)
            .unwrap()
            .save(&Location::Local(path), &S3Store::default())
            .await
            .unwrap_err();
        assert!(
            e.to_string().starts_with("cannot write manifest"),
            "{e}"
        );
        assert_eq!(entries(dir.path()).await, 1);
    }

    #[tokio::test]
    async fn a_malformed_file_names_the_manifest_and_line() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known.txt");
        async_fs_io::write_bytes(&path, b"# c\r\nnope\r\n")
            .await
            .unwrap();
        let e =
            DigestManifest::load(&Location::Local(path), &S3Store::default())
                .await
                .unwrap_err();
        let e = format!("{e:#}");
        assert!(
            e.starts_with("manifest ") && e.contains(": line 2: "),
            "{e}"
        );
    }

    async fn entries(dir: &std::path::Path) -> usize {
        let mut entries =
            async_fs_io::DirectoryReader::open(dir).await.unwrap();
        let mut count = 0;
        while entries.next().await.unwrap().is_some() {
            count += 1;
        }
        count
    }
}
