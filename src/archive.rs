//! Zip and tar archives whose members are sources.
//!
//! An archive is fingerprinted as stored, then every member of a supported
//! format is extracted to a run-scoped temporary directory and captured
//! like a local file. A member is described by its path in the archive and
//! is `dcterms:isPartOf` the archive, never by its temporary path.

use {
    crate::{
        emit::{GraphEmitter, Node},
        iri::{ArchiveIris, ContentDigest, FileIris as _},
        location::Location,
        path_record::{LocalPath, PathPolicy},
        reader::SqlDialect,
        s3::{S3ObjectMeta, S3Store, S3Url},
        scratch::{Scratch, ScratchDir},
        source::{Fingerprint, Source, SourceKind, describe_s3},
        vocab::{dcat, dcterms, prov, raw, rdf, spdx, xsd},
    },
    anyhow::{Context as _, ensure},
    async_fs_io::{AsyncFile, BlockingFile, BlockingFs, with_blocking_fs},
    oxrdf::{Literal, NamedNode},
    std::{
        fmt,
        io::{BufReader, Read, Write as _},
        path::{Path, PathBuf},
        sync::Arc,
    },
    tokio_util::sync::CancellationToken,
    tracing::debug,
};

const MEDIA_TYPES: &str = "https://www.iana.org/assignments/media-types/";

/// The archive formats whose members triplify captures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveFormat {
    Zip,
    Tar,
    /// A gzip-compressed tar (`.tar.gz`, `.tgz`).
    TarGz,
}

impl ArchiveFormat {
    /// Detect the format from a file or object name, ignoring case.
    pub fn from_name(name: &str) -> Option<Self> {
        let name = name.to_ascii_lowercase();
        if name.ends_with(".zip") {
            Some(Self::Zip)
        } else if name.ends_with(".tar") {
            Some(Self::Tar)
        } else if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
            Some(Self::TarGz)
        } else {
            None
        }
    }

    /// The `dcat:packageFormat` media type.
    pub fn package_format(self) -> &'static str {
        match self {
            Self::Zip => "application/zip",
            Self::Tar | Self::TarGz => "application/x-tar",
        }
    }

    /// The `dcat:compressFormat` media type, when the package is compressed
    /// as a whole.
    pub fn compress_format(self) -> Option<&'static str> {
        match self {
            Self::Zip | Self::Tar => None,
            Self::TarGz => Some("application/gzip"),
        }
    }
}

/// The extraction of one archive's wanted members into the directory `into`,
/// fingerprinting each as it is written. One native job: the archive
/// libraries only read synchronously.
struct Extraction<'a> {
    fs:   &'a BlockingFs,
    into: &'a Path,
    /// Cancelled when nobody waits for the members any more.
    stop: &'a CancellationToken,
}

