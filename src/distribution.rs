//! `--distribution <PATH>=<IRI>`: the user's own IRI for an input, instead
//! of the one minted from its checksum. The path only finds the input; it is
//! not in the output.

use {
    oxrdf::NamedNode,
    std::{
        fmt,
        path::{Path, PathBuf},
        str::FromStr,
        sync::atomic::{AtomicBool, Ordering},
    },
};

/// An input, as named on the command line, and the IRI that it has.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DistributionName {
    path: PathBuf,
    iri:  NamedNode,
}

impl DistributionName {
    pub fn path(&self) -> &Path { &self.path }

    pub fn iri(&self) -> &NamedNode { &self.iri }
}

impl FromStr for DistributionName {
    type Err = String;

    /// The text is split at the first `=` that an absolute IRI follows, so
    /// a path may contain `=` and the IRI may have a query.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        for (at, _) in text.match_indices('=') {
            let (path, iri) = (&text[..at], &text[at + 1..]);
            if let Ok(iri) = NamedNode::new(iri) {
                if path.is_empty() {
                    return Err(format!("{text:?} names no input before ="));
                }
                return Ok(Self { path: PathBuf::from(path), iri });
            }
        }
        Err(format!(
            "{text:?} must be <PATH>=<IRI>, with an absolute IRI after the ="
        ))
    }
}

impl fmt::Display for DistributionName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}={}", self.path.display(), self.iri.as_str())
    }
}

/// Which of the [`Distributions`] names an input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DistributionIndex(u16);

/// One `--distribution`, with its path resolved to the file it names.
#[derive(Debug)]
struct Named {
    name:     DistributionName,
    resolved: Option<PathBuf>,
    used:     AtomicBool,
}

/// The `--distribution` options of a run.
#[derive(Debug, Default)]
pub struct Distributions {
    // bounded: one per command line option.
    named: Vec<Named>,
}

impl Distributions {
    /// Resolve each path to the file it names. A path that is no file is
    /// kept as text: it can still name an S3 object.
    pub async fn resolve(names: Vec<DistributionName>) -> anyhow::Result<Self> {
        anyhow::ensure!(
            names.len() <= usize::from(u16::MAX),
            "too many --distribution options"
        );
        // bounded: one per command line option.
        let mut named: Vec<Named> = Vec::with_capacity(names.len());
        for name in names {
            let resolved = async_fs_io::canonicalize(&name.path).await.ok();
            if let Some(earlier) = named.iter().find(|n| {
                n.name.path == name.path ||
                    (resolved.is_some() && n.resolved == resolved)
            }) {
                anyhow::bail!(
                    "--distribution is given twice for {} ({} and {})",
                    name.path.display(),
                    earlier.name,
                    name
                );
            }
            named.push(Named { name, resolved, used: AtomicBool::new(false) });
        }
        Ok(Self { named })
    }

    pub fn is_empty(&self) -> bool { self.named.is_empty() }

    /// The option that names the input `display` (its path or URL as
    /// triplify shows it), at `local` if it is a local file: the same text,
    /// or the same file.
    pub async fn find(
        &self,
        display: &str,
        local: Option<&Path>,
    ) -> Option<DistributionIndex> {
        if self.named.is_empty() {
            return None;
        }
        let resolved = match local {
            Some(path) => async_fs_io::canonicalize(path).await.ok(),
            None => None,
        };
        let at = self.named.iter().position(|n| {
            n.name.path.as_os_str() == display ||
                (resolved.is_some() && n.resolved == resolved)
        })?;
        self.named[at].used.store(true, Ordering::Relaxed);
        Some(DistributionIndex(u16::try_from(at).ok()?))
    }

    pub fn iri(&self, index: DistributionIndex) -> &NamedNode {
        self.named[usize::from(index.0)].name.iri()
    }

    /// Fail for an option that named no input that was triplified.
    pub fn ensure_all_used(&self) -> anyhow::Result<()> {
        match self.named.iter().find(|n| !n.used.load(Ordering::Relaxed)) {
            Some(n) => {
                anyhow::bail!(
                    "--distribution {} names no input that was triplified; \
                     give the path of a file among the inputs",
                    n.name
                )
            },
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_iri_starts_after_the_first_equals_sign_that_an_iri_follows() {
        let name: DistributionName =
            "a=b.csv=https://x.example/d?v=1".parse().unwrap();
        assert_eq!(name.path(), Path::new("a=b.csv"));
        assert_eq!(name.iri().as_str(), "https://x.example/d?v=1");
        assert!("data.csv".parse::<DistributionName>().is_err());
        assert!("data.csv=not an iri".parse::<DistributionName>().is_err());
        assert!("data.csv=relative/iri".parse::<DistributionName>().is_err());
        assert!("=https://x.example/".parse::<DistributionName>().is_err());
    }

    #[tokio::test]
    async fn a_path_names_its_file_once() {
        let names = vec![
            "Cargo.toml=https://x.example/a".parse().unwrap(),
            "./Cargo.toml=https://x.example/b".parse().unwrap(),
        ];
        assert!(Distributions::resolve(names).await.is_err());
        let names = vec!["./Cargo.toml=https://x.example/a".parse().unwrap()];
        let d = Distributions::resolve(names).await.unwrap();
        assert!(d.ensure_all_used().is_err());
        let at = d.find("Cargo.toml", Some(Path::new("Cargo.toml"))).await;
        assert_eq!(d.iri(at.unwrap()).as_str(), "https://x.example/a");
        assert!(d.ensure_all_used().is_ok());
    }
}
