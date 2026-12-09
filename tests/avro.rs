//! Avro object container files keep their schema types: primitive and
//! logical types become XSD literals, a union's null branch is a NullValue.
//! The fixture is written by fastavro (`fixtures/arrow/generate.py`).

#![cfg(feature = "standalone")]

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
    std::fs::write(input.path().join("orders.avro"), FIXTURE).unwrap();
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
        .for_slice(&std::fs::read(&out).unwrap())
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
    assert_eq!(typed(raw::NULL_VALUE), 2);
    assert_eq!(typed(raw::VALUE), 19 * 3 - 2);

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
    // Nested values are display text until the raw model supports nesting.
    has("[a, b]", xsd::STRING);
    has("{city: Ghent}", xsd::STRING);
}
