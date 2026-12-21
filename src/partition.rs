//! Partitioned datasets: a directory of part files captured as one view.
//!
//! A directory is a partitioned dataset when everything tabular below it is
//! laid out the way Spark and Hive write tables, and nothing else is:
//!
//! - files directly in the directory are named `part-*`;
//! - subdirectories are Hive partitions named `key=value`, nested to any depth,
//!   and the files inside them may have any name;
//! - every part is Parquet, or every part is CSV, or every part is TSV;
//! - names starting with `_` or `.` (`_SUCCESS`, `_temporary/`, `.part-0.crc`)
//!   are writer bookkeeping and are ignored, as are files triplify cannot read
//!   at all (no tabular extension).
//!
//! Any other tabular file or directory below it means the directory is not
//! a dataset, and its files are captured one by one as before. A dataset
//! with parts of different formats, or with Hive partition keys that differ
//! between parts, is an error: its parts are never merged or captured
//! individually.
//!
//! Parts are ordered by their path relative to the dataset root, which
//! fixes row numbering.

use {
    crate::{
        emit::{GraphEmitter, Node},
        iri::{
            ContentDigest,
            FileIris as _,
            PartNumber,
            PartitionLevel,
            SourceIris,
        },
        location::Location,
        path_record::{LocalPath, PathPolicy},
        s3::{S3Store, S3Url},
        source::{Source, SourceKind},
        vocab::{dcterms, prov, raw, rdf},
    },
    anyhow::{Context as _, bail, ensure},
    async_fs_io::{BlockingFs, DirectoryEntryKind},
    futures::{StreamExt as _, TryStreamExt as _},
    oxrdf::{Literal, NamedNode},
    sha2::{Digest as _, Sha256},
    std::{collections::BTreeSet, fmt, path::Path, sync::Arc},
};

/// How many parts of one dataset are fingerprinted at once.
const OPEN_CONCURRENCY: usize = 8;

/// The path of a part relative to its dataset root, `/`-separated.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PartPath(String);

impl PartPath {
    fn new(segments: &[&str]) -> Self { Self(segments.join("/")) }

    pub fn as_str(&self) -> &str { &self.0 }
}

impl fmt::Display for PartPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The text before the first `=` of a Hive partition directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartitionKey(String);

impl PartitionKey {
    pub fn as_str(&self) -> &str { &self.0 }
}

/// The text after the first `=` of a Hive partition directory, verbatim
/// (still escaped as the writer escaped it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartitionValue(String);

impl PartitionValue {
    pub fn as_str(&self) -> &str { &self.0 }
}

/// One `key=value` directory on a part's path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HivePartition {
    level: PartitionLevel,
    key:   PartitionKey,
    value: PartitionValue,
}

impl HivePartition {
    /// Parse a directory name; `None` unless it is `key=value` with a
    /// non-empty key.
    fn parse(level: PartitionLevel, segment: &str) -> Option<Self> {
        let (key, value) = segment.split_once('=')?;
        (!key.is_empty()).then(|| {
            Self {
                level,
                key: PartitionKey(key.to_owned()),
                value: PartitionValue(value.to_owned()),
            }
        })
    }

    pub fn level(&self) -> PartitionLevel { self.level }

    pub fn key(&self) -> &PartitionKey { &self.key }

    pub fn value(&self) -> &PartitionValue { &self.value }
}

/// What one directory below a candidate dataset root means for detection.
#[derive(Debug)]
enum DirEntry {
    /// A Hive partition: descend.
    Partition,
    /// Writer bookkeeping (`_temporary`): skipped with its content.
    Ignored,
    /// Anything else: the directory is not a dataset.
    Foreign,
}

impl DirEntry {
    fn classify(name: &str) -> Self {
        if Entry::is_bookkeeping(name) {
            Self::Ignored
        } else if HivePartition::parse(PartitionLevel(1), name).is_some() {
            Self::Partition
        } else {
            Self::Foreign
        }
    }
}

