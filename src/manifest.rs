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
    std::{collections::BTreeSet, fmt, io::Write as _, num::NonZeroUsize},
    tokio::io::AsyncWriteExt as _,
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
        let mut digests = BTreeSet::new();
        for (number, line) in (1..).zip(text.lines()) {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let digest = line.parse().map_err(|source| {
                MalformedLine {
                    line: LineNumber(
                        NonZeroUsize::new(number).expect("starts at 1"),
                    ),
                    source,
                }
            })?;
            digests.insert(digest);
        }
        Ok(Self { digests })
    }

    /// Read and parse a manifest from a local file or an S3 object.
    pub async fn load(
        location: &Location,
        store: &S3Store,
    ) -> anyhow::Result<Self> {
        let bytes = match location {
            Location::Local(path) => {
                tokio::fs::read(path).await.with_context(|| {
                    format!("cannot read manifest {}", path.display())
                })?
            },
            Location::S3(url) => {
                let meta = store.head(url).await?;
                store
                    .get(url, &meta, None)
                    .await?
                    .collect()
                    .await
                    .with_context(|| format!("cannot read manifest {url}"))?
                    .into_bytes()
                    .to_vec()
            },
        };
        let text = std::str::from_utf8(&bytes)
            .with_context(|| format!("manifest {location} is not UTF-8"))?;
        Self::parse(text).with_context(|| format!("manifest {location}"))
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
                let path = path.clone();
                tokio::task::spawn_blocking(move || {
                    let dir = match path.parent() {
                        Some(p) if !p.as_os_str().is_empty() => p.to_owned(),
                        _ => std::path::PathBuf::from("."),
                    };
                    let mut tmp = tempfile::NamedTempFile::new_in(&dir)
                        .with_context(|| {
                            format!("cannot create a file in {}", dir.display())
                        })?;
                    tmp.write_all(text.as_bytes())?;
                    tmp.as_file().sync_all()?;
                    tmp.persist(&path).with_context(|| {
                        format!("cannot write manifest {}", path.display())
                    })?;
                    anyhow::Ok(())
                })
                .await?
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
        std::fs::write(&path, "garbage").unwrap();
        let m = DigestManifest::parse(A).unwrap();
        let loc = Location::Local(path.clone());
        m.save(&loc, &S3Store::default()).await.unwrap();
        let back = DigestManifest::load(&loc, &S3Store::default())
            .await
            .unwrap();
        assert_eq!(back, m);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
