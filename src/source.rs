//! Tabular file formats and provenance (DCAT, SPDX checksum, git).

use {
    crate::{
        emit::{GraphEmitter, Node},
        iri::{ContentDigest, FileIris},
        temporal::XsdLexical,
        vocab::{dcat, dcterms, prov, raw, rdf, spdx, xsd},
    },
    oxrdf::{Literal, NamedNode},
    sha1::Digest as _,
    std::{path::Path, sync::Arc},
    tokio::io::{AsyncRead, AsyncReadExt},
};
#[cfg(feature = "standalone")]
use {
    crate::{
        git::GitOrigin,
        location::Location,
        path_record::{LocalPath, PathPolicy},
        s3::{S3ObjectMeta, S3Store, S3Url},
    },
    anyhow::Context,
    oxrdf::NamedNodeRef,
    std::path::PathBuf,
};

/// Formats triplify can read. Add a variant to support a new format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceKind {
    Csv,
    Tsv,
    Xlsx,
    Xls,
    Ods,
    Parquet,
    /// An Apache Avro object container file.
    Avro,
    /// An Apache ORC file.
    Orc,
    /// A `.sql` file whose dialect is not yet known; see
    /// [`crate::reader::SqlDialect`]. Never read as such.
    Sql,
    /// A plain SQL `pg_dump` file.
    PgDump,
    /// A MySQL `mysqldump` or MariaDB `mariadb-dump` file.
    MysqlDump,
    /// One JSON text (RFC 8259).
    Json,
    /// JSON Lines (newline-delimited JSON): one object per line.
    JsonLines,
    /// An XML document.
    Xml,
}

impl SourceKind {
    pub const EXTENSIONS: &[&str] = &[
        "csv", "tsv", "tab", "xlsx", "xlsm", "xlsb", "xls", "ods", "parquet",
        "avro", "orc", "sql", "json", "jsonl", "ndjson", "xml",
    ];

    pub fn from_path(path: &Path) -> Option<Self> {
        Self::from_name(path.file_name()?.to_str()?)
    }

    /// Detect the format from a file or object name's extension, looking
    /// through a compression extension for formats read as a stream
    /// (`orders.csv.gz`).
    pub fn from_name(name: &str) -> Option<Self> {
        if let Some((_, stem)) = crate::compression::Compression::of_name(name)
        {
            return Self::from_name(stem).filter(|k| k.is_compressible());
        }
        let (_, ext) = name.rsplit_once('.')?;
        let ext = ext.to_ascii_lowercase();
        Some(match ext.as_str() {
            "csv" => Self::Csv,
            "tsv" | "tab" => Self::Tsv,
            "xlsx" | "xlsm" | "xlsb" => Self::Xlsx,
            "xls" => Self::Xls,
            "ods" => Self::Ods,
            "parquet" => Self::Parquet,
            "avro" => Self::Avro,
            "orc" => Self::Orc,
            "sql" => Self::Sql,
            "json" => Self::Json,
            "jsonl" | "ndjson" => Self::JsonLines,
            "xml" => Self::Xml,
            _ => return None,
        })
    }

    /// Whether this format is read as a stream, so it can be compressed.
    pub fn is_compressible(self) -> bool {
        matches!(
            self,
            Self::Csv |
                Self::Tsv |
                Self::Sql |
                Self::PgDump |
                Self::MysqlDump |
                Self::Json |
                Self::JsonLines |
                Self::Xml
        )
    }

    /// Whether parts of this format can form a partitioned dataset.
    pub fn is_partitionable(self) -> bool {
        matches!(self, Self::Csv | Self::Tsv | Self::Parquet)
    }