/// What one file below a candidate dataset root means for detection.
#[derive(Debug)]
enum Entry {
    /// A part file of the given format.
    Part(SourceKind),
    /// Writer bookkeeping or a file triplify cannot read: not data.
    Ignored,
    /// Anything else: the directory is not a dataset.
    Foreign,
}

impl Entry {
    /// Whether a name is writer bookkeeping (`_SUCCESS`, `.part-0.crc`).
    fn is_bookkeeping(name: &str) -> bool {
        name.starts_with('_') || name.starts_with('.')
    }

    /// Classify a file `name` at `depth` partition directories below the
    /// root.
    fn file(depth: usize, name: &str) -> Self {
        if Self::is_bookkeeping(name) {
            return Self::Ignored;
        }
        match SourceKind::from_name(name) {
            None => Self::Ignored,
            Some(kind) if !kind.is_partitionable() => Self::Foreign,
            Some(_) if depth == 0 && !name.starts_with("part-") => {
                Self::Foreign
            },
            Some(kind) => Self::Part(kind),
        }
    }
}

/// One part file found by detection.
#[derive(Debug, Clone)]
pub struct PartCandidate {
    pub location:   Location,
    pub path:       PartPath,
    pub partitions: Vec<HivePartition>,
}

impl PartCandidate {
    fn new(location: Location, segments: &[&str]) -> Self {
        let (_, dirs) = segments.split_last().expect("a file name");
        let partitions = dirs
            .iter()
            .zip(1..)
            .map(|(d, l)| {
                HivePartition::parse(PartitionLevel(l), d)
                    .expect("partition directories were checked")
            })
            .collect();
        Self {
            location,
            path: PartPath::new(segments),
            partitions,
        }
    }

    fn keys(&self) -> Vec<&str> {
        self.partitions.iter().map(|p| p.key.as_str()).collect()
    }
}

/// A detected partitioned dataset: its root and its parts in path order.
#[derive(Debug, Clone)]
pub struct DatasetCandidate {
    pub root:  Location,
    pub kind:  SourceKind,
    pub parts: Vec<PartCandidate>,
}

impl DatasetCandidate {
    /// Validate and order the parts found below `root`. `None` without
    /// parts; an error for parts of mixed formats or partition keys.
    fn from_parts(
        root: Location,
        mut parts: Vec<(SourceKind, PartCandidate)>,
    ) -> anyhow::Result<Option<Self>> {
        parts.sort_by(|a, b| a.1.path.cmp(&b.1.path));
        let Some((kind, first)) = parts.first() else {
            return Ok(None)
        };
        let (kind, keys) = (*kind, first.keys());
        for (k, part) in &parts {
            ensure!(
                *k == kind,
                "{root}: partitioned dataset mixes {kind:?} and {k:?} parts \
                 ({})",
                part.path
            );
            ensure!(
                part.keys() == keys,
                "{root}: part {} has partition keys {:?}, but {} has {keys:?}",
                part.path,
                part.keys(),
                first.path
            );
        }
        let parts = parts.into_iter().map(|(_, p)| p).collect();
        Ok(Some(Self { root, kind, parts }))
    }

    /// Whether the local directory `dir` is a partitioned dataset. Reads
    /// only as far as needed to rule it out.
    pub fn detect_local(
        fs: &BlockingFs,
        dir: &Path,
    ) -> anyhow::Result<Option<Self>> {
        let mut parts = Vec::new();
        if !Self::scan_local(fs, dir, &mut Vec::new(), &mut parts)? {
            return Ok(None);
        }
        Self::from_parts(Location::Local(dir.to_owned()), parts)
    }

