//! `--mapping`: keyed row IRIs, prefix stripping and the mapped graph.

mod support;

use {
    oxrdf::{Dataset, Literal, NamedNode, NamedNodeRef, QuadRef, TermRef},
    oxrdfio::{RdfFormat, RdfParser},
    std::path::Path,
    support::vocab::{prov, raw, rdfs},
    triplify::{
        Summary,
        Triplify,
        checksum::ChecksumMode,
        mapping::Mapping,
        writer::Output,
    },
};

const NS: &str = "https://example.org/crm/";

async fn run(input: &Path, mapping: &str) -> (Summary, Dataset) {
    let out = tempfile::tempdir().unwrap();
    let file = out.path().join("raw.nq");
    let summary = Triplify::new(
        vec![input.to_owned()],
        Output::file(file.clone(), false)
            .unwrap()
            .with_checksum(ChecksumMode::None),
    )
    .with_mapping(Some(Mapping::parse(mapping).unwrap()))
    .run()
    .await
    .unwrap();
    let ds = RdfParser::from_format(RdfFormat::NQuads)
        .for_slice(
            &async_fs_io::read_bounded(&file, 1 << 30)
                .await
                .unwrap_or_default(),
        )
        .collect::<Result<_, _>>()
        .unwrap();
    (summary, ds)
}

fn text(t: TermRef<'_>) -> String {
    match t {
        TermRef::Literal(l) => l.value().to_owned(),
        other => panic!("{other} is not a literal"),
    }
}

/// The row with `raw:rowKey key`, and its `raw:viewRowNumber`.
fn keyed_rows(ds: &Dataset, key: &str) -> Vec<(String, String)> {
    let key = Literal::new_simple_literal(key);
    ds.iter()
        .filter(|q| {
            q.predicate == raw::ROW_KEY && q.object == key.as_ref().into()
        })
        .map(|q| {
            let row = q.subject.to_string();
            let n = ds
                .iter()
                .find(|r| {
                    r.subject == q.subject &&
                        r.predicate == raw::VIEW_ROW_NUMBER
                })
                .map(|r| text(r.object))
                .unwrap();
            (row, n)
        })
        .collect()
}

fn objects<'a>(
    ds: &'a Dataset,
    p: NamedNodeRef<'a>,
) -> impl Iterator<Item = QuadRef<'a>> + 'a {
    ds.iter().filter(move |q| q.predicate == p)
}

const KEYED: &str = r#"
source = "crm"
[[table]]
id = "customers"
file = "*.csv"
key = { column = "Code" }
"#;

#[tokio::test]
async fn a_key_mints_the_same_row_iri_after_reordering_and_edits() {
    let a = tempfile::tempdir().unwrap();
    support::write(
        a.path().join("c.csv"),
        "Code,Name\n00123,Acme\n123,Bolt\n",
    )
    .await;
    let b = tempfile::tempdir().unwrap();
    support::write(
        b.path().join("c.csv"),
        "Code,Name\n456,New\n123,Bolt Ltd\n00123,Acme\n",
    )
    .await;
    let (sa, da) = run(a.path(), KEYED).await;
    let (sb, db) = run(b.path(), KEYED).await;
    assert_eq!((sa.failed, sb.failed), (0, 0));
    let ra = keyed_rows(&da, "00123");
    let rb = keyed_rows(&db, "00123");
    assert_eq!(ra.len(), 1);
    assert_eq!(rb.len(), 1);
    assert_eq!(ra[0].0, rb[0].0, "same key, same row IRI");
    assert_eq!((ra[0].1.as_str(), rb[0].1.as_str()), ("0", "2"));
    // Leading zeros are kept: "00123" and "123" are different rows.
    assert_ne!(ra[0].0, keyed_rows(&da, "123")[0].0);
    // The captured values still point at the keyed row.
    let row = NamedNode::new(ra[0].0.trim_matches(['<', '>'])).unwrap();
    assert_eq!(
        objects(&da, raw::VALUE_OF)
            .filter(|q| q.object == row.as_ref().into())
            .count(),
        2
    );
}

