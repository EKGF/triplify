//! `raw:rowDigest`: change capture between two captures of a keyed table.

mod support;

use {
    oxrdf::{Dataset, GraphName, NamedOrBlankNode, Term},
    oxrdfio::{RdfFormat, RdfParser},
    std::{collections::HashMap, path::Path},
    support::vocab::raw,
    triplify::{
        Triplify,
        checksum::ChecksumMode,
        mapping::Mapping,
        writer::Output,
    },
};

const KEYED: &str = r#"
source = "crm"
[[table]]
id = "customers"
file = "*.csv"
key = { column = "Code" }
"#;

async fn capture(csv: &str, mapping: Option<&str>) -> Dataset {
    let input = tempfile::tempdir().unwrap();
    support::write(input.path().join("c.csv"), csv).await;
    let out = tempfile::tempdir().unwrap();
    let file = out.path().join("raw.nq");
    let summary = Triplify::new(
        vec![input.path().to_owned()],
        Output::file(file.clone(), false)
            .unwrap()
            .with_checksum(ChecksumMode::None),
    )
    .with_mapping(mapping.map(|m| Mapping::parse(m).unwrap()))
    .run()
    .await
    .unwrap();
    assert_eq!(summary.failed, 0);
    parse(&file).await
}

async fn parse(file: &Path) -> Dataset {
    RdfParser::from_format(RdfFormat::NQuads)
        .for_slice(&support::read(file).await)
        .collect::<Result<_, _>>()
        .unwrap()
}

fn literal(t: &Term) -> String {
    match t {
        Term::Literal(l) => l.value().to_owned(),
        other => panic!("{other} is not a literal"),
    }
}

/// Every row of `graph` with its key (if any) and digest.
#[derive(Debug, Default)]
struct Rows(HashMap<NamedOrBlankNode, (Option<String>, String)>);

impl Rows {
    fn of(ds: &Dataset, graph: &GraphName) -> Self {
        let mut rows = Self::default();
        for q in ds.iter().filter(|q| q.graph_name == graph.as_ref()) {
            if q.predicate == raw::ROW_DIGEST {
                rows.0.entry(q.subject.into_owned()).or_default().1 =
                    literal(&q.object.into_owned());
            }
        }
        for q in ds.iter().filter(|q| q.graph_name == graph.as_ref()) {
            if q.predicate == raw::ROW_KEY {
                rows.0.get_mut(&q.subject.into_owned()).unwrap().0 =
                    Some(literal(&q.object.into_owned()));
            }
        }
        rows
    }

    fn digests(&self) -> Vec<&str> {
        self.0.values().map(|(_, d)| d.as_str()).collect()
    }
}

/// The graph holding the rows of the one source in `ds`.
fn source_graph(ds: &Dataset) -> GraphName {
    ds.iter()
        .find(|q| q.predicate == raw::ROW_DIGEST)
        .unwrap()
        .graph_name
        .into_owned()
}

/// The documented change query (docs/site/output-model.md), evaluated over
/// the union of both captures: keyed rows are matched by row IRI across the
/// two source graphs and compared by digest.
fn changes(old: &Rows, new: &Rows) -> Vec<(&'static str, String)> {
    let mut found = Vec::new();
    for (row, (key, digest)) in &new.0 {
        let key = key.clone().unwrap();
        match old.0.get(row) {
            None => found.push(("added", key)),
            Some((_, before)) if before != digest => {
                found.push(("changed", key));
            },
            Some(_) => {},
        }
    }
    for (row, (key, _)) in &old.0 {
        if !new.0.contains_key(row) {
            found.push(("removed", key.clone().unwrap()));
        }
    }
    found.sort();
    found
}

#[tokio::test]
async fn two_captures_of_a_keyed_table_show_its_changes() {
    let v1 = "Code,Name,City\nA,Ann,Oslo\nB,Bob,Rome\nC,Cid,Lima\n";
    // Reordered, CRLF line endings, different quoting; A is unchanged, B
    // changed, C removed and D added.
    let v2 = "Code,Name,City\r\nD,Dan,Kyiv\r\n\"B\",Bob,\"Roma\"\r\n\"A\",\"\
              Ann\",Oslo\r\n";
    let old = capture(v1, Some(KEYED)).await;
    let new = capture(v2, Some(KEYED)).await;
    let (g1, g2) = (source_graph(&old), source_graph(&new));
    assert_ne!(g1, g2, "each capture has its own source graph");
    let mut store = old;
    store.extend(new.iter());
    let (old, new) = (Rows::of(&store, &g1), Rows::of(&store, &g2));
    assert_eq!((old.0.len(), new.0.len()), (3, 3));
    assert_eq!(changes(&old, &new), vec![
        ("added", "D".to_owned()),
        ("changed", "B".to_owned()),
        ("removed", "C".to_owned()),
    ]);
}

#[tokio::test]
async fn every_row_has_one_lowercase_sha256() {
    let ds = capture("a,b\n1,2\n3,\n,\n", None).await;
    let rows = Rows::of(&ds, &source_graph(&ds));
    // The all-empty row has no values, but it is not a row either: the
    // reader sees no cells for it.
    assert_eq!(rows.0.len(), 2);
    for d in rows.digests() {
        assert_eq!(d.len(), 64);
        assert!(d.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
    }
}

#[tokio::test]
async fn byte_layout_does_not_change_the_digest_but_content_does() {
    let digests = async |csv: &str| {
        let ds = capture(csv, None).await;
        Rows::of(&ds, &source_graph(&ds))
            .digests()
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    let plain = digests("h1,h2\nx,y\n").await;
    assert_eq!(
        plain,
        digests("\"h1\",h2\r\n\"x\",\"y\"\r\n").await
    );
    // Header text is not row content.
    assert_eq!(plain, digests("other,names\nx,y\n").await);
    assert_ne!(plain, digests("h1,h2\nx,y \n").await);
    assert_ne!(plain, digests("h1,h2\ny,x\n").await);
    // Column number, not header text, orders the values.
    assert_ne!(plain, digests("h2,h1\ny,x\n").await);
}
