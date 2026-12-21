//! Fast, `.gitignore`-aware discovery of everything we can triplify.

use {
    crate::{
        archive::ArchiveCandidate,
        location::Location,
        partition::DatasetCandidate,
        reader::SqlDialect,
        s3::{S3Store, S3Url},
        source::SourceKind,
    },
    async_fs_io::{BlockingFs, FsError, with_blocking_fs},
    std::{
        path::PathBuf,
        sync::{
            Arc,
            atomic::{AtomicU64, Ordering},
        },
    },
    tokio::sync::mpsc,
    tracing::{debug, error},
};

/// A source worth triplifying.
#[derive(Debug, Clone)]
pub enum Candidate {
    /// One file of a known format.
    File { location: Location, kind: SourceKind },
    /// A directory of part files, captured as one view; see
    /// [`crate::partition`].
    Dataset(DatasetCandidate),
    /// A zip or tar archive, whose supported members are sources; see
    /// [`crate::archive`].
    Archive(ArchiveCandidate),
}

impl std::fmt::Display for Candidate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::File { location, .. } => write!(f, "{location}"),
            Self::Dataset(d) => write!(f, "{}", d.root),
            Self::Archive(a) => write!(f, "{a}"),
        }
    }
}

/// The ignore file of a directory or S3 prefix, in `.gitignore` syntax.
pub const TRIPLIFY_IGNORE: &str = ".triplifyignore";

/// The `.triplifyignore` at the root of an S3 prefix, if any: objects it
/// ignores, matched by their key relative to the prefix, are not sources.
/// Unlike local directories, nested `.triplifyignore` objects in
/// sub-prefixes are not read.
struct TriplifyIgnore(Option<ignore::gitignore::Gitignore>);

impl TriplifyIgnore {
    async fn of_prefix(
        store: &S3Store,
        prefix: &S3Url,
        objects: &[S3Url],
    ) -> anyhow::Result<Self> {
        use anyhow::Context as _;
        let key = format!("{}{TRIPLIFY_IGNORE}", prefix.key());
        let Some(url) = objects.iter().find(|o| o.key() == key) else {
            return Ok(Self(None));
        };
        let meta = store.head(url).await?;
        let bytes = store
            .get(url, &meta, None)
            .await?
            .collect()
            .await?
            .into_bytes();
        let text = std::str::from_utf8(&bytes)
            .with_context(|| format!("{url} is not UTF-8"))?;
        let mut builder = ignore::gitignore::GitignoreBuilder::new("");
        for (n, line) in text.lines().enumerate() {
            builder
                .add_line(None, line)
                .with_context(|| format!("{url}: line {}", n + 1))?;
        }
        Ok(Self(Some(builder.build()?)))
    }

    /// The objects that are not ignored, the ignore file itself excluded.
    fn filter(&self, prefix: &S3Url, objects: Vec<S3Url>) -> Vec<S3Url> {
        let Some(ignore) = &self.0 else {
            return objects
        };
        objects
            .into_iter()
            .filter(|o| {
                let relative =
                    o.key().strip_prefix(prefix.key()).unwrap_or(o.key());
                relative != TRIPLIFY_IGNORE &&
                    !ignore
                        .matched_path_or_any_parents(relative, false)
                        .is_ignore()
            })
            .collect()
    }
}

/// Walks local roots on a blocking thread and lists S3 prefixes, streaming
/// candidates as they are found.
#[derive(Debug, Clone)]
pub struct Walker {
    roots: Vec<PathBuf>,
    s3:    Vec<S3Url>,
}

impl Walker {
    pub fn new(roots: Vec<Location>) -> Self {
        let mut walker = Self { roots: Vec::new(), s3: Vec::new() };
        for root in roots {
            match root {
                Location::Local(p) => walker.roots.push(p),
                Location::S3(u) => walker.s3.push(u),
            }
        }
        walker
    }

    /// Start walking. `failed` counts roots that could not be listed.
    pub fn spawn(
        self,
        capacity: usize,
        store: Arc<S3Store>,
        failed: Arc<AtomicU64>,
    ) -> mpsc::Receiver<Candidate> {
        let (tx, rx) = mpsc::channel(capacity);
        for url in self.s3.clone() {
            let (tx, store, failed) = (
                tx.clone(),
                Arc::clone(&store),
                Arc::clone(&failed),
            );
            tokio::spawn(async move {
                match store.list(&url).await {
                    Ok(objects) => {
                        let objects = match TriplifyIgnore::of_prefix(
                            &store, &url, &objects,
                        )
                        .await
                        {
                            Ok(ignore) => ignore.filter(&url, objects),
                            Err(e) => {
                                error!("{url}: {e:#}");
                                failed.fetch_add(1, Ordering::Relaxed);
                                return;
                            },
                        };
                        let (datasets, objects) =
                            DatasetCandidate::split_s3(&url, objects);
                        let mut candidates = Vec::new();
                        for d in datasets {
                            match d {
                                Ok(d) => candidates.push(Candidate::Dataset(d)),
                                Err(e) => {
                                    error!("{e:#}");
                                    failed.fetch_add(1, Ordering::Relaxed);
                                },
                            }
                        }
                        for object in objects {
                            if let Some(a) = ArchiveCandidate::detect(
                                &Location::S3(object.clone()),
                            ) {
                                candidates.push(Candidate::Archive(a));
                                continue;
                            }
                            let Some(mut kind) =
                                SourceKind::from_name(object.file_name())
                            else {
                                continue;
                            };
                            if kind == SourceKind::Sql {
                                match SqlDialect::of_object(&store, &object)
                                    .await
                                {
                                    Ok(Some(dialect)) => kind = dialect.kind(),
                                    Ok(None) => {
                                        debug!(
                                            "{object}: not a SQL dump, skipped"
                                        );
                                        continue;
                                    },
                                    Err(e) => {
                                        error!("{object}: {e:#}");
                                        failed.fetch_add(1, Ordering::Relaxed);
                                        continue;
                                    },
                                }
                            }
                            let location = Location::S3(object);
                            candidates.push(Candidate::File { location, kind });
                        }
                        for c in candidates {
                            if tx.send(c).await.is_err() {
                                return;
                            }
                        }
                    },
                    Err(e) => {
                        error!("{url}: {e:#}");
                        failed.fetch_add(1, Ordering::Relaxed);
                    },
                }
            });
        }
        if !self.roots.is_empty() {
            tokio::spawn(async move {
                // Keeps the channel open until a failure is counted.
                let open = tx.clone();
                let counter = Arc::clone(&failed);
                let walked = with_blocking_fs(move |fs| {
                    self.walk(fs, &tx, &failed);
                    Ok::<_, FsError>(())
                })
                .await;
                if let Err(e) = walked {
                    error!("cannot list the sources: {e}");
                    counter.fetch_add(1, Ordering::Relaxed);
                }
                drop(open);
            });
        }
        rx
    }