    pub fn media_type(self) -> &'static str {
        match self {
            Self::Csv => "text/csv",
            Self::Tsv => "text/tab-separated-values",
            Self::Xlsx => {
                "application/vnd.openxmlformats-officedocument.spreadsheetml.\
                 sheet"
            },
            Self::Xls => "application/vnd.ms-excel",
            Self::Ods => "application/vnd.oasis.opendocument.spreadsheet",
            Self::Parquet => "application/vnd.apache.parquet",
            Self::Avro => "application/avro",
            Self::Orc => "application/vnd.apache.orc",
            Self::Sql | Self::PgDump | Self::MysqlDump => "application/sql",
            Self::Json => "application/json",
            Self::JsonLines => "application/jsonl",
            Self::Xml => "application/xml",
        }
    }

    fn class(self) -> oxrdf::NamedNodeRef<'static> {
        match self {
            Self::Csv => raw::CSV_FILE,
            Self::Tsv => raw::TSV_FILE,
            Self::Xlsx => raw::XLSX_FILE,
            Self::Parquet => raw::PARQUET_FILE,
            Self::Avro => raw::AVRO_FILE,
            Self::Orc => raw::ORC_FILE,
            Self::PgDump => raw::POSTGRES_DUMP_FILE,
            Self::MysqlDump => raw::MYSQL_DUMP_FILE,
            Self::Json => raw::JSON_FILE,
            Self::JsonLines => raw::JSON_LINES_FILE,
            Self::Xml => raw::XML_FILE,
            // No raw: classes for these formats yet.
            Self::Xls | Self::Ods | Self::Sql => raw::FILE,
        }
    }
}

#[cfg(feature = "standalone")]
/// Where a source's bytes come from.
#[derive(Debug, Clone)]
pub enum Origin {
    Local {
        path:     PathBuf,
        modified: Option<jiff::Timestamp>,
        git:      Option<GitOrigin>,
    },
    S3 {
        url:  S3Url,
        meta: Box<S3ObjectMeta>,
    },
    /// A member of a zip or tar archive, extracted to a run-scoped temporary
    /// file for reading. The temporary path is never described.
    Member {
        /// The extracted temporary file, read like a local file.
        path:   PathBuf,
        member: Box<crate::archive::ArchiveMember>,
    },
}

#[cfg(feature = "standalone")]
/// A source, fingerprinted and ready to be read.
#[derive(Debug, Clone)]
pub struct Source {
    origin:   Origin,
    kind:     SourceKind,
    size:     u64,
    digest:   ContentDigest,
    /// Git blob id of the content; absent when the digest came from S3's
    /// stored checksum and the content was not read for fingerprinting.
    git_blob: Option<String>,
}

#[cfg(feature = "standalone")]
/// What one candidate becomes once fingerprinted: a single file or a
/// partitioned dataset of part files. Either is one source with one graph.
#[derive(Debug, Clone)]
pub enum Input {
    File(Source),
    Dataset(crate::partition::PartitionedDataset),
}

#[cfg(feature = "standalone")]
impl Input {
    /// Fingerprint a walker candidate.
    pub async fn open(
        candidate: crate::walk::Candidate,
        store: &S3Store,
    ) -> anyhow::Result<Self> {
        use crate::{partition::PartitionedDataset, walk::Candidate};
        Ok(match candidate {
            Candidate::File { location, kind } => {
                Self::File(Source::open(location, kind, store).await?)
            },
            Candidate::Dataset(d) => {
                Self::Dataset(PartitionedDataset::open(d, store).await?)
            },
            Candidate::Archive(a) => {
                anyhow::bail!("{a}: an archive is opened member by member")
            },
        })
    }

    /// The identity its IRIs are minted from.
    pub fn digest(&self) -> ContentDigest {
        match self {
            Self::File(s) => s.digest(),
            Self::Dataset(d) => d.digest(),
        }
    }

    /// The local file, if it is one.
    pub fn local_path(&self) -> Option<&std::path::Path> {
        match self {
            Self::File(Source {
                origin: Origin::Local { path, .. }, ..
            }) => Some(path),
            _ => None,
        }
    }

    /// For logs.
    pub fn display(&self) -> String {
        match self {
            Self::File(s) => s.display(),
            Self::Dataset(d) => d.display(),
        }
    }

    /// The name `--mapping` file patterns match: a file's name, or a
    /// partitioned dataset's directory name.
    pub fn file_name(&self) -> Option<String> {
        match self {
            Self::File(s) => s.file_name(),
            Self::Dataset(d) => {
                d.display()
                    .trim_end_matches('/')
                    .rsplit('/')
                    .next()
                    .filter(|n| !n.is_empty())
                    .map(str::to_owned)
            },
        }
    }

    /// Emit the source's own description.
    pub fn describe(
        &self,
        iris: &crate::iri::SourceIris,
        paths: &PathPolicy,
        out: &mut GraphEmitter,
    ) {
        match self {
            Self::File(s) => s.describe(iris, paths, out),
            Self::Dataset(d) => d.describe(iris, paths, out),
        }
    }
}

/// SHA-256 and git blob SHA-1 over one pass of the content.
pub(crate) struct Fingerprint {
    sha256: sha2::Sha256,
    blob:   sha1::Sha1,
}