    /// Collect the parts below `dir` (at `segments` below the root); false
    /// as soon as anything foreign turns up.
    fn scan_local(
        fs: &BlockingFs,
        dir: &Path,
        segments: &mut Vec<String>,
        parts: &mut Vec<(SourceKind, PartCandidate)>,
    ) -> anyhow::Result<bool> {
        // An unreadable directory is not a dataset; the walker reports it.
        let Ok(entries) = fs.read_dir(dir) else {
            return Ok(false)
        };
        for entry in entries {
            let entry = entry
                .with_context(|| format!("cannot list {}", dir.display()))?;
            let Some(name) = entry.name().to_str().map(str::to_owned) else {
                return Ok(false);
            };
            if entry.kind() == DirectoryEntryKind::Directory {
                match DirEntry::classify(&name) {
                    DirEntry::Ignored => continue,
                    DirEntry::Foreign => return Ok(false),
                    DirEntry::Partition => {
                        segments.push(name);
                        let found = Self::scan_local(
                            fs,
                            entry.path(),
                            segments,
                            parts,
                        )?;
                        segments.pop();
                        if !found {
                            return Ok(false);
                        }
                    },
                }
            } else if entry.kind() == DirectoryEntryKind::File {
                match Entry::file(segments.len(), &name) {
                    Entry::Ignored => {},
                    Entry::Foreign => return Ok(false),
                    Entry::Part(kind) => {
                        let mut path: Vec<&str> =
                            segments.iter().map(String::as_str).collect();
                        path.push(&name);
                        let location = Location::Local(entry.path().to_owned());
                        parts.push((kind, PartCandidate::new(location, &path)));
                    },
                }
            }
        }
        Ok(true)
    }

    /// Split the objects listed under `prefix` into partitioned datasets
    /// (outermost first) and the remaining single objects. Datasets that
    /// fail validation are returned as errors and claim their objects.
    pub fn split_s3(
        prefix: &S3Url,
        mut objects: Vec<S3Url>,
    ) -> (Vec<anyhow::Result<Self>>, Vec<S3Url>) {
        if !prefix.is_prefix() {
            return (Vec::new(), objects);
        }
        // Sorted, the objects below any prefix are one contiguous run.
        objects.sort_by(|a, b| a.key().cmp(b.key()));
        let base = prefix.key();
        // Every directory (as a key prefix ending in `/`) below the listed
        // prefix, the prefix itself included, outermost first.
        let mut dirs = BTreeSet::new();
        for o in &objects {
            let Some(rel) = o.key().strip_prefix(base) else {
                continue
            };
            let mut end = 0;
            dirs.insert(String::new());
            while let Some(i) = rel[end..].find('/') {
                end += i + 1;
                dirs.insert(rel[..end].to_owned());
            }
        }
        let mut dirs: Vec<String> = dirs.into_iter().collect();
        dirs.sort_by_key(|d| (d.matches('/').count(), d.clone()));
        let mut claimed: Vec<String> = Vec::new();
        let mut datasets = Vec::new();
        for dir in dirs {
            if claimed.iter().any(|c| dir.starts_with(c.as_str())) {
                continue;
            }
            let root = S3Url::new(prefix.bucket(), format!("{base}{dir}"));
            match Self::detect_s3(&root, &objects) {
                Ok(None) => {},
                Ok(Some(d)) => {
                    claimed.push(dir);
                    datasets.push(Ok(d));
                },
                Err(e) => {
                    claimed.push(dir);
                    datasets.push(Err(e));
                },
            }
        }
        let rest = objects
            .into_iter()
            .filter(|o| {
                let rel = o.key().strip_prefix(base).unwrap_or(o.key());
                !claimed
                    .iter()
                    .any(|c| rel.starts_with(c.as_str()) && rel.len() > c.len())
            })
            .collect();
        (datasets, rest)
    }

    /// Whether the objects below `root` (a prefix) form a dataset;
    /// `objects` are sorted by key.
    fn detect_s3(
        root: &S3Url,
        objects: &[S3Url],
    ) -> anyhow::Result<Option<Self>> {
        let mut parts = Vec::new();
        let start = objects.partition_point(|o| o.key() < root.key());
        for o in &objects[start..] {
            let Some(rel) = o.key().strip_prefix(root.key()) else {
                break
            };
            let segments: Vec<&str> = rel.split('/').collect();
            let Some((name, dirs)) = segments.split_last() else {
                continue
            };
            let mut ignored = false;
            for d in dirs {
                match DirEntry::classify(d) {
                    DirEntry::Ignored => ignored = true,
                    DirEntry::Foreign => return Ok(None),
                    DirEntry::Partition => {},
                }
            }
            if ignored {
                continue;
            }
            match Entry::file(dirs.len(), name) {
                Entry::Ignored => {},
                Entry::Foreign => return Ok(None),
                Entry::Part(kind) => {
                    let location = Location::S3(o.clone());
                    parts.push((kind, PartCandidate::new(location, &segments)));
                },
            }
        }
        Self::from_parts(Location::S3(root.clone()), parts)
    }

