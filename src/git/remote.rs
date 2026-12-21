//! The remote a work tree was cloned from, as it may be written to output:
//! without credentials, and told apart from a remote that is a local path.

use {
    gix::{bstr::ByteSlice as _, url::Scheme},
    oxrdf::NamedNode,
    std::fmt,
};

/// A Git remote, without the user name, password or HTTP query of the URL
/// it was configured with (tokens hide in all three).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitRemote {
    /// A remote on another host: what the output may name.
    Network(Box<gix::Url>),
    /// A path on this machine (`/srv/repo.git`, `../repo`, `file://…`) or
    /// a remote helper: as private as a local path.
    Local(Box<gix::Url>),
}

impl GitRemote {
    /// Sanitize a configured remote URL.
    pub fn new(url: &gix::Url) -> Result<Self, String> {
        let network = matches!(
            url.scheme,
            Scheme::Git | Scheme::Ssh | Scheme::Http | Scheme::Https
        ) && url.host().is_some_and(|h| !h.is_empty());
        let path = match url.scheme {
            Scheme::Http | Scheme::Https => {
                url.path_query_fragment().path.to_owned()
            },
            _ => url.path.clone(),
        };
        let clean = gix::Url::from_parts(
            url.scheme.clone(),
            None,
            None,
            url.host().map(str::to_owned),
            url.port,
            path,
            url.serialize_alternative_form,
        )
        .map_err(|e| format!("cannot write the git remote: {e}"))?;
        let clean = Box::new(clean);
        Ok(if network {
            Self::Network(clean)
        } else {
            Self::Local(clean)
        })
    }

    /// Parse and sanitize remote URL text, such as an S3 object states.
    pub fn parse(text: &str) -> Result<Self, String> {
        let url = gix::url::parse(text.as_bytes().as_bstr())
            .map_err(|e| format!("{e}: not a git remote URL"))?;
        Self::new(&url)
    }

    /// Whether the remote is on another host, so that naming it reveals
    /// nothing about this machine.
    pub fn is_network(&self) -> bool { matches!(self, Self::Network(_)) }

    fn url(&self) -> &gix::Url {
        match self {
            Self::Network(url) | Self::Local(url) => url,
        }
    }

    /// The remote as an IRI, when it is one (scp-style `git@host:path` is
    /// not).
    pub fn iri(&self) -> Option<NamedNode> {
        if self.url().serialize_alternative_form {
            return None;
        }
        let text = self.to_string();
        url::Url::parse(&text).ok()?;
        NamedNode::new(text).ok()
    }

    /// A URL that downloads `path` exactly as `commit` holds it, for a
    /// repository on a known forge.
    pub fn download_url(&self, commit: &str, path: &str) -> Option<NamedNode> {
        let Self::Network(url) = self else {
            return None
        };
        let forge = Forge::of(url.host()?)?;
        let repo = url.path.to_str().ok()?.trim_matches('/');
        let repo = repo.strip_suffix(".git").unwrap_or(repo);
        let repo: Vec<&str> = repo.split('/').collect();
        if repo.len() < 2 || repo.iter().any(|s| s.is_empty()) {
            return None;
        }
        forge.raw_url(&repo, commit, path)
    }
}

impl fmt::Display for GitRemote {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.url().to_bstring())
    }
}

/// A hosting service whose URLs for a file at a commit are known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Forge {
    GitHub,
    GitLab,
    Codeberg,
    Bitbucket,
}

impl Forge {
    fn of(host: &str) -> Option<Self> {
        Some(match host {
            "github.com" => Self::GitHub,
            "gitlab.com" => Self::GitLab,
            "codeberg.org" => Self::Codeberg,
            "bitbucket.org" => Self::Bitbucket,
            _ => return None,
        })
    }

    /// `repo` is the repository's path segments: owner and name on most
    /// forges, a group path and name on GitLab.
    fn raw_url(
        self,
        repo: &[&str],
        commit: &str,
        path: &str,
    ) -> Option<NamedNode> {
        let (base, after): (&str, &[&str]) = match self {
            Self::GitHub => ("https://raw.githubusercontent.com/", &[]),
            Self::GitLab => ("https://gitlab.com/", &["-", "raw"]),
            Self::Codeberg => ("https://codeberg.org/", &["raw", "commit"]),
            Self::Bitbucket => ("https://bitbucket.org/", &["raw"]),
        };
        if self != Self::GitLab && repo.len() != 2 {
            return None;
        }
        let mut url = url::Url::parse(base).ok()?;
        url.path_segments_mut()
            .ok()?
            .clear()
            .extend(repo)
            .extend(after)
            .push(commit)
            .extend(path.split('/'));
        NamedNode::new(String::from(url)).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const COMMIT: &str = "7cb0e12ad31958cab0cac1994784b5ccd90c8d8b";

    fn remote(text: &str) -> GitRemote { GitRemote::parse(text).unwrap() }

    #[test]
    fn credentials_and_queries_are_removed() {
        for (given, kept) in [
            (
                "https://user:token@github.com/o/r.git",
                "https://github.com/o/r.git",
            ),
            (
                "https://ghp_abc@github.com/o/r",
                "https://github.com/o/r",
            ),
            (
                "https://example.org/r.git?private_token=x",
                "https://example.org/r.git",
            ),
            (
                "ssh://alice@example.org:2222/r.git",
                "ssh://example.org:2222/r.git",
            ),
            ("git@github.com:o/r.git", "github.com:o/r.git"),
        ] {
            let r = remote(given);
            assert!(r.is_network(), "{given}");
            assert_eq!(r.to_string(), kept);
        }
    }

    #[test]
    fn a_path_is_a_local_remote() {
        for given in ["/srv/r.git", "../r", "./r", "file:///srv/r.git"] {
            assert!(!remote(given).is_network(), "{given}");
        }
    }

    #[test]
    fn known_forges_give_a_pinned_download_url() {
        let url = |r: &str| {
            remote(r)
                .download_url(COMMIT, "data/a b/é.csv")
                .map(|u| u.into_string())
        };
        let file = "data/a%20b/%C3%A9.csv";
        assert_eq!(
            url("git@github.com:o/r.git"),
            Some(format!(
                "https://raw.githubusercontent.com/o/r/{COMMIT}/{file}"
            ))
        );
        assert_eq!(
            url("https://gitlab.com/g/s/r.git"),
            Some(format!(
                "https://gitlab.com/g/s/r/-/raw/{COMMIT}/{file}"
            ))
        );
        assert_eq!(
            url("https://codeberg.org/o/r"),
            Some(format!(
                "https://codeberg.org/o/r/raw/commit/{COMMIT}/{file}"
            ))
        );
        assert_eq!(
            url("https://bitbucket.org/o/r.git"),
            Some(format!(
                "https://bitbucket.org/o/r/raw/{COMMIT}/{file}"
            ))
        );
        assert_eq!(url("https://example.org/o/r.git"), None);
        assert_eq!(url("/srv/github.com/o/r.git"), None);
    }

    #[test]
    fn only_url_remotes_are_iris() {
        assert!(remote("https://github.com/o/r.git").iri().is_some());
        assert!(remote("git@github.com:o/r.git").iri().is_none());
    }
}