    /// List the local roots. The `ignore` crate lists directories and reads
    /// ignore files itself, on its own threads; they end before this returns,
    /// so the whole walk stays inside one native filesystem job. What this
    /// crate reads while walking goes through `fs`.
    fn walk(
        self,
        fs: &BlockingFs,
        tx: &mpsc::Sender<Candidate>,
        failed: &AtomicU64,
    ) {
        let Some((first, rest)) = self.roots.split_first() else {
            return
        };
        let mut builder = ignore::WalkBuilder::new(first);
        for root in rest {
            builder.add(root);
        }
        builder
            // `.triplifyignore` files, in .gitignore syntax, take precedence
            // over .gitignore: `!pattern` re-includes git-ignored files.
            .add_custom_ignore_filename(TRIPLIFY_IGNORE)
            .hidden(true)
            .git_ignore(true)
            .git_exclude(true)
            .git_global(true)
            .parents(true);
        builder.build_parallel().run(|| {
            let tx = tx.clone();
            Box::new(move |entry| {
                use ignore::WalkState::{Continue, Quit, Skip};
                let entry = match entry {
                    Ok(e) => e,
                    // A path that does not exist or cannot be read: its
                    // data would be missing from the output.
                    Err(e) => {
                        error!("{e}");
                        failed.fetch_add(1, Ordering::Relaxed);
                        return Continue;
                    },
                };
                if entry.file_type().is_some_and(|t| t.is_dir()) {
                    return match DatasetCandidate::detect_local(
                        fs,
                        entry.path(),
                    ) {
                        Ok(None) => Continue,
                        Ok(Some(d)) => {
                            if tx.blocking_send(Candidate::Dataset(d)).is_err()
                            {
                                Quit
                            } else {
                                Skip
                            }
                        },
                        // Neither merged nor captured part by part.
                        Err(e) => {
                            error!("{e:#}");
                            failed.fetch_add(1, Ordering::Relaxed);
                            Skip
                        },
                    };
                }
                if !entry.file_type().is_some_and(|t| t.is_file()) {
                    return Continue;
                }
                let path = entry.into_path();
                // Skip Excel lock files like `~$Book.xlsx`.
                if path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("~$"))
                {
                    return Continue;
                }
                if let Some(a) =
                    ArchiveCandidate::detect(&Location::Local(path.clone()))
                {
                    return if tx.blocking_send(Candidate::Archive(a)).is_err() {
                        Quit
                    } else {
                        Continue
                    };
                }
                let Some(mut kind) = SourceKind::from_path(&path) else {
                    return Continue
                };
                // A `.sql` file is a source only when it is a SQL dump.
                if kind == SourceKind::Sql {
                    let Some(dialect) = SqlDialect::of_file(fs, &path) else {
                        debug!("{}: not a SQL dump, skipped", path.display());
                        return Continue;
                    };
                    kind = dialect.kind();
                }
                if tx
                    .blocking_send(Candidate::File {
                        location: Location::Local(path),
                        kind,
                    })
                    .is_err()
                {
                    Quit
                } else {
                    Continue
                }
            })
        });
    }
}

#[cfg(test)]
mod triplifyignore_tests {
    use super::*;

    fn ignore(lines: &[&str]) -> TriplifyIgnore {
        let mut b = ignore::gitignore::GitignoreBuilder::new("");
        for l in lines {
            b.add_line(None, l).unwrap();
        }
        TriplifyIgnore(Some(b.build().unwrap()))
    }

    #[test]
    fn s3_objects_are_matched_relative_to_the_prefix() {
        let prefix = S3Url::new("b", "dumps/");
        let objects = [
            "dumps/a.csv",
            "dumps/logs/x.csv",
            "dumps/package.json",
            "dumps/.triplifyignore",
            "dumps/keep/package.json",
        ]
        .map(|k| S3Url::new("b", k))
        .to_vec();
        let kept: Vec<String> = ignore(&["/package.json", "logs/"])
            .filter(&prefix, objects)
            .iter()
            .map(|o| o.key().to_owned())
            .collect();
        assert_eq!(kept, ["dumps/a.csv", "dumps/keep/package.json"]);
    }
}
