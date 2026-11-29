//! Capture metadata from caller-selected delimited sources.

use {
    oxrdf::{Dataset, NamedNode, TermRef},
    triplify::{
        metadata::{DelimitedFormat, DelimitedSource},
        vocab::{dcat, raw, rdf, rdfs, spdx},
    },
};

#[tokio::test]
async fn capture_preserves_columns_and_source_locations_without_values() {
    let bytes = b"\xEF\xBB\xBFid,\"quoted, header\",\n1,private value,3\n";
    let mut dataset = Dataset::new();
    for name in ["one", "two"] {
        let location =
            NamedNode::new(format!("https://example.org/{name}/data.csv"))
                .unwrap();
        let graph = NamedNode::new(format!("urn:example:{name}")).unwrap();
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
        assert!(quads.iter().all(|q| q.graph_name == graph.as_ref().into()));
        let local: Dataset = quads.into_iter().collect();
        assert!(local.iter().any(|q| {
            q.predicate == dcat::DOWNLOAD_URL &&
                q.object == location.as_ref().into()
        }));
        assert!(local.iter().any(|q| q.predicate == spdx::CHECKSUM_VALUE));
        assert_eq!(
            local
                .iter()
                .filter(|q| {
                    q.predicate == rdf::TYPE && q.object == raw::COLUMN.into()
                })
                .count(),
            3
        );
        assert!(local.iter().any(|q| {
            q.predicate == rdfs::LABEL
                && matches!(q.object, TermRef::Literal(v) if v.value() == "quoted, header")
        }));
        assert!(local.iter().all(|q| {
            q.predicate != raw::LITERAL_VALUE
                && q.object != raw::ROW.into()
                && q.object != raw::VALUE.into()
                && !matches!(q.object, TermRef::Literal(v) if v.value() == "private value")
        }));
        dataset.extend(local.iter());
    }
    assert_eq!(
        dataset
            .iter()
            .filter(|q| q.predicate == dcat::DOWNLOAD_URL)
            .count(),
        2
    );
}

#[tokio::test]
async fn a_truncated_source_emits_nothing() {
    let bytes = b"id\n1\n";
    let graph = NamedNode::new("urn:example:graph").unwrap();
    let (send, receive) = flume::bounded(1);
    let err = DelimitedSource::new(
        DelimitedFormat::Csv,
        NamedNode::new("https://example.org/data.csv").unwrap(),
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
    let graph = NamedNode::new("urn:example:graph").unwrap();
    let (send, receive) = flume::bounded(1);
    let err = DelimitedSource::new(
        DelimitedFormat::Tsv,
        NamedNode::new("https://example.org/data.tsv").unwrap(),
        "data.tsv".into(),
        bytes.len() as u64,
    )
    .capture(&bytes[..], graph, send)
    .await
    .unwrap_err();
    assert!(err.to_string().contains("header"));
    assert!(receive.is_empty());
}