impl Extraction<'_> {
    fn run(
        &self,
        format: ArchiveFormat,
        archive: &Path,
    ) -> anyhow::Result<Vec<Extracted>> {
        let file = self
            .fs
            .open(archive)
            .with_context(|| format!("cannot open {}", archive.display()))?;
        let file = BufReader::new(file);
        match format {
            ArchiveFormat::Zip => self.zip(file),
            ArchiveFormat::Tar => self.tar(file),
            ArchiveFormat::TarGz => {
                self.tar(flate2::read::MultiGzDecoder::new(file))
            },
        }
    }

    fn zip(
        &self,
        file: BufReader<BlockingFile>,
    ) -> anyhow::Result<Vec<Extracted>> {
        let mut zip =
            zip::ZipArchive::new(file).context("not a readable zip archive")?;
        let mut out = Vec::new();
        for index in 0..zip.len() {
            let entry = zip
                .by_index_raw(index)
                .with_context(|| format!("cannot read zip entry {index}"))?;
            if entry.is_dir() {
                continue;
            }
            let name = entry.name().with_context(|| {
                format!("zip entry {index} has no readable name")
            })?;
            let path = MemberPath::new(&name)?;
            if !path.is_wanted() {
                debug!("{path}: not a supported member, skipped");
                continue;
            }
            ensure!(
                !entry.encrypted(),
                "{path}: encrypted members are not supported"
            );
            drop(entry);
            let mut entry = zip
                .by_index(index)
                .with_context(|| format!("{path}: cannot read member"))?;
            let size = entry.size();
            out.extend(self.member(path, size, &mut entry, index)?);
        }
        Ok(out)
    }

    fn tar(&self, input: impl Read) -> anyhow::Result<Vec<Extracted>> {
        let mut tar = tar::Archive::new(input);
        let mut out = Vec::new();
        let entries = tar.entries().context("not a readable tar archive")?;
        for (index, entry) in entries.enumerate() {
            let mut entry = entry.context("corrupt tar archive")?;
            if !entry.header().entry_type().is_file() {
                continue;
            }
            let name =
                entry.path().context("tar entry has no readable path")?;
            let name = name
                .to_str()
                .with_context(|| {
                    format!("{}: not a UTF-8 path", name.display())
                })?
                .to_owned();
            let path = MemberPath::new(&name)?;
            if !path.is_wanted() {
                debug!("{path}: not a supported member, skipped");
                continue;
            }
            let size = entry.size();
            out.extend(self.member(path, size, &mut entry, index)?);
        }
        Ok(out)
    }

    /// Write the member to `<into>/<index>/<file name>`, keeping the file
    /// name so readers see the member's extension. A `.sql` member is a
    /// source only when it is a SQL dump; none when it is not.
    fn member(
        &self,
        path: MemberPath,
        size: u64,
        input: &mut impl Read,
        index: usize,
    ) -> anyhow::Result<Option<Extracted>> {
        let Some(mut kind) = path.kind() else {
            anyhow::bail!("{path}: not a supported format")
        };
        let dir = self.into.join(index.to_string());
        self.fs.create_dir(&dir)?;
        let file = dir.join(path.file_name());
        let mut out = std::io::BufWriter::new(self.fs.create_new(&file)?);
        let mut fingerprint = Fingerprint::new(size);
        let mut buf = vec![0u8; 256 * 1024];
        let mut written = 0u64;
        loop {
            ensure!(
                !self.stop.is_cancelled(),
                "{path}: extraction stopped"
            );
            let n = input
                .read(&mut buf)
                .with_context(|| format!("{path}: cannot read member"))?;
            if n == 0 {
                break;
            }
            fingerprint.observe(&buf[..n]);
            out.write_all(&buf[..n])?;
            written += n as u64;
        }
        out.flush()?;
        ensure!(
            written == size,
            "{path}: {written} bytes read, but the archive declares {size}"
        );
        if kind == SourceKind::Sql {
            let Some(dialect) = SqlDialect::of_file(self.fs, &file) else {
                debug!("{path}: not a SQL dump, skipped");
                return Ok(None);
            };
            kind = dialect.kind();
        }
        let (digest, git_blob) = fingerprint.finish();
        Ok(Some(Extracted {
            path,
            kind,
            file,
            size,
            digest,
            git_blob,
        }))
    }
}

/// A member's path inside its archive: relative, without `.` or empty
/// segments, and never escaping the archive with `..`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberPath(String);

impl MemberPath {
    /// Validate an entry name as stored in the archive. Backslashes count
    /// as separators, since Windows tools write them.
    pub fn new(name: &str) -> anyhow::Result<Self> {
        let unsafe_path = || anyhow::anyhow!("{name}: unsafe member path");
        if name.starts_with('/') ||
            name.starts_with('\\') ||
            name.contains('\0')
        {
            return Err(unsafe_path());
        }
        let mut segments = Vec::new();
        for segment in name.split(['/', '\\']) {
            match segment {
                "" | "." => {},
                ".." => return Err(unsafe_path()),
                s if segments.is_empty() && s.ends_with(':') => {
                    return Err(unsafe_path());
                },
                s => segments.push(s),
            }
        }
        anyhow::ensure!(!segments.is_empty(), "{name}: empty member path");
        Ok(Self(segments.join("/")))
    }

    pub fn as_str(&self) -> &str { &self.0 }

