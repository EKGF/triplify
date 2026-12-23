//! Deterministic `urn:uuid:` identifiers.
//!
//! Every resource has a canonical [`ResourceName`]. Its IRI is the
//! name-based **UUIDv8 with SHA-256** of RFC 9562 (§6.5, Appendix B.2):
//!
//! ```text
//! digest = SHA-256( NAMESPACE.bytes ‖ UTF-8(name) )
//! uuid   = digest[0..16], version nibble := 8, variant bits := 0b10
//! iri    = "urn:uuid:" ‖ lowercase hyphenated uuid
//! ```
//!
//! `NAMESPACE` is itself derived with the same function:
//! `uuidv8_sha256(NameSpace_URL, "https://ekgf.org/ontology/raw#")`.
//!
//! Name grammar (ASCII, decimal integers without leading zeros, `<sha256>` =
//! 64 lowercase hex digits of the SHA-256 of the source bytes, `<path
//! sha256>` the same of a local path's bytes):
//!
//! ```text
//! source/<sha256>
//! source/<sha256>/graph
//! source/<sha256>/checksum
//! source/<sha256>/view/<v>                      v ≥ 1
//! source/<sha256>/view/<v>/column/<c>           c ≥ 1
//! source/<sha256>/view/<v>/row/<r>              r ≥ 0
//! source/<sha256>/view/<v>/row/<r>/column/<c>
//! source/<sha256>/s3/<kind>/<percent-encoded key>
//! source/<sha256>/part/<p>                      p ≥ 1
//! source/<sha256>/part/<p>/checksum
//! source/<sha256>/part/<p>/s3/<kind>/<percent-encoded key>
//! source/<sha256>/part/<p>/partition/<l>        l ≥ 1
//! archive/<sha256>                              a zip or tar holding sources
//! archive/<sha256>/checksum
//! archive/<sha256>/s3/<kind>/<percent-encoded key>
//! agent/triplify/<semver>
//! location/<path sha256>                        with --record-paths
//! location/<path sha256>/checksum
//! source/<sha256>/mapped                        with --mapping
//! mapping/<source>/table/<id>/sheet/<name>/key/<key>
//! mapping/<source>/table/<id>/view/<v>/key/<key>  views without a name
//! mapping/<source>/resource/<scope>/<text>
//! ```
//!
//! In `mapping/` names, `<source>`, `<id>`, `<name>`, `<key>`, `<scope>`
//! and `<text>` are the configured or captured text, form-urlencoded
//! (`application/x-www-form-urlencoded` byte serialization). They do not
//! depend on the source bytes, so a key keeps its IRI when rows move or
//! the file changes.
//!
//! Anyone can recompute any IRI from the source bytes and a position. Runs
//! are events, not content, so they get a time-ordered UUIDv7 instead.

use {
    oxrdf::{NamedNode, NamedNodeRef},
    sha2::{Digest, Sha256},
    std::{fmt, sync::LazyLock},
    uuid::Uuid,
};

/// Name-based UUIDv8 using SHA-256, per RFC 9562 Appendix B.2.
pub fn uuid_v8_sha256(namespace: Uuid, name: &str) -> Uuid {
    uuid_from(
        Sha256::new()
            .chain_update(namespace.as_bytes())
            .chain_update(name.as_bytes()),
    )
}

/// Finish a SHA-256 over `namespace ‖ name` into a UUIDv8.
fn uuid_from(hasher: Sha256) -> Uuid {
    let digest = hasher.finalize();
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    Uuid::new_v8(bytes)
}

/// A SHA-256 state that has already absorbed `NAMESPACE ‖ prefix`, so names
/// sharing the prefix only hash their suffix.
#[derive(Debug, Clone)]
struct NamePrefix(Sha256);

impl NamePrefix {
    fn new(prefix: &str) -> Self {
        Self(
            Sha256::new()
                .chain_update(NAMESPACE.as_bytes())
                .chain_update(prefix.as_bytes()),
        )
    }

    /// UUID of `prefix ‖ n` (decimal).
    fn uuid_with(&self, n: u64) -> Uuid {
        let mut digits = itoa::Buffer::new();
        uuid_from(self.0.clone().chain_update(digits.format(n)))
    }

