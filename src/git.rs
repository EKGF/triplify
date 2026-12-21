//! Git provenance of a source file: which repo, which commit, which path, and
//! whether the bytes we read are what that commit holds. It comes from the
//! work tree a local file is in, or from the metadata of an S3 object.

mod remote;

pub use remote::GitRemote;
use {
    crate::{
        emit::Node,
        path_record::PathPolicy,
        vocab::{dcat, prov, raw},
    },
    async_fs_io::{BlockingFs, with_blocking_fs},
    oxrdf::Literal,
    std::{fmt, path::PathBuf, str::FromStr},
    tracing::debug,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitOrigin {
    /// Fetch URL of the default remote, without credentials.
    remote: Option<GitRemote>,
    commit: String,
    /// Path relative to the work tree, `/`-separated.
    path:   String,
    state:  TreeState,
}

/// What is known about the captured bytes compared with the commit.
#[derive(Debug, Clone, PartialEq, Eq)]
enum TreeState {
    /// Blob id of the path in `HEAD`, `None` when untracked: compare it.
    Head(Option<String>),
    /// Stated by the object's metadata.
    Stated(bool),
    /// Not compared, so `raw:gitModified` is not stated.
    Unknown,
}

impl GitOrigin {
    /// Best effort: a file outside any repository simply has no git origin.
    pub async fn discover(file: PathBuf) -> Option<Self> {
        let path = file.clone();
        // gix reads the repository itself, so all of it is one native job.
        match with_blocking_fs(move |fs| Self::discover_native(fs, &path)).await
        {
            Ok(origin) => origin,
            Err(e) => {
                debug!("no git origin for {}: {e:#}", file.display());
                None
            },
        }
    }

    fn discover_native(
        fs: &BlockingFs,
        file: &std::path::Path,
    ) -> anyhow::Result<Option<Self>> {
        let Some(dir) = file.parent() else {
            return Ok(None)
        };
        let repo = gix::discover(dir)?;
        let Some(workdir) = repo.workdir() else {
            return Ok(None)
        };
        let workdir = fs.canonicalize(workdir)?;
        let rel = file.strip_prefix(&workdir)?;
        let path = rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
        let commit = repo.head_commit()?;
        let head_blob = commit
            .tree()?
            .lookup_entry_by_path(rel)?
            .map(|e| e.object_id().to_string());
        let remote = repo
            .find_default_remote(gix::remote::Direction::Fetch)
            .and_then(Result::ok)
            .and_then(|r| {
                r.url(gix::remote::Direction::Fetch).map(GitRemote::new)
            })
            .transpose()
            .map_err(anyhow::Error::msg)?;
        Ok(Some(Self {
            remote,
            commit: commit.id.to_string(),
            path,
            state: TreeState::Head(head_blob),
        }))
    }

    /// The git origin of `source`, as far as `paths` allows. A work tree
    /// with a network remote is named by it, its commit and the path in
    /// it, which reveal nothing about this machine; one without is local
    /// detail, recorded only with `--record-paths=full`.
    pub fn describe(
        &self,
        source: &Node,
        working_blob: Option<&str>,
        paths: &PathPolicy,
        out: &mut crate::emit::GraphEmitter,
    ) {
        let network = self.remote.as_ref().is_some_and(GitRemote::is_network);
        if !network && !paths.records_full_paths() {
            return;
        }
        let lit = Literal::new_simple_literal;
        if let Some(remote) = &self.remote {
            let disclosures = paths.disclosures();
            disclosures.note(
                source,
                raw::GIT_REPOSITORY,
                disclosures.detector().in_text(&remote.to_string()),
            );
            out.quad(
                source.clone(),
                raw::GIT_REPOSITORY,
                lit(remote.to_string()),
            );
            if let Some(iri) = remote.iri().filter(|_| network) {
                out.quad(source.clone(), prov::WAS_DERIVED_FROM, iri);
            }
        }
        out.quad(
            source.clone(),
            raw::GIT_COMMIT,
            lit(self.commit.clone()),
        );
        out.quad(
            source.clone(),
            raw::GIT_PATH,
            lit(self.path.clone()),
        );
        let modified = match (&self.state, working_blob) {
            (TreeState::Head(head), Some(blob)) => {
                Some(head.as_deref() != Some(blob))
            },
            (TreeState::Stated(modified), _) => Some(*modified),
            (TreeState::Head(_), None) | (TreeState::Unknown, _) => None,
        };
        if let Some(modified) = modified {
            out.quad(
                source.clone(),
                raw::GIT_MODIFIED,
                Literal::from(modified),
            );
        }
        // Only bytes known to be the commit's are downloadable from it.
        if modified == Some(false) &&
            let Some(url) = self
                .remote
                .as_ref()
                .and_then(|r| r.download_url(&self.commit, &self.path))
        {
            out.quad(source.clone(), dcat::DOWNLOAD_URL, url);
        }
    }
}

/// A git origin property that object metadata can state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitProperty {
    Repository,
    Commit,
    Path,
    Modified,
}