impl Fingerprint {
    pub(crate) fn new(size: u64) -> Self {
        let mut blob = sha1::Sha1::new();
        blob.update(format!("blob {size}\0").as_bytes());
        Self { sha256: sha2::Sha256::new(), blob }
    }

    pub(crate) fn observe(&mut self, bytes: &[u8]) {
        self.sha256.update(bytes);
        self.blob.update(bytes);
    }

    pub(crate) async fn read(
        mut self,
        mut input: impl AsyncRead + Unpin,
    ) -> anyhow::Result<(ContentDigest, String)> {
        let mut buf = vec![0u8; 256 * 1024];
        loop {
            let n = input.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            self.observe(&buf[..n]);
        }
        Ok(self.finish())
    }

    /// The SHA-256 and git blob id of everything observed.
    pub(crate) fn finish(self) -> (ContentDigest, String) {
        (
            ContentDigest::new(self.sha256.finalize().into()),
            hex::encode(self.blob.finalize()),
        )
    }
}

#[cfg(feature = "standalone")]
impl Source {
    /// Fingerprint a source. Local files are read once; S3 objects use the
    /// full-object SHA-256 S3 stores when there is one, and are otherwise
    /// streamed once for fingerprinting (and again when read).
    pub async fn open(
        location: Location,
        kind: SourceKind,
        store: &S3Store,
    ) -> anyhow::Result<Self> {
        match location {
            Location::Local(path) => Self::open_local(path, kind).await,
            Location::S3(url) => Self::open_s3(url, kind, store).await,
        }
    }

    async fn open_local(
        path: PathBuf,
        kind: SourceKind,
    ) -> anyhow::Result<Self> {
        let path = async_fs_io::canonicalize(&path)
            .await
            .with_context(|| format!("cannot resolve {}", path.display()))?;
        let meta = async_fs_io::metadata(&path).await?;
        let size = meta.len();
        let modified = meta
            .modified()
            .ok()
            .and_then(|t| jiff::Timestamp::try_from(t).ok());
        let file = async_fs_io::AsyncFile::open(&path).await?;
        let (digest, git_blob) = Fingerprint::new(size).read(file).await?;
        let git = GitOrigin::discover(path.clone()).await;
        Ok(Self {
            origin: Origin::Local { path, modified, git },
            kind,
            size,
            digest,
            git_blob: Some(git_blob),
        })
    }

    async fn open_s3(
        url: S3Url,
        kind: SourceKind,
        store: &S3Store,
    ) -> anyhow::Result<Self> {
        let meta = store.head(&url).await?;
        let size = meta.size;
        let (digest, git_blob) = match meta.content_sha256() {
            Some(sha) => (ContentDigest::new(sha), None),
            None => {
                let body =
                    store.get(&url, &meta, None).await?.into_async_read();
                let (digest, blob) = Fingerprint::new(size).read(body).await?;
                (digest, Some(blob))
            },
        };
        Ok(Self {
            origin: Origin::S3 { url, meta: Box::new(meta) },
            kind,
            size,
            digest,
            git_blob,
        })
    }

    /// A source that is a member of an archive, already extracted and
    /// fingerprinted.
    pub(crate) fn member(
        path: PathBuf,
        member: crate::archive::ArchiveMember,
        kind: SourceKind,
        size: u64,
        digest: ContentDigest,
        git_blob: String,
    ) -> Self {
        Self {
            origin: Origin::Member { path, member: Box::new(member) },
            kind,
            size,
            digest,
            git_blob: Some(git_blob),
        }
    }

    pub fn origin(&self) -> &Origin { &self.origin }

    pub fn kind(&self) -> SourceKind { self.kind }

    /// How the file is compressed, from its name (`orders.csv.gz`).
    pub fn compression(&self) -> Option<crate::compression::Compression> {
        let name = match &self.origin {
            Origin::Local { path, .. } => {
                path.file_name()?.to_str()?.to_owned()
            },
            Origin::S3 { url, .. } => url.file_name().to_owned(),
            // A member is compressed by its own name in the archive.
            Origin::Member { member, .. } => {
                member.path().file_name().to_owned()
            },
        };
        crate::compression::Compression::of_name(&name).map(|(c, _)| c)
    }

    pub fn digest(&self) -> ContentDigest { self.digest }

    pub fn size(&self) -> u64 { self.size }