    /// UUID of `prefix ‖ n ‖ middle ‖ m` (decimals).
    fn uuid_with2(&self, n: u64, middle: &str, m: u64) -> Uuid {
        let mut a = itoa::Buffer::new();
        let mut b = itoa::Buffer::new();
        uuid_from(
            self.0
                .clone()
                .chain_update(a.format(n))
                .chain_update(middle)
                .chain_update(b.format(m)),
        )
    }
}

/// Triplify's UUID namespace.
pub static NAMESPACE: LazyLock<Uuid> = LazyLock::new(|| {
    uuid_v8_sha256(Uuid::NAMESPACE_URL, crate::vocab::raw::NS)
});

/// Canonical name of a resource; see the module docs for the grammar.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ResourceName(String);

impl ResourceName {
    pub fn as_str(&self) -> &str { &self.0 }

    fn child(&self, segment: impl fmt::Display) -> Self {
        Self(format!("{}/{segment}", self.0))
    }

    pub fn uuid(&self) -> Uuid { uuid_v8_sha256(*NAMESPACE, &self.0) }

    pub fn iri(&self) -> NamedNode { urn(self.uuid()) }
}

/// The text of a `urn:uuid:` IRI, used again for the next one: for the
/// resources that are minted for every value and forgotten at once.
#[derive(Debug, Clone, Default)]
pub struct UrnText(String);

impl UrnText {
    const LENGTH: usize = uuid::fmt::Urn::LENGTH;

    /// Whether `iri` is a `urn:uuid:`, which makes it a valid IRI.
    #[cfg(feature = "standalone")]
    pub(crate) fn is(iri: &str) -> bool {
        iri.len() == Self::LENGTH &&
            iri.strip_prefix("urn:uuid:").is_some_and(|uuid| {
                uuid.bytes().fold(true, |valid, b| {
                    valid & (b.is_ascii_hexdigit() | (b == b'-'))
                })
            })
    }

    fn write(&mut self, uuid: Uuid) -> NamedNodeRef<'_> {
        self.0.clear();
        self.0
            .push_str(uuid.urn().encode_lower(&mut [0; Self::LENGTH]));
        NamedNodeRef::new_unchecked(&self.0)
    }
}

fn urn(uuid: Uuid) -> NamedNode {
    let mut text = UrnText::default();
    text.write(uuid);
    NamedNode::new_unchecked(text.0)
}

/// SHA-256 identity of a source's bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ContentDigest([u8; 32]);

impl ContentDigest {
    pub fn new(bytes: [u8; 32]) -> Self { Self(bytes) }

    pub fn hex(&self) -> String { hex::encode(self.0) }
}

/// Text that is not a SHA-256 in lowercase hex.
#[derive(Debug, thiserror::Error)]
#[error("not a lowercase hex SHA-256 (64 characters 0-9a-f): {0:?}")]
pub struct InvalidContentDigest(String);

impl std::str::FromStr for ContentDigest {
    type Err = InvalidContentDigest;

    /// Exactly 64 lowercase hex digits, as [`ContentDigest::hex`] writes.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let invalid = || InvalidContentDigest(s.to_owned());
        if s.len() != 64 ||
            !s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        {
            return Err(invalid());
        }
        let mut bytes = [0u8; 32];
        hex::decode_to_slice(s, &mut bytes).map_err(|_| invalid())?;
        Ok(Self(bytes))
    }
}

impl fmt::Display for ContentDigest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.hex())
    }
}

/// 1-based position of a view (worksheet) within a source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct ViewNumber(pub u32);

/// 1-based position of a part file within a partitioned dataset, in part
/// path order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct PartNumber(pub u32);

/// 1-based depth of a Hive `key=value` directory on a part's path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PartitionLevel(pub u32);

/// 1-based physical column index, as in `raw:columnNumber`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ColumnNumber(pub u32);

/// 0-based data-row sequence number, as in `raw:viewRowNumber`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RowNumber(pub u64);

/// Mints the IRIs of one source and everything inside it.
#[derive(Debug, Clone)]
pub struct SourceIris {
    name:  ResourceName,
    /// The user's IRI for the source (`--distribution`), which replaces the
    /// one minted from its checksum. Everything else is still named after
    /// the checksum.
    named: Option<NamedNode>,
}

impl SourceIris {
    pub fn new(digest: ContentDigest) -> Self {
        Self {
            name:  ResourceName(format!("source/{digest}")),
            named: None,
        }
    }

