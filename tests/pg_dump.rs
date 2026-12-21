//! A real `pg_dump` (PostgreSQL 17) is one source with a view per table.

mod support;

use {
    oxrdf::{Dataset, Literal, TermRef},
    oxrdfio::{RdfFormat, RdfParser},
    std::path::Path,
    triplify::{
        Triplify,
        checksum::ChecksumMode,
        vocab::{raw, rdf, rdfs, xsd},
        writer::Output,
    },
};

async fn capture(input: &Path) -> Dataset {
    let out = tempfile::tempdir().unwrap();
    let file = out.path().join("raw.nq");
    let summary = Triplify::new(
        vec![input.to_owned()],
        Output::file(file.clone(), false)
            .unwrap()
            .with_checksum(ChecksumMode::None),
    )
    .run()
    .await
    .unwrap();
    assert_eq!(
        (summary.sources, summary.failed),
        (1, 0),
        "the migration .sql is skipped"
    );
    RdfParser::from_format(RdfFormat::NQuads)
        .for_slice(&support::read(&file).await)
        .collect::<Result<_, _>>()
        .unwrap()
}

fn has(ds: &Dataset, p: oxrdf::NamedNodeRef<'_>, o: TermRef<'_>) -> bool {
    ds.iter().any(|q| q.predicate == p && q.object == o)
}

#[tokio::test]
async fn tables_become_views_with_their_declared_types() {
    let ds = capture(Path::new("tests/fixtures/pg_dump")).await;
    assert!(has(
        &ds,
        rdf::TYPE,
        raw::POSTGRES_DUMP_FILE.into()
    ));
    for label in ["public.items", "public.My Schema Table", "Mixed Case"] {
        assert!(
            has(
                &ds,
                rdfs::LABEL,
                Literal::new_simple_literal(label).as_ref().into()
            ),
            "{label}"
        );
    }
    assert!(has(
        &ds,
        raw::SOURCE_TYPE,
        Literal::new_simple_literal("timestamp(3) without time zone")
            .as_ref()
            .into()
    ));
    for (value, datatype) in [
        ("1", xsd::INTEGER),
        ("10.50", xsd::DECIMAL),
        ("1500", xsd::DOUBLE),
        ("true", xsd::BOOLEAN),
        ("2026-12-07", xsd::DATE),
        ("2026-12-07T09:30:00.125", xsd::DATE_TIME),
        ("2026-12-07T08:30:00Z", xsd::DATE_TIME),
        ("09:30:00", xsd::TIME),
        ("0AFF", xsd::HEX_BINARY),
    ] {
        let lit = Literal::new_typed_literal(value, datatype);
        assert!(
            has(&ds, raw::LITERAL_VALUE, lit.as_ref().into()),
            "{lit}"
        );
    }
    for text in ["infinity", "{a,b}", "tab\there, line\nbreak, back\\slash"] {
        assert!(
            has(
                &ds,
                raw::LITERAL_VALUE,
                Literal::new_simple_literal(text).as_ref().into()
            ),
            "{text:?}"
        );
    }
    let nulls = ds
        .iter()
        .filter(|q| {
            q.predicate == rdf::TYPE && q.object == raw::NULL_VALUE.into()
        })
        .count();
    assert_eq!(
        nulls, 0,
        "\\N is the format's null, absent by default"
    );
}