impl FromStr for GitProperty {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(match s {
            "gitRepository" => Self::Repository,
            "gitCommit" => Self::Commit,
            "gitPath" => Self::Path,
            "gitModified" => Self::Modified,
            _ => {
                return Err(format!(
                    "unknown git property {s:?}: use gitRepository, \
                     gitCommit, gitPath or gitModified"
                ));
            },
        })
    }
}

/// The name of an S3 user metadata entry, without `x-amz-meta-`. S3 stores
/// the names in lower case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetadataKey(Box<str>);

impl FromStr for MetadataKey {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let key = s.to_ascii_lowercase();
        let key = key.strip_prefix("x-amz-meta-").unwrap_or(&key);
        if key.is_empty() || key.contains(char::is_whitespace) {
            return Err(format!("{s:?} is not a metadata key"));
        }
        Ok(Self(key.into()))
    }
}

impl fmt::Display for MetadataKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// One `--git-metadata KEY=PROPERTY`: the metadata key that states a git
/// origin property.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitMetadataRule {
    key:      MetadataKey,
    property: GitProperty,
}

impl FromStr for GitMetadataRule {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let (key, property) = s
            .rsplit_once('=')
            .ok_or_else(|| format!("{s:?} is not KEY=PROPERTY"))?;
        Ok(Self {
            key:      key.parse()?,
            property: property.parse()?,
        })
    }
}

/// Which metadata keys of an S3 object state its git origin. By default
/// `git-repository`, `git-commit` and `git-path`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitMetadataKeys {
    repository: MetadataKey,
    commit:     MetadataKey,
    path:       MetadataKey,
    modified:   Option<MetadataKey>,
}

impl Default for GitMetadataKeys {
    fn default() -> Self {
        let key = |k: &str| MetadataKey(k.into());
        Self {
            repository: key("git-repository"),
            commit:     key("git-commit"),
            path:       key("git-path"),
            modified:   None,
        }
    }
}

impl FromIterator<GitMetadataRule> for GitMetadataKeys {
    /// The defaults, with the key of each property a rule names replaced.
    fn from_iter<I: IntoIterator<Item = GitMetadataRule>>(rules: I) -> Self {
        let mut keys = Self::default();
        for GitMetadataRule { key, property } in rules {
            match property {
                GitProperty::Repository => keys.repository = key,
                GitProperty::Commit => keys.commit = key,
                GitProperty::Path => keys.path = key,
                GitProperty::Modified => keys.modified = Some(key),
            }
        }
        keys
    }
}