    /// The dataset's identity: SHA-256 over every part's path and content
    /// digest, in part order. Parts are named by path, so moving content
    /// between parts changes the dataset.
    pub fn digest<'a>(
        parts: impl IntoIterator<Item = (&'a PartPath, ContentDigest)>,
    ) -> ContentDigest {
        let mut h = Sha256::new();
        h.update(b"triplify partitioned dataset\n");
        for (path, digest) in parts {
            h.update(path.as_str().as_bytes());
            h.update(b"\0");
            h.update(digest.hex().as_bytes());
            h.update(b"\n");
        }
        ContentDigest::new(h.finalize().into())
    }

    /// The parts with their numbers. Fails if a number would not fit (more
    /// than `u32::MAX`).
    pub fn into_numbered(
        self,
    ) -> anyhow::Result<impl Iterator<Item = (PartNumber, PartCandidate)>> {
        let Ok(_) = u32::try_from(self.parts.len()) else {
            bail!("{}: too many parts", self.root)
        };
        Ok(self
            .parts
            .into_iter()
            .zip(1..)
            .map(|(p, n)| (PartNumber(n), p)))
    }
}

/// One fingerprinted part file of a partitioned dataset.
#[derive(Debug, Clone)]
pub struct Part {
    number:     PartNumber,
    path:       PartPath,
    partitions: Vec<HivePartition>,
    source:     Source,
}

impl Part {
    pub fn number(&self) -> PartNumber { self.number }

    pub fn source(&self) -> &Source { &self.source }

    /// The part's own file description, its position and its partitions.
    fn describe(
        &self,
        dataset: &Node,
        iris: &SourceIris,
        paths: &PathPolicy,
        out: &mut GraphEmitter,
    ) {
        let iris = iris.part(self.number);
        self.source.describe(&iris, paths, out);
        let part: Node = Arc::new(iris.file());
        out.quad(dataset.clone(), raw::HAS_PART, &part);
        out.quad(
            part.clone(),
            raw::PART_NUMBER,
            Literal::from(i64::from(self.number.0)),
        );
        out.quad(
            part.clone(),
            raw::PART_PATH,
            Literal::new_simple_literal(self.path.as_str()),
        );
        for p in &self.partitions {
            let node: Node = Arc::new(iris.partition(p.level()));
            out.quad(part.clone(), raw::HIVE_PARTITION, &node);
            out.quad(node.clone(), rdf::TYPE, raw::HIVE_PARTITION_CLASS);
            out.quad(
                node.clone(),
                raw::PARTITION_KEY,
                Literal::new_simple_literal(p.key().as_str()),
            );
            out.quad(
                node,
                raw::PARTITION_VALUE,
                Literal::new_simple_literal(p.value().as_str()),
            );
        }
    }
}

/// A partitioned dataset whose parts are fingerprinted, ready to be read.
#[derive(Debug, Clone)]
pub struct PartitionedDataset {
    root:   Location,
    kind:   SourceKind,
    parts:  Vec<Part>,
    digest: ContentDigest,
}