    /// The last segment.
    pub fn file_name(&self) -> &str {
        self.0.rsplit('/').next().unwrap_or(&self.0)
    }

    /// The format the member's name says it is.
    pub fn kind(&self) -> Option<SourceKind> {
        SourceKind::from_name(self.file_name())
    }

    /// Whether the member is a source: a supported format, and not macOS
    /// resource fork metadata (`__MACOSX/`, `._name`) or an Excel lock file
    /// (`~$name`).
    pub fn is_wanted(&self) -> bool {
        let name = self.file_name();
        !self.0.split('/').any(|s| s == "__MACOSX") &&
            !name.starts_with("~$") &&
            !name.starts_with("._") &&
            self.kind().is_some()
    }
}

impl fmt::Display for MemberPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// One member written to disk, with its fingerprint.
struct Extracted {
    path:     MemberPath,
    kind:     SourceKind,
    file:     PathBuf,
    size:     u64,
    digest:   ContentDigest,
    git_blob: String,
}

/// A zip or tar archive found by the walker, not yet opened.
#[derive(Debug, Clone)]
pub struct ArchiveCandidate {
    location: Location,
    format:   ArchiveFormat,
}

impl ArchiveCandidate {
    /// The archive at `location`, when its name is that of an archive.
    pub fn detect(location: &Location) -> Option<Self> {
        let format = ArchiveFormat::from_name(&location.file_name()?)?;
        Some(Self { location: location.clone(), format })
    }

    pub fn format(&self) -> ArchiveFormat { self.format }

    /// Fingerprint the archive and extract its source members into a new
    /// directory under `scratch`. Any corrupt entry, unsafe path or
    /// encrypted member fails the whole archive.
    pub(crate) async fn open(
        self,
        store: &S3Store,
        scratch: &Scratch,
    ) -> anyhow::Result<Vec<Source>> {
        let label = self.to_string();
        self.open_inner(store, scratch).await.with_context(|| label)
    }

    async fn open_inner(
        self,
        store: &S3Store,
        scratch: &Scratch,
    ) -> anyhow::Result<Vec<Source>> {
        let dir = Arc::new(
            scratch
                .directory()
                .await
                .context("cannot create a temporary directory")?,
        );
        let (file, archive) = match self.location {
            Location::Local(path) => {
                let path =
                    async_fs_io::canonicalize(&path).await.with_context(
                        || format!("cannot resolve {}", path.display()),
                    )?;
                let size = async_fs_io::metadata(&path).await?.len();
                let input = AsyncFile::open(&path).await?;
                let (digest, _) = Fingerprint::new(size).read(input).await?;
                let archive = ArchiveRef {
                    iris: ArchiveIris::new(digest),
                    format: self.format,
                    location: ArchiveLocation::Local(path.clone()),
                    size,
                    digest,
                };
                (path, archive)
            },
            Location::S3(url) => {
                let file = dir.path().join("archive");
                let (meta, digest) = download(store, &url, &file).await?;
                let archive = ArchiveRef {
                    iris: ArchiveIris::new(digest),
                    format: self.format,
                    size: meta.size,
                    location: ArchiveLocation::S3 { url, meta: Box::new(meta) },
                    digest,
                };
                (file, archive)
            },
        };
        let archive = Arc::new(archive);
        let into = dir.path().join("members");
        async_fs_io::create_dir(&into).await?;
        let format = self.format;
        let stop = CancellationToken::new();
        // Giving up on this future stops the extraction as well.
        let _stop_on_drop = stop.clone().drop_guard();
        let extracted = {
            let file = file.clone();
            with_blocking_fs(move |fs| {
                let extraction = Extraction { fs, into: &into, stop: &stop };
                extraction.run(format, &file)
            })
            .await?
        };
        // A downloaded archive is no longer needed once extracted.
        if matches!(archive.location, ArchiveLocation::S3 { .. }) {
            async_fs_io::remove_file(&file).await?;
        }
        let mut sources = Vec::with_capacity(extracted.len());
        for e in extracted {
            let member = ArchiveMember {
                path:    e.path,
                archive: Arc::clone(&archive),
                scratch: Arc::clone(&dir),
            };
            sources.push(Source::member(
                e.file, member, e.kind, e.size, e.digest, e.git_blob,
            ));
        }
        Ok(sources)
    }
}