    /// The file name: the last path segment or S3 key segment.
    pub fn file_name(&self) -> Option<String> {
        match &self.origin {
            Origin::Local { path, .. } => {
                path.file_name().map(|n| n.to_string_lossy().into_owned())
            },
            Origin::S3 { url, .. } => Some(url.file_name().to_owned()),
            Origin::Member { member, .. } => {
                Some(member.path().file_name().to_owned())
            },
        }
    }

    /// For logs.
    pub fn display(&self) -> String {
        match &self.origin {
            Origin::Local { path, .. } => path.display().to_string(),
            Origin::S3 { url, .. } => url.to_string(),
            Origin::Member { member, .. } => member.to_string(),
        }
    }

    /// Emit the `raw:File` / `dcat:Distribution` description of this file,
    /// as the whole source or as one part of a partitioned dataset.
    pub fn describe(
        &self,
        iris: &impl FileIris,
        paths: &PathPolicy,
        out: &mut GraphEmitter,
    ) {
        if let Origin::Member { member, .. } = &self.origin {
            self.describe_member(member, iris, paths, out);
            return;
        }
        let (name, location, modified) = match &self.origin {
            // A local path is recorded only as `paths` allows, below.
            Origin::Local { path, modified, .. } => {
                (
                    path.file_name().map(|n| n.to_string_lossy().into_owned()),
                    None,
                    *modified,
                )
            },
            Origin::S3 { url, meta } => {
                (
                    Some(url.file_name().to_owned()),
                    NamedNode::new(url.iri()).ok(),
                    meta.last_modified,
                )
            },
            Origin::Member { .. } => unreachable!("described above"),
        };
        let s: Node = Arc::new(iris.file());
        FileDescription {
            kind: self.kind,
            size: self.size,
            digest: self.digest,
            location: location.as_ref(),
            name: name.as_deref(),
            title: None,
            modified,
            git_blob: self.git_blob.as_deref(),
            compression: self.compression(),
        }
        .emit(&s, iris, out);
        match &self.origin {
            Origin::Local { path, git, .. } => {
                if let Some(path) = LocalPath::absolute(path.clone()) {
                    paths.describe(&s, &path, out);
                }
                if let Some(git) = git {
                    git.describe(&s, self.git_blob.as_deref(), paths, out);
                }
            },
            Origin::S3 { url, meta } => {
                describe_s3(&s, url, meta, iris, paths, out);
            },
            Origin::Member { .. } => {},
        }
    }

    /// A member of an archive: a file with no location of its own, titled
    /// by its path in the archive and part of the archive, which is
    /// described alongside.
    fn describe_member(
        &self,
        member: &crate::archive::ArchiveMember,
        iris: &impl FileIris,
        paths: &PathPolicy,
        out: &mut GraphEmitter,
    ) {
        let s: Node = Arc::new(iris.file());
        FileDescription {
            kind:        self.kind,
            size:        self.size,
            digest:      self.digest,
            location:    None,
            name:        Some(member.path().file_name()),
            title:       Some(member.path().as_str()),
            modified:    None,
            git_blob:    self.git_blob.as_deref(),
            compression: self.compression(),
        }
        .emit(&s, iris, out);
        let archive = member.archive().describe(paths, out);
        out.quad(s, dcterms::IS_PART_OF, archive);
    }
}

/// Core physical file metadata shared by standalone and embedded captures.
pub(crate) struct FileDescription<'a> {
    pub(crate) kind:        SourceKind,
    pub(crate) size:        u64,
    pub(crate) digest:      ContentDigest,
    pub(crate) location:    Option<&'a NamedNode>,
    pub(crate) name:        Option<&'a str>,
    /// The `dcterms:title`, when it is not the file name.
    pub(crate) title:       Option<&'a str>,
    pub(crate) modified:    Option<jiff::Timestamp>,
    pub(crate) git_blob:    Option<&'a str>,
    pub(crate) compression: Option<crate::compression::Compression>,
}

