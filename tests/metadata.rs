//! Capture metadata from caller-selected delimited sources.

use {
    rdf_structural_model::{GraphName, Quad, Term},
    triplify::{
        metadata::{DelimitedFormat, DelimitedSource},
        term::{Node, NodeRef},
        vocab::{dcat, raw, rdf, rdfs, spdx},
    },
};

/// Whether a quad states `object` with `predicate`.
fn states(quad: &Quad, predicate: NodeRef<'_>, object: NodeRef<'_>) -> bool {
    *quad.triple().predicate() == predicate &&
        is(quad.triple().object(), object)
}

fn is(term: &Term, node: NodeRef<'_>) -> bool {
    matches!(term, Term::Iri(iri) if *iri == node)
}

fn is_text(term: &Term, text: &str) -> bool {
    matches!(term, Term::Literal(l) if l.lexical() == text)
}

#[tokio::test]
async fn capture_preserves_columns_and_source_locations_without_values() {
    let bytes = b"\xEF\xBB\xBFid,\"quoted, header\",\n1,private value,3\n";
    for name in ["one", "two"] {
        let location =
            Node::parse(&format!("https://example.org/{name}/data.csv"))
                .unwrap();
        let graph = Node::parse(&format!("urn:example:{name}")).unwrap();
        let (send, receive) = flume::bounded(2);
        DelimitedSource::new(
            DelimitedFormat::Csv,
            location.clone(),
            "data.csv".into(),
            bytes.len() as u64,
        )
        .capture(&bytes[..], graph.clone(), send)
        .await
        .unwrap();
        let quads: Vec<_> = receive
            .into_iter()
            .flat_map(|batch| batch.into_quads(true))
            .collect();
        assert!(quads.iter().all(
            |q| matches!(q.graph(), GraphName::Iri(g) if *g == graph.as_ref())
        ));
        let downloads: Vec<_> = quads
            .iter()
            .filter(|q| *q.triple().predicate() == dcat::DOWNLOAD_URL)
            .collect();
        assert!(matches!(
            downloads[..],
            [q] if is(q.triple().object(), location.as_ref())
        ));
        assert!(
            quads
                .iter()
                .any(|q| *q.triple().predicate() == spdx::CHECKSUM_VALUE)
        );
        let columns =
            quads.iter().filter(|q| states(q, rdf::TYPE, raw::COLUMN));
        assert_eq!(columns.count(), 3);
        assert!(quads.iter().any(|q| {
            *q.triple().predicate() == rdfs::LABEL &&
                is_text(q.triple().object(), "quoted, header")
        }));
        assert!(quads.iter().all(|q| {
            let object = q.triple().object();
            *q.triple().predicate() != raw::LITERAL_VALUE &&
                !is(object, raw::ROW) &&
                !is(object, raw::VALUE) &&
                !is_text(object, "private value")
        }));
    }
}

#[tokio::test]
async fn a_truncated_source_emits_nothing() {
    let bytes = b"id\n1\n";
    let graph = Node::parse("urn:example:graph").unwrap();
    let (send, receive) = flume::bounded(1);
    let err = DelimitedSource::new(
        DelimitedFormat::Csv,
        Node::parse("https://example.org/data.csv").unwrap(),
        "data.csv".into(),
        bytes.len() as u64 + 1,
    )
    .capture(&bytes[..], graph, send)
    .await
    .unwrap_err();
    assert!(err.to_string().contains("byte length"));
    assert!(receive.is_empty());
}

#[tokio::test]
async fn an_oversize_header_emits_nothing() {
    let bytes = vec![b'x'; 2 * 1024 * 1024];
    let graph = Node::parse("urn:example:graph").unwrap();
    let (send, receive) = flume::bounded(1);
    let err = DelimitedSource::new(
        DelimitedFormat::Tsv,
        Node::parse("https://example.org/data.tsv").unwrap(),
        "data.tsv".into(),
        bytes.len() as u64,
    )
    .capture(&bytes[..], graph, send)
    .await
    .unwrap_err();
    assert!(err.to_string().contains("header"));
    assert!(receive.is_empty());
}