impl fmt::Display for ArchiveCandidate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.location)
    }
}

/// Stream an S3 object to `file`, returning its metadata and SHA-256. A
/// stored full-object SHA-256 must match the bytes received.
async fn download(
    store: &S3Store,
    url: &S3Url,
    file: &Path,
) -> anyhow::Result<(S3ObjectMeta, ContentDigest)> {
    use sha2::Digest as _;
    let meta = store.head(url).await?;
    let mut body = store.get(url, &meta, None).await?;
    let mut out = AsyncFile::create(file).await?;
    let mut sha256 = sha2::Sha256::new();
    let mut received = 0u64;
    while let Some(chunk) = body
        .try_next()
        .await
        .with_context(|| format!("cannot read {url}"))?
    {
        sha256.update(&chunk);
        out.write_all(&chunk).await?;
        received += chunk.len() as u64;
    }
    out.flush().await?;
    ensure!(
        received == meta.size,
        "{received} bytes received, but S3 reports {}",
        meta.size
    );
    let digest = ContentDigest::new(sha256.finalize().into());
    if let Some(stored) = meta.content_sha256() {
        ensure!(
            ContentDigest::new(stored) == digest,
            "content differs from the SHA-256 S3 stores for it"
        );
    }
    Ok((meta, digest))
}

/// Where an archive is stored.
#[derive(Debug, Clone)]
enum ArchiveLocation {
    Local(PathBuf),
    S3 { url: S3Url, meta: Box<S3ObjectMeta> },
}

impl ArchiveLocation {
    fn file_name(&self) -> String {
        match self {
            Self::Local(p) => {
                p.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default()
            },
            Self::S3 { url, .. } => url.file_name().to_owned(),
        }
    }

    /// The archive's location as far as `paths` allows: an S3 object's
    /// IRI here, a local path through `paths`.
    fn describe(&self, s: &Node, paths: &PathPolicy, out: &mut GraphEmitter) {
        match self {
            Self::Local(p) => {
                if let Some(path) = LocalPath::absolute(p.clone()) {
                    paths.describe(s, &path, out);
                }
            },
            Self::S3 { url, .. } => {
                if let Ok(iri) = NamedNode::new(url.iri()) {
                    let iri = Arc::new(iri);
                    out.quad(s.clone(), dcat::DOWNLOAD_URL, &iri);
                    out.quad(s.clone(), prov::AT_LOCATION, iri);
                }
            },
        }
    }
}

impl fmt::Display for ArchiveLocation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Local(p) => write!(f, "{}", p.display()),
            Self::S3 { url, .. } => write!(f, "{url}"),
        }
    }
}

/// An opened archive: what its members' descriptions refer to.
#[derive(Debug)]
pub struct ArchiveRef {
    iris:     ArchiveIris,
    format:   ArchiveFormat,
    location: ArchiveLocation,
    size:     u64,
    digest:   ContentDigest,
}

impl ArchiveRef {
    pub fn digest(&self) -> ContentDigest { self.digest }

    pub fn format(&self) -> ArchiveFormat { self.format }