    /// Name the source itself `iri`.
    pub fn named(mut self, iri: Option<NamedNode>) -> Self {
        self.named = iri;
        self
    }

    pub fn source(&self) -> NamedNode {
        self.named.clone().unwrap_or_else(|| self.name.iri())
    }

    /// Named graph holding everything triplified from this source.
    pub fn graph(&self) -> NamedNode { self.name.child("graph").iri() }

    pub fn checksum(&self) -> NamedNode { self.name.child("checksum").iri() }

    /// An S3 tag (`kind` = `tag`) or user metadata entry (`metadata`),
    /// named by its key: `source/<sha256>/s3/<kind>/<percent-encoded key>`.
    pub fn s3_entry(&self, kind: &str, key: &str) -> NamedNode {
        self.name.child("s3").child(kind).child(encoded(key)).iri()
    }

    /// The part file `p` of a partitioned dataset.
    pub fn part(&self, p: PartNumber) -> PartIris {
        PartIris { name: self.name.child("part").child(p.0) }
    }

    /// Named graph of the mapped triples (`--mapping`).
    pub fn mapped_graph(&self) -> NamedNode { self.name.child("mapped").iri() }

    pub fn view(&self, v: ViewNumber) -> ViewIris {
        ViewIris::new(self.name.child("view").child(v.0))
    }
}

/// The IRIs describing one physical file: the whole source, or one part
/// of a partitioned dataset.
pub trait FileIris {
    /// The canonical name of the file's node.
    fn file_name(&self) -> &ResourceName;

    fn file(&self) -> NamedNode { self.file_name().iri() }

    fn checksum(&self) -> NamedNode { self.file_name().child("checksum").iri() }

    /// The `csvw:Dialect` of a delimited text file.
    fn dialect(&self) -> NamedNode { self.file_name().child("dialect").iri() }

    /// An S3 tag (`kind` = `tag`) or user metadata entry (`metadata`),
    /// named by its key: `<file>/s3/<kind>/<percent-encoded key>`.
    fn s3_entry(&self, kind: &str, key: &str) -> NamedNode {
        let key: String =
            url::form_urlencoded::byte_serialize(key.as_bytes()).collect();
        self.file_name().child("s3").child(kind).child(key).iri()
    }
}

impl FileIris for SourceIris {
    fn file_name(&self) -> &ResourceName { &self.name }

    fn file(&self) -> NamedNode { self.source() }
}

/// Mints the IRIs of a recorded local path (`--record-paths`), from the
/// SHA-256 of the path's bytes.
#[derive(Debug, Clone)]
pub struct LocationIris {
    name: ResourceName,
}

impl LocationIris {
    pub fn new(digest: ContentDigest) -> Self {
        Self { name: ResourceName(format!("location/{digest}")) }
    }

    /// The `prov:Location`, when the path itself is not recorded.
    pub fn location(&self) -> NamedNode { self.name.iri() }

    /// The `spdx:Checksum` of the path.
    pub fn checksum(&self) -> NamedNode { self.name.child("checksum").iri() }
}

/// Mints the IRIs of a zip or tar archive whose members are sources,
/// from the SHA-256 of the archive's stored bytes.
#[derive(Debug, Clone)]
pub struct ArchiveIris {
    name: ResourceName,
}

impl ArchiveIris {
    pub fn new(digest: ContentDigest) -> Self {
        Self { name: ResourceName(format!("archive/{digest}")) }
    }
}

impl FileIris for ArchiveIris {
    fn file_name(&self) -> &ResourceName { &self.name }
}

/// Mints the IRIs of one part file of a partitioned dataset.
#[derive(Debug, Clone)]
pub struct PartIris {
    name: ResourceName,
}

impl PartIris {
    /// A Hive `key=value` directory on the part's path.
    pub fn partition(&self, level: PartitionLevel) -> NamedNode {
        self.name.child("partition").child(level.0).iri()
    }
}

impl FileIris for PartIris {
    fn file_name(&self) -> &ResourceName { &self.name }
}

/// Mints the IRIs inside one view. Row, column and value names share the
/// view's prefix, which is hashed once.
#[derive(Debug, Clone)]
pub struct ViewIris {
    name:   ResourceName,
    rows:   NamePrefix,
    column: NamePrefix,
}