impl GitMetadataKeys {
    /// Take the git origin out of an object's metadata `entries`. `None`
    /// when no entry states one. An origin that is incomplete or malformed
    /// is an error, and leaves every entry in place.
    pub fn take(
        &self,
        entries: &mut Vec<(String, String)>,
    ) -> Result<Option<GitOrigin>, String> {
        let get = |key: &MetadataKey| {
            entries
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(&key.0))
                .map(|(_, v)| v.trim())
        };
        let remote = get(&self.repository);
        let commit = get(&self.commit);
        let path = get(&self.path);
        let modified = self.modified.as_ref().and_then(get);
        if [remote, commit, path, modified].iter().all(Option::is_none) {
            return Ok(None);
        }
        let commit = commit
            .ok_or_else(|| format!("no {} entry", self.commit))?
            .to_ascii_lowercase();
        if !matches!(commit.len(), 40 | 64) ||
            !commit.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(format!(
                "{} {commit:?} is not a full commit id",
                self.commit
            ));
        }
        let path = path.ok_or_else(|| format!("no {} entry", self.path))?;
        // `=?...?=` is how S3 returns text it could not put in a header.
        if path.is_empty() ||
            path.starts_with(['/', '\\']) ||
            path.contains('\\') ||
            path.starts_with("=?")
        {
            return Err(format!(
                "{} {path:?} is not a path relative to the repository",
                self.path
            ));
        }
        let state = match modified {
            None => TreeState::Unknown,
            Some("true") => TreeState::Stated(true),
            Some("false") => TreeState::Stated(false),
            Some(other) => {
                return Err(format!("{other:?} is not true or false"));
            },
        };
        let remote = remote
            .filter(|r| !r.is_empty())
            .map(GitRemote::parse)
            .transpose()
            .map_err(|e| format!("{}: {e}", self.repository))?;
        let origin = GitOrigin { remote, commit, path: path.to_owned(), state };
        let used = [
            Some(&self.repository),
            Some(&self.commit),
            Some(&self.path),
            self.modified.as_ref(),
        ];
        entries.retain(|(k, _)| {
            !used.iter().flatten().any(|u| k.eq_ignore_ascii_case(&u.0))
        });
        Ok(Some(origin))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const COMMIT: &str = "7cb0e12ad31958cab0cac1994784b5ccd90c8d8b";

    fn entries(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    #[test]
    fn the_default_keys_state_an_origin_of_unknown_state() {
        let mut e = entries(&[
            ("git-commit", COMMIT),
            ("git-path", "data/a.csv"),
            ("git-repository", "https://example.org/r.git"),
            ("source-system", "crm"),
        ]);
        let origin = GitMetadataKeys::default().take(&mut e).unwrap().unwrap();
        assert_eq!(origin, GitOrigin {
            remote: Some(
                GitRemote::parse("https://example.org/r.git").unwrap()
            ),
            commit: COMMIT.into(),
            path:   "data/a.csv".into(),
            state:  TreeState::Unknown,
        });
        assert_eq!(e, entries(&[("source-system", "crm")]));
    }

    #[test]
    fn rules_replace_the_key_of_the_property_they_name() {
        let keys: GitMetadataKeys =
            ["X-Amz-Meta-Rev=gitCommit", "dirty=gitModified"]
                .map(|r| r.parse().unwrap())
                .into_iter()
                .collect();
        let mut e = entries(&[
            ("dirty", "true"),
            ("git-path", "a.csv"),
            ("rev", COMMIT),
        ]);
        let origin = keys.take(&mut e).unwrap().unwrap();
        assert_eq!(origin.state, TreeState::Stated(true));
        assert!(e.is_empty());
    }

    #[test]
    fn an_incomplete_or_malformed_origin_leaves_the_entries() {
        for pairs in [
            &[("git-repository", "r")][..],
            &[("git-commit", COMMIT)],
            &[("git-commit", "main"), ("git-path", "a.csv")],
            &[("git-commit", COMMIT), ("git-path", "/a.csv")],
            &[("git-commit", COMMIT), ("git-path", "a\\b.csv")],
        ] {
            let mut e = entries(pairs);
            assert!(GitMetadataKeys::default().take(&mut e).is_err());
            assert_eq!(e, entries(pairs));
        }
        let mut none = entries(&[("owner", "x")]);
        assert_eq!(
            GitMetadataKeys::default().take(&mut none),
            Ok(None)
        );
    }

    #[test]
    fn rules_are_validated() {
        assert!("x".parse::<GitMetadataRule>().is_err());
        assert!("=gitCommit".parse::<GitMetadataRule>().is_err());
        assert!("x=commit".parse::<GitMetadataRule>().is_err());
    }
}