#[tokio::test]
async fn duplicate_and_blank_keys_fail_the_source() {
    for body in [
        "Code,Name\n1,a\n2,b\n1,c\n",
        "Code,Name\n1,a\n,b\n",
        "Code,Name\n1,a\nNULL,b\n",
    ] {
        let d = tempfile::tempdir().unwrap();
        support::write(d.path().join("c.csv"), body).await;
        let (s, _) = run(d.path(), KEYED).await;
        assert_eq!(s.failed, 1, "{body:?}");
    }
}

#[tokio::test]
async fn identical_keys_on_separate_sheets_do_not_collide() {
    let d = tempfile::tempdir().unwrap();
    let mut wb = rust_xlsxwriter::Workbook::new();
    for name in ["North", "South"] {
        let ws = wb.add_worksheet().set_name(name).unwrap();
        ws.write_string(0, 0, "ID").unwrap();
        ws.write_string(1, 0, "7").unwrap();
    }
    wb.save(d.path().join("regions.xlsx")).unwrap();
    let one_rule = r#"
source = "crm"
[[table]]
id = "regions"
file = "regions.xlsx"
key = { column = "ID" }
"#;
    let two_rules = r#"
source = "crm"
[[table]]
id = "north"
file = "regions.xlsx"
sheet = "North"
key = { column = 1 }
[[table]]
id = "south"
file = "regions.xlsx"
sheet = "South"
key = { column = 1 }
"#;
    for mapping in [one_rule, two_rules] {
        let (s, ds) = run(d.path(), mapping).await;
        assert_eq!(s.failed, 0);
        let rows = keyed_rows(&ds, "7");
        assert_eq!(rows.len(), 2);
        assert_ne!(rows[0].0, rows[1].0);
    }
}

#[tokio::test]
async fn prefixes_are_stripped_into_normalized_values_only() {
    let d = tempfile::tempdir().unwrap();
    let mut wb = rust_xlsxwriter::Workbook::new();
    let ws = wb.add_worksheet().set_name("Org").unwrap();
    ws.write_string(0, 0, "Unit").unwrap();
    for (r, v) in ["Company/Europe/Sales", "Company/Asia", "Other/Company/x"]
        .iter()
        .enumerate()
    {
        ws.write_string(r as u32 + 1, 0, *v).unwrap();
    }
    ws.write_number(4, 0, 42).unwrap();
    wb.save(d.path().join("org.xlsx")).unwrap();
    let (s, ds) = run(
        d.path(),
        r#"
source = "crm"
[[table]]
id = "org"
file = "*.xlsx"
[[table.strip]]
column = "Unit"
prefixes = ["Company/", "Company/Europe/"]
"#,
    )
    .await;
    assert_eq!(s.failed, 0);
    let mut normalized: Vec<(String, String)> =
        objects(&ds, raw::NORMALIZED_VALUE)
            .map(|q| {
                let captured = ds
                    .iter()
                    .find(|r| {
                        r.subject == q.subject &&
                            r.predicate == raw::LITERAL_VALUE
                    })
                    .map(|r| text(r.object))
                    .unwrap();
                (captured, text(q.object))
            })
            .collect();
    normalized.sort();
    assert_eq!(normalized, vec![
        ("Company/Asia".into(), "Asia".into()),
        ("Company/Europe/Sales".into(), "Sales".into()),
    ]);
    // Captured literals are untouched, the typed cell included.
    let mut captured: Vec<String> = objects(&ds, raw::LITERAL_VALUE)
        .map(|q| text(q.object))
        .collect();
    captured.sort();
    assert_eq!(captured, [
        "42",
        "Company/Asia",
        "Company/Europe/Sales",
        "Other/Company/x"
    ]);
}

const MAPPED: &str = r#"
source = "crm"
namespace = "https://example.org/crm/"
[[table]]
id = "customers"
file = "*.csv"
key = { column = "Code" }
[[table.strip]]
column = "Region"
prefixes = ["Company/", "Company/Europe/"]
[[table.column]]
column = "Name"
[[table.column]]
column = "Region"
resource = true
"#;

