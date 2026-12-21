//! Avro object container files keep their schema types: primitive and
//! logical types become XSD literals, a union's null branch is a NullValue.
//! The fixture is written by fastavro (`fixtures/arrow/generate.py`).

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

const FIXTURE: &[u8] = include_bytes!("fixtures/arrow/orders.avro");

async fn capture() -> Dataset {
    let input = tempfile::tempdir().unwrap();
    support::write(input.path().join("orders.avro"), FIXTURE).await;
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
async fn avro_values_keep_schema_types() {
    let ds = capture().await;
    let typed = |o: NamedNodeRef<'_>| {
        ds.iter()
            .filter(|q| q.predicate == rdf::TYPE && q.object == o.into())
            .count()
    };
    assert_eq!(typed(raw::AVRO_FILE), 1);
    assert_eq!(typed(raw::VIEW), 1);
    assert_eq!(typed(raw::COLUMN), 19);
    assert_eq!(typed(raw::ROW), 3);
    // `name` is null in row 2 (["null","string"]), `either` in row 3
    // (["null","long","string"]).
    // Nulls are absent by default (--keep-nulls captures them).
    assert_eq!(typed(raw::NULL_VALUE), 0);
    // `tags` (an array) and `address` (a record) are composite in every
    // row; their members, two tags and one city, are ordinary values.
    assert_eq!(typed(raw::LIST_VALUE), 3);
    assert_eq!(typed(raw::STRUCT_VALUE), 3);
    assert_eq!(typed(raw::VALUE), 19 * 3 - 2 - 2 * 3 + 3 * 3);

    let headers: Vec<String> = literals(&ds, rdfs::LABEL)
        .into_iter()
        .map(|(v, _)| v)
        .collect();
    assert_eq!(headers, [
        "active", "address", "at_ms", "at_us", "blob", "colour", "count",
        "day", "digest", "either", "id", "local_at", "name", "price", "ratio",
        "ref", "score", "tags", "tod"
    ]);

    let values = literals(&ds, raw::LITERAL_VALUE);
    let has = |v: &str, t: NamedNodeRef<'_>| {
        assert!(
            values.contains(&(v.into(), t.as_str().into())),
            "{v}^^{t} in {values:#?}"
        );
    };
    has("00123", xsd::STRING); // text is never reinterpreted
    has("1", xsd::INTEGER); // long
    has("30", xsd::INTEGER); // int
    has("12.50", xsd::DECIMAL); // bytes, decimal(10, 2)
    has("-0.05", xsd::DECIMAL);
    has("2.25", xsd::DOUBLE); // double
    has("0.5", xsd::DOUBLE); // float
    has("true", xsd::BOOLEAN);
    has("false", xsd::BOOLEAN);
    has("2026-11-18", xsd::DATE); // date
    has("2025-11-18T00:00:00Z", xsd::DATE_TIME); // timestamp-millis/micros: UTC
    has("2025-11-18T09:30:00", xsd::DATE_TIME); // local-timestamp-micros
    has("09:30:15", xsd::TIME); // time-millis
    has("00FF", xsd::HEX_BINARY); // bytes
    has("CAFE", xsd::HEX_BINARY); // fixed(2)
    has("GREEN", xsd::STRING); // enum symbol
    has(
        "0190b0a4-7c3e-7000-8000-000000000001",
        xsd::STRING,
    ); // uuid
    has("7", xsd::INTEGER); // union branch long
    has("x", xsd::STRING); // union branch string
    // Nested values keep their structure: members with their own types.
    has("a", xsd::STRING);
    has("b", xsd::STRING);
    has("Ghent", xsd::STRING);
    let positions: Vec<String> = literals(&ds, raw::MEMBER_INDEX)
        .into_iter()
        .map(|(v, _)| v)
        .collect();
    assert_eq!(positions, ["0", "1"]);
    let keys: Vec<String> = literals(&ds, raw::MEMBER_KEY)
        .into_iter()
        .map(|(v, _)| v)
        .collect();
    assert_eq!(keys, ["city"]);
    // A member shares its composite's column.
    let member = ds
        .iter()
        .find(|q| q.predicate == raw::MEMBER_KEY)
        .unwrap()
        .subject;
    let parent = ds
        .iter()
        .find(|q| q.subject == member && q.predicate == raw::IS_MEMBER_OF)
        .map(|q| q.object)
        .unwrap();
    let column = |s: oxrdf::TermRef<'_>| {
        ds.iter()
            .find(|q| {
                oxrdf::TermRef::from(q.subject) == s &&
                    q.predicate == raw::FOR_COLUMN
            })
            .map(|q| q.object.to_string())
    };
    assert_eq!(column(member.into()), column(parent));
}