impl ViewIris {
    fn new(name: ResourceName) -> Self {
        let rows = NamePrefix::new(&format!("{}/row/", name.as_str()));
        let column = NamePrefix::new(&format!("{}/column/", name.as_str()));
        Self { name, rows, column }
    }

    pub fn view(&self) -> NamedNode { self.name.iri() }

    #[cfg(test)]
    fn row_name(&self, r: RowNumber) -> ResourceName {
        self.name.child("row").child(r.0)
    }

    pub fn column(&self, c: ColumnNumber) -> NamedNode {
        urn(self.column.uuid_with(u64::from(c.0)))
    }

    pub fn row(&self, r: RowNumber) -> NamedNode {
        urn(self.rows.uuid_with(r.0))
    }

    /// Written into `text`.
    pub fn value<'a>(
        &self,
        r: RowNumber,
        c: ColumnNumber,
        text: &'a mut UrnText,
    ) -> NamedNodeRef<'a> {
        text.write(self.rows.uuid_with2(r.0, "/column/", u64::from(c.0)))
    }

    /// The name of a value, under which its members are named; its IRI is
    /// [`Self::value`].
    pub fn value_name(&self, r: RowNumber, c: ColumnNumber) -> ValueName {
        ValueName(self.name.child("row").child(r.0).child("column").child(c.0))
    }
}

/// The name of a value or of a member of a composite value:
/// `<value>/member/<index>` for a list member, `<value>/key/<key>` for a
/// struct field or map entry (the key form-urlencoded).
#[derive(Debug, Clone)]
pub struct ValueName(ResourceName);

impl ValueName {
    pub fn iri(&self) -> NamedNode { self.0.iri() }

    pub fn member_index(&self, index: usize) -> Self {
        Self(self.0.child("member").child(index))
    }

    pub fn member_key(&self, key: &str) -> Self {
        Self(self.0.child("key").child(encoded(key)))
    }
}

fn encoded(text: &str) -> String {
    url::form_urlencoded::byte_serialize(text.as_bytes()).collect()
}

/// Mints the source-independent IRIs of a mapping: keyed rows and linked
/// resources, under a logical source identity.
#[derive(Debug, Clone)]
pub struct MappingIris {
    name: ResourceName,
}

impl MappingIris {
    pub fn new(source: &str) -> Self {
        Self {
            name: ResourceName(format!("mapping/{}", encoded(source))),
        }
    }

    /// A row of table `table`, in the view named `view` (`("sheet", name)`
    /// or `("view", number)`), by its key.
    pub fn keyed_row(
        &self,
        table: &str,
        view: (&str, String),
        key: &str,
    ) -> NamedNode {
        self.name
            .child("table")
            .child(encoded(table))
            .child(view.0)
            .child(encoded(&view.1))
            .child("key")
            .child(encoded(key))
            .iri()
    }

    /// The resource for `text` in `scope`.
    pub fn resource(&self, scope: &str, text: &str) -> NamedNode {
        self.name
            .child("resource")
            .child(encoded(scope))
            .child(encoded(text))
            .iri()
    }
}

/// The IRI of the caller's own `prov:Activity` (`--activity`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivityIri(NamedNode);

impl std::str::FromStr for ActivityIri {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        NamedNode::new(s)
            .map(Self)
            .map_err(|e| format!("activity {s:?} is not an IRI: {e}"))
    }
}

/// One run of triplify (a `prov:Activity`), identified by a UUIDv7.
#[derive(Debug, Clone)]
pub struct RunIri {
    node:     NamedNode,
    graph:    NamedNode,
    output:   NamedNode,
    checksum: NamedNode,
    id:       Uuid,
}

impl RunIri {
    pub fn new() -> Self {
        let id = Uuid::now_v7();
        Self {
            node: urn(id),
            graph: urn(uuid_v8_sha256(id, "graph")),
            output: urn(uuid_v8_sha256(id, "output")),
            checksum: urn(uuid_v8_sha256(id, "output-checksum")),
            id,
        }
    }

    /// A run that is part of the caller's activity: that activity is the
    /// run's node. The run still has its own graph and output.
    pub fn within(activity: ActivityIri) -> Self {
        Self { node: activity.0, ..Self::new() }
    }

    /// The output file of the run, as a `dcat:Distribution`.
    pub fn output(&self) -> &NamedNode { &self.output }