    /// Emit the archive's `dcat:Distribution` description and return its
    /// node.
    pub(crate) fn describe(
        &self,
        paths: &PathPolicy,
        out: &mut GraphEmitter,
    ) -> Node {
        let s: Node = Arc::new(self.iris.file());
        let media =
            |t: &str| NamedNode::new_unchecked(format!("{MEDIA_TYPES}{t}"));
        for class in [prov::ENTITY, dcat::DISTRIBUTION] {
            out.quad(s.clone(), rdf::TYPE, class);
        }
        let name = self.location.file_name();
        out.quad(
            s.clone(),
            raw::FILE_NAME,
            Literal::new_simple_literal(&name),
        );
        out.quad(
            s.clone(),
            dcterms::TITLE,
            Literal::new_simple_literal(name),
        );
        self.location.describe(&s, paths, out);
        out.quad(
            s.clone(),
            dcat::PACKAGE_FORMAT,
            media(self.format.package_format()),
        );
        if let Some(c) = self.format.compress_format() {
            out.quad(s.clone(), dcat::COMPRESS_FORMAT, media(c));
        }
        out.quad(
            s.clone(),
            dcat::BYTE_SIZE,
            Literal::new_typed_literal(
                self.size.to_string(),
                xsd::NON_NEGATIVE_INTEGER,
            ),
        );
        let ck: Node = Arc::new(self.iris.checksum());
        out.quad(s.clone(), spdx::CHECKSUM, &ck);
        out.quad(ck.clone(), rdf::TYPE, spdx::CHECKSUM_CLASS);
        out.quad(ck.clone(), spdx::ALGORITHM, spdx::SHA256);
        out.quad(
            ck,
            spdx::CHECKSUM_VALUE,
            Literal::new_typed_literal(self.digest.hex(), xsd::HEX_BINARY),
        );
        if let ArchiveLocation::S3 { url, meta } = &self.location {
            describe_s3(&s, url, meta, &self.iris, paths, out);
        }
        s
    }
}

/// A member of an archive, as its description sees it. Holds the temporary
/// directory it was extracted to, which is removed once the last member of
/// the archive is dropped.
#[derive(Debug, Clone)]
pub struct ArchiveMember {
    path:    MemberPath,
    archive: Arc<ArchiveRef>,
    scratch: Arc<ScratchDir>,
}

impl ArchiveMember {
    pub fn path(&self) -> &MemberPath { &self.path }

    pub fn archive(&self) -> &ArchiveRef { &self.archive }

    /// The temporary directory the member was extracted under.
    pub fn scratch(&self) -> &Path { self.scratch.path() }
}

impl fmt::Display for ArchiveMember {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}!/{}", self.archive.location, self.path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archive_names() {
        use ArchiveFormat::*;
        for (name, format) in [
            ("a.zip", Some(Zip)),
            ("A.ZIP", Some(Zip)),
            ("a.tar", Some(Tar)),
            ("a.tar.gz", Some(TarGz)),
            ("a.TGZ", Some(TarGz)),
            ("a.Tar.Gz", Some(TarGz)),
            ("a.csv.gz", None),
            ("a.gz", None),
            ("a.csv", None),
            ("zip", None),
        ] {
            assert_eq!(ArchiveFormat::from_name(name), format, "{name}");
        }
        assert_eq!(TarGz.compress_format(), Some("application/gzip"));
        assert_eq!(Tar.compress_format(), None);
        assert_eq!(Zip.package_format(), "application/zip");
    }

    #[test]
    fn member_paths() {
        let p = MemberPath::new("./data\\2024/x.CSV").unwrap();
        assert_eq!(p.as_str(), "data/2024/x.CSV");
        assert_eq!(p.file_name(), "x.CSV");
        assert!(p.is_wanted());
        for bad in [
            "/etc/x.csv",
            "\\x.csv",
            "../x.csv",
            "a/../../x.csv",
            "C:/x.csv",
            "",
        ] {
            assert!(MemberPath::new(bad).is_err(), "{bad}");
        }
        for skipped in
            ["__MACOSX/._x.csv", "a/._x.csv", "~$x.xlsx", "notes.txt"]
        {
            assert!(
                !MemberPath::new(skipped).unwrap().is_wanted(),
                "{skipped}"
            );
        }
    }

    #[tokio::test]
    async fn an_extraction_nobody_waits_for_stops() {
        let dir = tempfile::tempdir().unwrap();
        let into = dir.path().to_owned();
        let result = with_blocking_fs(move |fs| {
            let stop = CancellationToken::new();
            stop.cancel();
            let extraction = Extraction { fs, into: &into, stop: &stop };
            let path = MemberPath::new("a.csv")?;
            // Endless: only the token can end this.
            extraction.member(path, 1, &mut std::io::repeat(b'x'), 0)
        })
        .await;
        let error = result.err().unwrap().to_string();
        assert_eq!(error, "a.csv: extraction stopped");
    }
}