impl FileDescription<'_> {
    pub(crate) fn emit(
        &self,
        s: &Node,
        iris: &impl FileIris,
        out: &mut GraphEmitter,
    ) {
        out.quad(s.clone(), rdf::TYPE, self.kind.class());
        for class in [raw::FILE, raw::SOURCE, prov::ENTITY, dcat::DISTRIBUTION]
        {
            out.quad(s.clone(), rdf::TYPE, class);
        }
        if let Some(name) = self.name {
            out.quad(
                s.clone(),
                raw::FILE_NAME,
                Literal::new_simple_literal(name),
            );
        }
        if let Some(title) = self.title.or(self.name) {
            out.quad(
                s.clone(),
                dcterms::TITLE,
                Literal::new_simple_literal(title),
            );
        }
        if let Some(iri) = self.location {
            let iri = Arc::new(iri.clone());
            out.quad(s.clone(), dcat::DOWNLOAD_URL, &iri);
            out.quad(s.clone(), prov::AT_LOCATION, iri);
        }
        out.quad(
            s.clone(),
            dcat::MEDIA_TYPE,
            NamedNode::new_unchecked(format!(
                "https://www.iana.org/assignments/media-types/{}",
                self.kind.media_type()
            )),
        );
        if let Some(c) = self.compression {
            out.quad(
                s.clone(),
                dcat::COMPRESS_FORMAT,
                NamedNode::new_unchecked(format!(
                    "https://www.iana.org/assignments/media-types/{}",
                    c.media_type()
                )),
            );
        }
        out.quad(
            s.clone(),
            dcat::BYTE_SIZE,
            Literal::new_typed_literal(
                self.size.to_string(),
                xsd::NON_NEGATIVE_INTEGER,
            ),
        );
        if let Some(m) = self.modified {
            out.quad(
                s.clone(),
                dcterms::MODIFIED,
                Literal::new_typed_literal(m.xsd_lexical(), xsd::DATE_TIME),
            );
        }
        let ck: Node = Arc::new(iris.checksum());
        out.quad(s.clone(), spdx::CHECKSUM, &ck);
        out.quad(ck.clone(), rdf::TYPE, spdx::CHECKSUM_CLASS);
        out.quad(ck.clone(), spdx::ALGORITHM, spdx::SHA256);
        out.quad(
            ck,
            spdx::CHECKSUM_VALUE,
            Literal::new_typed_literal(self.digest.hex(), xsd::HEX_BINARY),
        );
        if let Some(blob) = self.git_blob {
            out.quad(
                s.clone(),
                raw::GIT_BLOB,
                Literal::new_simple_literal(blob),
            );
        }
    }
}

