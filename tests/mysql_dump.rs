//! Real `mysqldump` (MySQL 8.4) and `mariadb-dump` (MariaDB 11.8) files are
//! sources with a view per table.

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
        "{} is one source",
        input.display()
    );
    RdfParser::from_format(RdfFormat::NQuads)
        .for_slice(&support::read(&file).await)
        .collect::<Result<_, _>>()
        .unwrap()
}

fn has(ds: &Dataset, p: oxrdf::NamedNodeRef<'_>, o: TermRef<'_>) -> bool {
    ds.iter().any(|q| q.predicate == p && q.object == o)
}

fn count(ds: &Dataset, p: oxrdf::NamedNodeRef<'_>, o: TermRef<'_>) -> usize {
    ds.iter()
        .filter(|q| q.predicate == p && q.object == o)
        .count()
}

fn text(s: &str) -> Literal { Literal::new_simple_literal(s) }

fn typed(s: &str, t: oxrdf::NamedNodeRef<'_>) -> Literal {
    Literal::new_typed_literal(s, t)
}

/// What every dump of the fixture database holds, whatever the dump tool.
fn assert_people(ds: &Dataset) {
    assert!(has(ds, rdf::TYPE, raw::MYSQL_DUMP_FILE.into()));
    assert_eq!(
        count(ds, rdf::TYPE, raw::VIEW.into()),
        2,
        "empty_t has no rows"
    );
    for label in ["people", "Odd Name"] {
        assert!(
            has(ds, rdfs::LABEL, text(label).as_ref().into()),
            "{label}"
        );
    }
    assert!(has(
        ds,
        raw::SOURCE_TYPE,
        text("enum('happy','sad')").as_ref().into()
    ));
    for lit in [
        typed("-5", xsd::INTEGER),
        typed("10.50", xsd::DECIMAL),
        typed("-0.01", xsd::DECIMAL),
        typed("1.5", xsd::DOUBLE),
        typed("2026-12-07", xsd::DATE),
        typed("2026-12-07T09:30:00.123", xsd::DATE_TIME),
        typed("2026-12-07T08:30:00Z", xsd::DATE_TIME),
        typed("12:34:56", xsd::TIME),
        typed("00FF0A27", xsd::HEX_BINARY),
        typed("61620063", xsd::HEX_BINARY),
        typed("AA", xsd::HEX_BINARY),
        text("O'Brien \\ back"),
        text("\"quoted\" `tick` ;),("),
        text("line1\nline2\ttab\r\u{1a} end"),
        text("Ünïcödé 日本 😀"),
        text("0000-00-00"),
        text("2026-02-00"),
        text("-838:59:59"),
        text("a,c"),
    ] {
        assert!(
            has(ds, raw::LITERAL_VALUE, lit.as_ref().into()),
            "{lit}"
        );
    }
    assert_eq!(
        count(ds, rdf::TYPE, raw::NULL_VALUE.into()),
        0,
        "SQL NULLs"
    );
}

#[tokio::test]
async fn mysqldump_tables_become_views_with_their_declared_types() {
    let ds = capture(Path::new("tests/fixtures/mysql_dump/mysql")).await;
    assert_people(&ds);
    assert!(has(
        &ds,
        raw::SOURCE_TYPE,
        text("int unsigned").as_ref().into()
    ));
}

#[tokio::test]
async fn mariadb_dump_tables_become_views_with_their_declared_types() {
    let ds = capture(Path::new("tests/fixtures/mysql_dump/mariadb")).await;
    assert_people(&ds);
    assert!(has(
        &ds,
        raw::SOURCE_TYPE,
        text("int(10) unsigned").as_ref().into()
    ));
}

#[tokio::test]
async fn complete_inserts_with_hex_blobs_append_to_one_view() {
    let ds = capture(Path::new(
        "tests/fixtures/mysql_dump/complete_insert",
    ))
    .await;
    assert_eq!(count(&ds, rdf::TYPE, raw::VIEW.into()), 1);
    assert_eq!(count(&ds, rdf::TYPE, raw::ROW.into()), 3);
    assert!(has(
        &ds,
        raw::LITERAL_VALUE,
        typed("00FF0A27", xsd::HEX_BINARY).as_ref().into()
    ));
}
