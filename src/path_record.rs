//! Whether, and how, a local path is recorded in the output.
//!
//! By default no local path is: output gets shared, and a path such as
//! `/Users/<name>/clients/acme/export.csv` names a user, a client and
//! folders. `--record-paths` opts in, for forensic and audit use:
//!
//! - `full` (the bare flag): the path as a `file:` IRI, and its SHA-256;
//! - `hash`: only the SHA-256 of the path.
//!
//! The SHA-256 is over the bytes of the canonical absolute path (on Unix
//! the raw bytes, elsewhere UTF-8), unsalted, so an auditor can check it
//! against a path they know with `printf '%s' PATH | sha256sum`. That also
//! means anyone can confirm a guess: user and client names are guessable,
//! so `hash` hides a path only from readers who do not guess.

use {
    crate::{
        emit::{GraphEmitter, Node},
        iri::{ContentDigest, LocationIris},
        personal_data::Disclosures,
        vocab::{prov, rdf, spdx, xsd},
    },
    oxrdf::{Literal, NamedNode},
    sha2::{Digest as _, Sha256},
    std::{
        fmt,
        path::{Path, PathBuf},
        sync::Arc,
    },
};

/// What `--record-paths` records of a local path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum PathRecord {
    /// The path as a `file:` IRI, and its SHA-256.
    Full,
    /// Only the SHA-256 of the path.
    Hash,
}

impl fmt::Display for PathRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Full => "full",
            Self::Hash => "hash",
        })
    }
}

/// The run's rule for local paths: none recorded, unless `--record-paths`.
/// It also notes the personal data in what it lets through.
#[derive(Debug, Clone, Default)]
pub struct PathPolicy {
    record:      Option<PathRecord>,
    disclosures: Disclosures,
}

impl PathPolicy {
    pub fn new(record: Option<PathRecord>, disclosures: Disclosures) -> Self {
        Self { record, disclosures }
    }

    /// Whether the path itself, and other local detail such as a local
    /// repository's commit, may be written.
    pub fn records_full_paths(&self) -> bool {
        self.record == Some(PathRecord::Full)
    }

    /// Where personal data in what was written is noted.
    pub fn disclosures(&self) -> &Disclosures { &self.disclosures }

    /// State where `subject` was found on this machine, as far as the
    /// policy allows: `prov:atLocation` a `prov:Location` with the path's
    /// `spdx:Checksum`, named by the path's `file:` IRI with `full`.
    pub fn describe(
        &self,
        subject: &Node,
        path: &LocalPath,
        out: &mut GraphEmitter,
    ) {
        self.describe_at(subject, path, path.file_url(), out);
    }

    /// The same for a directory, whose `file:` IRI ends with `/`. The
    /// SHA-256 is over its path without one.
    pub fn describe_directory(
        &self,
        subject: &Node,
        dir: &LocalPath,
        out: &mut GraphEmitter,
    ) {
        self.describe_at(subject, dir, dir.directory_url(), out);
    }

    fn describe_at(
        &self,
        subject: &Node,
        path: &LocalPath,
        url: Option<NamedNode>,
        out: &mut GraphEmitter,
    ) {
        let Some(record) = self.record else { return };
        if record == PathRecord::Full {
            self.disclosures.note(
                subject,
                prov::AT_LOCATION,
                self.disclosures.detector().in_path(path.as_path()),
            );
        }
        let digest = path.digest();
        let iris = digest.iris();
        let location: Node = match (record, url) {
            (PathRecord::Full, Some(url)) => Arc::new(url),
            (PathRecord::Full, None) | (PathRecord::Hash, _) => {
                Arc::new(iris.location())
            },
        };
        out.quad(subject.clone(), prov::AT_LOCATION, &location);
        out.quad(location.clone(), rdf::TYPE, prov::LOCATION);
        let ck: Node = Arc::new(iris.checksum());
        out.quad(location, spdx::CHECKSUM, &ck);
        out.quad(ck.clone(), rdf::TYPE, spdx::CHECKSUM_CLASS);
        out.quad(ck.clone(), spdx::ALGORITHM, spdx::SHA256);
        out.quad(
            ck,
            spdx::CHECKSUM_VALUE,
            Literal::new_typed_literal(digest.hex(), xsd::HEX_BINARY),
        );
    }
}

/// An absolute path on this machine: a file or directory that was read,
/// or a file that was written.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct LocalPath(PathBuf);

impl LocalPath {
    /// A path that is absolute already, such as a canonicalized one.
    pub fn absolute(path: PathBuf) -> Option<Self> {
        path.is_absolute().then_some(Self(path))
    }

    pub fn as_path(&self) -> &Path { &self.0 }

    /// Its `file:` IRI (`file:///a%20b/c.csv`), for a directory with a
    /// trailing `/`.
    pub fn file_url(&self) -> Option<NamedNode> {
        let url = url::Url::from_file_path(&self.0).ok()?;
        NamedNode::new(String::from(url)).ok()
    }

    /// The same, as a directory.
    pub fn directory_url(&self) -> Option<NamedNode> {
        let url = url::Url::from_directory_path(&self.0).ok()?;
        NamedNode::new(String::from(url)).ok()
    }

    /// The SHA-256 of the path's bytes.
    pub fn digest(&self) -> PathDigest {
        PathDigest(ContentDigest::new(
            Sha256::digest(self.bytes().as_ref()).into(),
        ))
    }

    #[cfg(unix)]
    fn bytes(&self) -> std::borrow::Cow<'_, [u8]> {
        use std::os::unix::ffi::OsStrExt as _;
        self.0.as_os_str().as_bytes().into()
    }

    #[cfg(not(unix))]
    fn bytes(&self) -> std::borrow::Cow<'_, [u8]> {
        self.0.to_string_lossy().into_owned().into_bytes().into()
    }
}

/// The SHA-256 of a local path's bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PathDigest(ContentDigest);

impl PathDigest {
    pub fn hex(&self) -> String { self.0.hex() }

    fn iris(&self) -> LocationIris { LocationIris::new(self.0) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn the_digest_is_the_sha256_of_the_path_bytes() {
        let path = LocalPath::absolute("/tmp/a b/é.csv".into()).unwrap();
        assert_eq!(
            path.digest().hex(),
            hex::encode(Sha256::digest("/tmp/a b/é.csv".as_bytes()))
        );
        assert_eq!(
            path.file_url().unwrap().as_str(),
            "file:///tmp/a%20b/%C3%A9.csv"
        );
    }

    #[test]
    fn a_relative_path_is_not_local_path() {
        assert!(LocalPath::absolute("a.csv".into()).is_none());
    }
}