#[tokio::test]
async fn keyed_rows_stripped_text_and_resources_combine() {
    let d = tempfile::tempdir().unwrap();
    support::write(
        d.path().join("c.csv"),
        "Code,Name,Region\n00123,Acme,Company/Europe/Benelux\n00456,Bolt,\
         Company/Europe/Benelux\n00789,Cog,Company/Asia\n",
    )
    .await;
    let (s, ds) = run(d.path(), MAPPED).await;
    assert_eq!(s.failed, 0);
    let name = NamedNode::new(format!("{NS}name")).unwrap();
    let region = NamedNode::new(format!("{NS}region")).unwrap();
    let acme = keyed_rows(&ds, "00123")[0].0.clone();
    let bolt = keyed_rows(&ds, "00456")[0].0.clone();
    // Literal triples about the keyed row.
    let names: Vec<String> = ds
        .iter()
        .filter(|q| q.predicate == name.as_ref())
        .filter(|q| q.subject.to_string() == acme)
        .map(|q| text(q.object))
        .collect();
    assert_eq!(names, ["Acme"]);
    // One resource for a repeated (normalized) value, labelled once.
    let region_of = |row: &str| {
        ds.iter()
            .find(|q| {
                q.predicate == region.as_ref() && q.subject.to_string() == row
            })
            .map(|q| q.object.to_string())
            .unwrap()
    };
    assert_eq!(region_of(&acme), region_of(&bolt));
    let labels: Vec<String> = objects(&ds, rdfs::LABEL)
        .filter(|q| q.subject.to_string() == region_of(&acme))
        .map(|q| text(q.object))
        .collect();
    assert_eq!(labels, ["Benelux"]);
    // Linked back: the resource to each raw value, the predicate to its column.
    assert_eq!(
        objects(&ds, prov::WAS_DERIVED_FROM)
            .filter(|q| q.subject.to_string() == region_of(&acme))
            .count(),
        2
    );
    assert!(
        objects(&ds, prov::WAS_DERIVED_FROM)
            .any(|q| q.subject == name.as_ref().into())
    );
    // Mapped triples live in their own graph; raw capture is unchanged.
    let mapped_graph = ds
        .iter()
        .find(|q| q.predicate == name.as_ref())
        .map(|q| q.graph_name.to_string())
        .unwrap();
    let raw_graph = ds
        .iter()
        .find(|q| q.predicate == raw::ROW_KEY)
        .map(|q| q.graph_name.to_string())
        .unwrap();
    assert_ne!(mapped_graph, raw_graph);
    assert_eq!(objects(&ds, raw::LITERAL_VALUE).count(), 9);
}

#[tokio::test]
async fn colliding_header_predicates_fail_the_source() {
    let d = tempfile::tempdir().unwrap();
    support::write(
        d.path().join("c.csv"),
        "Customer ID,customer-id\n1,2\n",
    )
    .await;
    let (s, _) = run(
        d.path(),
        r#"
source = "crm"
namespace = "https://example.org/crm/"
[[table]]
id = "c"
file = "*.csv"
[[table.column]]
column = "Customer ID"
[[table.column]]
column = "customer-id"
"#,
    )
    .await;
    assert_eq!(s.failed, 1);
}

#[tokio::test]
async fn sources_without_a_matching_rule_are_captured_as_before() {
    let d = tempfile::tempdir().unwrap();
    support::write(d.path().join("other.tsv"), "Code\n1\n").await;
    let (s, ds) = run(d.path(), KEYED).await;
    assert_eq!((s.sources, s.failed), (1, 0));
    assert_eq!(objects(&ds, raw::ROW_KEY).count(), 0);
    let graphs: std::collections::BTreeSet<String> =
        ds.iter().map(|q| q.graph_name.to_string()).collect();
    assert_eq!(graphs.len(), 2, "source graph and run graph only");
}