#[cfg(feature = "standalone")]
/// The S3 object's own metadata, as S3 reported it.
pub(crate) fn describe_s3(
    s: &Node,
    url: &S3Url,
    m: &S3ObjectMeta,
    iris: &impl FileIris,
    paths: &PathPolicy,
    out: &mut GraphEmitter,
) {
    out.quad(s.clone(), rdf::TYPE, raw::S3_OBJECT);
    if let Some(git) = &m.git {
        git.describe(s, None, paths, out);
    }
    let mut text = |p: NamedNodeRef<'static>, v: Option<&str>| {
        if let Some(v) = v {
            out.quad(s.clone(), p, Literal::new_simple_literal(v));
        }
    };
    text(raw::S3_BUCKET, Some(url.bucket()));
    text(raw::S3_KEY, Some(url.key()));
    text(raw::S3_REGION, m.region.as_deref());
    text(raw::S3_ENDPOINT, m.endpoint.as_deref());
    text(raw::S3_VERSION_ID, m.version_id.as_deref());
    text(raw::S3_ETAG, m.e_tag.as_deref());
    text(raw::S3_CONTENT_TYPE, m.content_type.as_deref());
    text(
        raw::S3_CONTENT_ENCODING,
        m.content_encoding.as_deref(),
    );
    text(
        raw::S3_CONTENT_LANGUAGE,
        m.content_language.as_deref(),
    );
    text(
        raw::S3_CONTENT_DISPOSITION,
        m.content_disposition.as_deref(),
    );
    text(raw::S3_CACHE_CONTROL, m.cache_control.as_deref());
    text(raw::S3_STORAGE_CLASS, m.storage_class.as_deref());
    text(
        raw::S3_SERVER_SIDE_ENCRYPTION,
        m.server_side_encryption.as_deref(),
    );
    text(raw::S3_KMS_KEY_ID, m.kms_key_id.as_deref());
    text(raw::S3_CHECKSUM_TYPE, m.checksum_type.as_deref());
    text(
        raw::S3_CHECKSUM_CRC32,
        m.checksum_crc32.as_deref(),
    );
    text(
        raw::S3_CHECKSUM_CRC32C,
        m.checksum_crc32c.as_deref(),
    );
    text(
        raw::S3_CHECKSUM_CRC64NVME,
        m.checksum_crc64nvme.as_deref(),
    );
    text(raw::S3_CHECKSUM_SHA1, m.checksum_sha1.as_deref());
    text(
        raw::S3_CHECKSUM_SHA256,
        m.checksum_sha256.as_deref(),
    );
    text(
        raw::S3_OBJECT_LOCK_MODE,
        m.object_lock_mode.as_deref(),
    );
    text(
        raw::S3_REPLICATION_STATUS,
        m.replication_status.as_deref(),
    );
    text(raw::S3_EXPIRATION, m.expiration.as_deref());
    for (p, v) in [
        (raw::S3_BUCKET_KEY_ENABLED, m.bucket_key_enabled),
        (
            raw::S3_OBJECT_LOCK_LEGAL_HOLD,
            m.object_lock_legal_hold,
        ),
    ] {
        if let Some(v) = v {
            out.quad(s.clone(), p, Literal::from(v));
        }
    }
    if let Some(n) = m.parts_count {
        out.quad(
            s.clone(),
            raw::S3_PARTS_COUNT,
            Literal::new_typed_literal(n.to_string(), xsd::INTEGER),
        );
    }
    if let Some(t) = m.object_lock_retain_until {
        out.quad(
            s.clone(),
            raw::S3_OBJECT_LOCK_RETAIN_UNTIL,
            Literal::new_typed_literal(t.xsd_lexical(), xsd::DATE_TIME),
        );
    }
    let entries = [
        ("tag", raw::S3_TAG, raw::S3_TAG_CLASS, &m.tags),
        (
            "metadata",
            raw::S3_USER_METADATA,
            raw::S3_USER_METADATA_ENTRY,
            &m.user_metadata,
        ),
    ];
    for (kind, link, class, pairs) in entries {
        for (key, value) in pairs {
            let e: Node = Arc::new(iris.s3_entry(kind, key));
            out.quad(s.clone(), link, &e);
            out.quad(e.clone(), rdf::TYPE, class);
            out.quad(
                e.clone(),
                raw::S3_ENTRY_KEY,
                Literal::new_simple_literal(key),
            );
            out.quad(
                e,
                raw::S3_ENTRY_VALUE,
                Literal::new_simple_literal(value),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::temporal::XsdLexical;

    /// The lexical form of `dcterms:modified`, `prov:startedAtTime` and the
    /// S3 times: UTC as `+00:00`, with 0, 3, 6 or 9 fraction digits.
    #[test]
    fn instants_have_pinned_lexical_forms() {
        let at = |secs: i64, nanos: i32| {
            jiff::Timestamp::new(secs, nanos)
                .ok()
                .map(|t| t.xsd_lexical())
        };
        let some = |s: &str| Some(s.to_owned());
        assert_eq!(at(0, 0), some("1970-01-01T00:00:00+00:00"));
        assert_eq!(
            at(1_796_635_800, 0),
            some("2026-12-07T09:30:00+00:00")
        );
        assert_eq!(
            at(1_796_635_800, 500_000_000),
            some("2026-12-07T09:30:00.500+00:00")
        );
        assert_eq!(
            at(1_796_635_800, 123_456_000),
            some("2026-12-07T09:30:00.123456+00:00")
        );
        assert_eq!(
            at(1_796_635_800, 123_456_789),
            some("2026-12-07T09:30:00.123456789+00:00")
        );
        assert_eq!(
            at(1_796_635_800, 1_000),
            some("2026-12-07T09:30:00.000001+00:00")
        );
        assert_eq!(at(-1, 0), some("1969-12-31T23:59:59+00:00"));
        assert_eq!(
            at(-1, 999_000_000),
            some("1969-12-31T23:59:59.999+00:00")
        );
        assert_eq!(
            at(-62_167_219_200, 0),
            some("0000-01-01T00:00:00+00:00")
        );
        // The last instant every UTC offset can still show as year 9999.
        assert_eq!(
            at(253_402_207_200, 999_999_999),
            some("9999-12-30T22:00:00.999999999+00:00")
        );
        assert_eq!(at(253_402_207_201, 0), None);
        assert_eq!(at(i64::MAX, 0), None);
    }

    #[test]
    fn file_times_convert_to_instants() {
        let t = std::time::UNIX_EPOCH +
            std::time::Duration::new(1_796_635_800, 250_000_000);
        assert_eq!(
            jiff::Timestamp::try_from(t).unwrap().xsd_lexical(),
            "2026-12-07T09:30:00.250+00:00"
        );
    }
}
