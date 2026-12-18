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
    std::{
        path::PathBuf,
        sync::{
            Arc,
            atomic::{AtomicU64, Ordering},
        },
    },
    tokio::sync::mpsc,
    tracing::{debug, error, warn},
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
            tokio::task::spawn_blocking(move || self.walk(&tx, &failed));
        }
        rx
    }

    fn walk(self, tx: &mpsc::Sender<Candidate>, failed: &AtomicU64) {
        let Some((first, rest)) = self.roots.split_first() else {
            return
        };
        let mut builder = ignore::WalkBuilder::new(first);
        for root in rest {
            builder.add(root);
        }
        builder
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
                    Err(e) => {
                        warn!("{e}");
                        return Continue;
                    },
                };
                if entry.file_type().is_some_and(|t| t.is_dir()) {
                    return match DatasetCandidate::detect_local(entry.path()) {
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
                    let Some(dialect) = SqlDialect::of_file(&path) else {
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