impl PartitionedDataset {
    /// Fingerprint every part (a few at a time, keeping part order).
    pub async fn open(
        candidate: DatasetCandidate,
        store: &S3Store,
    ) -> anyhow::Result<Self> {
        let (root, kind) = (candidate.root.clone(), candidate.kind);
        let parts: Vec<Part> =
            futures::stream::iter(candidate.into_numbered()?)
                .map(|(number, p)| {
                    async move {
                        let source = Source::open(p.location, kind, store)
                            .await
                            .with_context(|| format!("part {}", p.path))?;
                        anyhow::Ok(Part {
                            number,
                            path: p.path,
                            partitions: p.partitions,
                            source,
                        })
                    }
                })
                .buffered(OPEN_CONCURRENCY)
                .try_collect()
                .await?;
        let digest = DatasetCandidate::digest(
            parts.iter().map(|p| (&p.path, p.source.digest())),
        );
        let root = match root {
            Location::Local(dir) => {
                Location::Local(
                    async_fs_io::canonicalize(&dir).await.with_context(
                        || format!("cannot resolve {}", dir.display()),
                    )?,
                )
            },
            s3 @ Location::S3(_) => s3,
        };
        Ok(Self { root, kind, parts, digest })
    }

    pub fn kind(&self) -> SourceKind { self.kind }

    pub fn parts(&self) -> &[Part] { &self.parts }

    pub fn digest(&self) -> ContentDigest { self.digest }

    /// For logs.
    pub fn display(&self) -> String { self.root.to_string() }

    /// The root directory's name (an S3 prefix's last segment).
    fn name(&self) -> Option<&str> {
        let name = match &self.root {
            Location::Local(dir) => dir.file_name()?.to_str()?,
            Location::S3(url) => {
                url.key().trim_end_matches('/').rsplit('/').next()?
            },
        };
        (!name.is_empty()).then_some(name)
    }