    /// The `sh:ValidationReport` on personal data in the run's output.
    pub fn report(&self) -> NamedNode { urn(uuid_v8_sha256(self.id, "report")) }

    /// The dataset of all inputs of a run with more than one, which the
    /// quality metadata is about.
    pub fn inputs(&self) -> NamedNode { urn(uuid_v8_sha256(self.id, "input")) }

    /// Result `n` of the report, from 1.
    pub fn result(&self, n: usize) -> NamedNode {
        urn(uuid_v8_sha256(self.id, &format!("result/{n}")))
    }

    /// The checksum in the output's trailer.
    pub fn checksum(&self) -> &NamedNode { &self.checksum }

    pub fn node(&self) -> &NamedNode { &self.node }

    pub fn graph(&self) -> &NamedNode { &self.graph }

    pub fn agent() -> NamedNode {
        ResourceName(format!(
            "agent/triplify/{}",
            env!("CARGO_PKG_VERSION")
        ))
        .iri()
    }
}

impl Default for RunIri {
    fn default() -> Self { Self::new() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_name_is_the_name_of_its_value_iri() {
        let view = SourceIris::new(ContentDigest([7; 32])).view(ViewNumber(1));
        let (r, c) = (RowNumber(3), ColumnNumber(2));
        assert_eq!(
            view.value_name(r, c).iri(),
            view.value(r, c, &mut UrnText::default())
        );
        let n = view.value_name(r, c);
        assert_ne!(n.member_index(0).iri(), n.member_key("0").iri());
    }

    #[test]
    fn a_minted_iri_is_recognized() {
        let iri = RunIri::new().node().as_str().to_owned();
        assert!(UrnText::is(&iri));
        let space = iri.replace('-', " ");
        let long = format!("{iri}0");
        let other = iri.replace("urn:uuid:", "urn:uuix:");
        for iri in [&space, &long, &other, "", "urn:uuid:"] {
            assert!(!UrnText::is(iri), "{iri}");
        }
    }

    #[test]
    fn rfc9562_appendix_b2_test_vector() {
        assert_eq!(
            uuid_v8_sha256(Uuid::NAMESPACE_DNS, "www.example.com").to_string(),
            "5c146b14-3c52-8afd-938a-375d0df1fbf6"
        );
    }

    #[test]
    fn names_follow_the_grammar() {
        let s = SourceIris::new(ContentDigest::new([0xab; 32]));
        let v = s.view(ViewNumber(2));
        let name = v.row_name(RowNumber(7)).child("column").child(3);
        assert_eq!(
            name.as_str(),
            format!("source/{}/view/2/row/7/column/3", "ab".repeat(32))
        );
        assert_eq!(
            v.value(
                RowNumber(7),
                ColumnNumber(3),
                &mut UrnText::default()
            ),
            name.iri()
        );
        // The prefix-hashed fast paths mint exactly the name-based IRIs.
        assert_eq!(
            v.row(RowNumber(7)),
            v.row_name(RowNumber(7)).iri()
        );
        assert_eq!(
            v.column(ColumnNumber(12)),
            v.name.child("column").child(12).iri()
        );
        assert_eq!(
            v.value(
                RowNumber(0),
                ColumnNumber(1),
                &mut UrnText::default()
            ),
            v.row_name(RowNumber(0)).child("column").child(1).iri()
        );
        assert!(name.iri().as_str().starts_with("urn:uuid:"));
        let part = s.part(PartNumber(2));
        assert_eq!(
            part.file_name().as_str(),
            format!("source/{}/part/2", "ab".repeat(32))
        );
        assert_eq!(
            part.checksum(),
            part.file_name().child("checksum").iri()
        );
        assert_eq!(
            part.partition(PartitionLevel(1)),
            part.file_name().child("partition").child(1).iri()
        );
        assert_ne!(part.checksum(), s.checksum());
        assert_eq!(
            MappingIris::new("crm").keyed_row(
                "t 1",
                ("sheet", "Sheet/1".into()),
                "00123"
            ),
            ResourceName(
                "mapping/crm/table/t+1/sheet/Sheet%2F1/key/00123".into()
            )
            .iri()
        );
        assert_eq!(
            MappingIris::new("crm").resource("region", "Europe"),
            ResourceName("mapping/crm/resource/region/Europe".into()).iri()
        );
        assert_eq!(name.uuid().get_version_num(), 8);
    }
}
