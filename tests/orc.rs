//! ORC files keep their schema types; an ORC null is a NullValue. The
//! fixture is written by pyarrow (`fixtures/arrow/generate.py`).

#![cfg(feature = "standalone")]

mod support;

use {
    oxrdf::{Dataset, NamedNodeRef, TermRef},
    oxrdfio::{RdfFormat, RdfParser},
    triplify::{
        Triplify,
        vocab::{raw, rdf, rdfs, xsd},
        writer::Output,
    },
};

const FIXTURE: &[u8] = include_bytes!("fixtures/arrow/orders.orc");

async fn capture() -> Dataset {
    let input = tempfile::tempdir().unwrap();
    support::write(input.path().join("orders.orc"), FIXTURE).await;
    let out_dir = tempfile::tempdir().unwrap();
    let out = out_dir.path().join("raw.nq");
    let summary = Triplify::new(
        vec![input.path().to_owned()],
        Output::file(out.clone(), false).unwrap(),
    )
    .run()
    .await
    .unwrap();
    assert_eq!((summary.sources, summary.failed), (1, 0));
    RdfParser::from_format(RdfFormat::NQuads)
        .for_slice(&support::read(&out).await)
        .collect::<Result<_, _>>()
        .unwrap()
}

fn literals(ds: &Dataset, p: NamedNodeRef<'_>) -> Vec<(String, String)> {
    let mut v: Vec<_> = ds
        .iter()
        .filter(|q| q.predicate == p)
        .filter_map(|q| {
            match q.object {
                TermRef::Literal(l) => {
                    Some((
                        l.value().to_owned(),
                        l.datatype().as_str().to_owned(),
                    ))
                },
                _ => None,
            }
        })
        .collect();
    v.sort();
    v.dedup();
    v
}

#[tokio::test]
async fn orc_values_keep_schema_types() {
    let ds = capture().await;
    let typed = |o: NamedNodeRef<'_>| {
        ds.iter()
            .filter(|q| q.predicate == rdf::TYPE && q.object == o.into())
            .count()
    };
    assert_eq!(typed(raw::ORC_FILE), 1);
    assert_eq!(typed(raw::VIEW), 1);
    assert_eq!(typed(raw::COLUMN), 14);
    assert_eq!(typed(raw::ROW), 3);
    assert_eq!(
        typed(raw::NULL_VALUE),
        0,
        "`name` is null in row 2"
    );
    // `tags` (a list) and `address` (a struct) are composite in every row;
    // their members, two tags and one city, are ordinary values.
    assert_eq!(typed(raw::LIST_VALUE), 3);
    assert_eq!(typed(raw::STRUCT_VALUE), 3);
    assert_eq!(typed(raw::VALUE), 14 * 3 - 1 - 2 * 3 + 3 * 3);

    let headers: Vec<String> = literals(&ds, rdfs::LABEL)
        .into_iter()
        .map(|(v, _)| v)
        .collect();
    assert_eq!(headers, [
        "active", "address", "at", "blob", "count", "day", "id", "local_at",
        "name", "price", "ratio", "score", "small", "tags"
    ]);

    let values = literals(&ds, raw::LITERAL_VALUE);
    let has = |v: &str, t: NamedNodeRef<'_>| {
        assert!(
            values.contains(&(v.into(), t.as_str().into())),
            "{v}^^{t} in {values:#?}"
        );
    };
    has("00123", xsd::STRING); // string, never reinterpreted
    has("1", xsd::INTEGER); // bigint
    has("30", xsd::INTEGER); // int
    has("-2", xsd::INTEGER); // tinyint
    has("12.50", xsd::DECIMAL); // decimal(10, 2)
    has("-0.05", xsd::DECIMAL);
    has("2.25", xsd::DOUBLE); // double
    has("0.5", xsd::DOUBLE); // float
    has("true", xsd::BOOLEAN);
    has("2026-11-18", xsd::DATE); // date
    has("2025-11-18T09:30:00", xsd::DATE_TIME); // timestamp: wall clock
    has("2025-11-18T00:00:00Z", xsd::DATE_TIME); // with local time zone: UTC
    has("00FF", xsd::HEX_BINARY); // binary
    // Nested values keep their structure: members with their own types.
    has("a", xsd::STRING);
    has("b", xsd::STRING);
    has("Ghent", xsd::STRING);
    let keys: Vec<String> = literals(&ds, raw::MEMBER_KEY)
        .into_iter()
        .map(|(v, _)| v)
        .collect();
    assert_eq!(keys, ["city"]);
}