    /// The dataset as a `raw:PartitionedDataset` and each part as a file
    /// of its own.
    pub fn describe(
        &self,
        iris: &SourceIris,
        paths: &PathPolicy,
        out: &mut GraphEmitter,
    ) {
        let s: Node = Arc::new(iris.source());
        for class in [raw::PARTITIONED_DATASET, raw::SOURCE, prov::ENTITY] {
            out.quad(s.clone(), rdf::TYPE, class);
        }
        match &self.root {
            Location::Local(dir) => {
                if let Some(dir) = LocalPath::absolute(dir.clone()) {
                    paths.describe_directory(&s, &dir, out);
                }
            },
            Location::S3(url) => {
                if let Ok(iri) = NamedNode::new(url.iri()) {
                    out.quad(s.clone(), prov::AT_LOCATION, iri);
                }
            },
        }
        if let Some(name) = self.name() {
            out.quad(
                s.clone(),
                dcterms::TITLE,
                Literal::new_simple_literal(name),
            );
        }
        for part in &self.parts {
            part.describe(&s, iris, paths, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn touch(path: &Path) {
        async_fs_io::ensure_dir(path.parent().unwrap())
            .await
            .unwrap();
        async_fs_io::write_bytes(path, b"x").await.unwrap();
    }

    async fn detect(dir: &Path) -> anyhow::Result<Option<DatasetCandidate>> {
        let dir = dir.to_owned();
        async_fs_io::with_blocking_fs(move |fs| {
            DatasetCandidate::detect_local(fs, &dir)
        })
        .await
    }

    fn paths(d: &DatasetCandidate) -> Vec<&str> {
        d.parts.iter().map(|p| p.path.as_str()).collect()
    }

    #[tokio::test]
    async fn spark_directory_is_a_dataset_without_bookkeeping() {
        let t = tempfile::tempdir().unwrap();
        for f in [
            "part-00001.csv",
            "part-00000.csv",
            "_SUCCESS",
            ".part-00000.csv.crc",
            "_temporary/0/part-00002.csv",
        ] {
            touch(&t.path().join(f)).await;
        }
        let d = detect(t.path()).await.unwrap().unwrap();
        assert_eq!(d.kind, SourceKind::Csv);
        assert_eq!(paths(&d), ["part-00000.csv", "part-00001.csv"]);
    }

    #[tokio::test]
    async fn hive_directories_are_partitions() {
        let t = tempfile::tempdir().unwrap();
        for f in [
            "year=2026/month=12/a.parquet",
            "year=2025/month=1/b.parquet",
        ] {
            touch(&t.path().join(f)).await;
        }
        let d = detect(t.path()).await.unwrap().unwrap();
        assert_eq!(paths(&d), [
            "year=2025/month=1/b.parquet",
            "year=2026/month=12/a.parquet"
        ]);
        let p = &d.parts[1].partitions;
        assert_eq!(p[0].key().as_str(), "year");
        assert_eq!(p[1].value().as_str(), "12");
        assert_eq!(p[1].level(), PartitionLevel(2));
    }

    #[tokio::test]
    async fn unrelated_files_are_not_merged() {
        for extra in ["notes.csv", "other/x.csv", "book.xlsx"] {
            let t = tempfile::tempdir().unwrap();
            touch(&t.path().join("part-0.csv")).await;
            touch(&t.path().join(extra)).await;
            assert!(
                detect(t.path()).await.unwrap().is_none(),
                "{extra}"
            );
        }
        let t = tempfile::tempdir().unwrap();
        touch(&t.path().join("data.csv")).await;
        assert!(detect(t.path()).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn non_tabular_files_do_not_matter() {
        let t = tempfile::tempdir().unwrap();
        touch(&t.path().join("part-0.parquet")).await;
        touch(&t.path().join("README.md")).await;
        assert!(detect(t.path()).await.unwrap().is_some());
    }

    #[tokio::test]
    async fn mixed_formats_and_keys_fail() {
        let t = tempfile::tempdir().unwrap();
        touch(&t.path().join("part-0.parquet")).await;
        touch(&t.path().join("part-1.csv")).await;
        let e = detect(t.path()).await.unwrap_err();
        assert!(e.to_string().contains("mixes"), "{e}");
        let t = tempfile::tempdir().unwrap();
        touch(&t.path().join("year=1/a.csv")).await;
        touch(&t.path().join("month=1/a.csv")).await;
        let e = detect(t.path()).await.unwrap_err();
        assert!(e.to_string().contains("partition keys"), "{e}");
    }

    #[test]
    fn s3_prefix_splits_datasets_from_single_objects() {
        let prefix: S3Url = "s3://bucket/lake/".parse().unwrap();
        let keys = [
            "lake/single.csv",
            "lake/sales/_SUCCESS",
            "lake/sales/part-1.parquet",
            "lake/sales/part-0.parquet",
            "lake/events/day=1/x.csv",
            "lake/events/day=2/x.csv",
            "lake/misc/part-0.csv",
            "lake/misc/readme.csv",
            "lake/bad/part-0.csv",
            "lake/bad/part-1.tsv",
        ];
        let objects = keys.iter().map(|k| S3Url::new("bucket", *k)).collect();
        let (datasets, rest) = DatasetCandidate::split_s3(&prefix, objects);
        let mut roots: Vec<String> = Vec::new();
        let mut errors = 0;
        for d in datasets {
            match d {
                Ok(d) => {
                    roots.push(format!("{} {}", d.root, d.parts.len()));
                },
                Err(_) => errors += 1,
            }
        }
        roots.sort();
        assert_eq!(roots, [
            "s3://bucket/lake/events/ 2",
            "s3://bucket/lake/sales/ 2"
        ]);
        assert_eq!(errors, 1);
        let rest: Vec<&str> = rest.iter().map(S3Url::key).collect();
        assert_eq!(rest, [
            "lake/misc/part-0.csv",
            "lake/misc/readme.csv",
            "lake/single.csv"
        ]);
    }

    #[test]
    fn digest_depends_on_paths_and_content() {
        let a = PartPath::new(&["part-0.csv"]);
        let b = PartPath::new(&["part-1.csv"]);
        let x = ContentDigest::new([1; 32]);
        let y = ContentDigest::new([2; 32]);
        let d = DatasetCandidate::digest([(&a, x), (&b, y)]);
        assert_eq!(d, DatasetCandidate::digest([(&a, x), (&b, y)]));
        assert_ne!(d, DatasetCandidate::digest([(&a, y), (&b, x)]));
        assert_ne!(d, DatasetCandidate::digest([(&a, x)]));
    }
}
