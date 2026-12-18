//! JSON and JSON Lines: one view per file; top-level keys are columns in
//! order of first appearance, values keep JSON's types, and arrays and
//! objects are composite values.

use {
    oxrdf::{Dataset, Literal, NamedNodeRef, TermRef},
    oxrdfio::{RdfFormat, RdfParser},
    triplify::{
        Triplify,
        checksum::ChecksumMode,
        vocab::{raw, rdf, rdfs},
        writer::Output,
    },
};

/// Capture one file; `None` when the source failed.
async fn capture(name: &str, content: &[u8]) -> Option<Dataset> {
    let input = tempfile::tempdir().unwrap();
    std::fs::write(input.path().join(name), content).unwrap();
    let out = tempfile::tempdir().unwrap();
    let file = out.path().join("raw.nq");
    let summary = Triplify::new(
        vec![input.path().to_owned()],
        Output::file(file.clone(), false)
            .unwrap()
            .with_checksum(ChecksumMode::None),
    )
    .run()
    .await
    .unwrap();
    assert_eq!(summary.sources + summary.failed, 1);
    if summary.failed > 0 {
        return None;
    }
    Some(
        RdfParser::from_format(RdfFormat::NQuads)
            .for_slice(&std::fs::read(&file).unwrap())
            .collect::<Result<_, _>>()
            .unwrap(),
    )
}

fn typed(ds: &Dataset, class: NamedNodeRef<'_>) -> usize {
    ds.iter()
        .filter(|q| q.predicate == rdf::TYPE && q.object == class.into())
        .count()
}

fn objects(ds: &Dataset, p: NamedNodeRef<'_>) -> Vec<String> {
    let mut v: Vec<String> = ds
        .iter()
        .filter(|q| q.predicate == p)
        .map(|q| {
            match q.object {
                TermRef::Literal(l) => {
                    format!(
                        "{}^^{}",
                        l.value(),
                        l.datatype().as_str().rsplit('#').next().unwrap()
                    )
                },
                o => o.to_string(),
            }
        })
        .collect();
    v.sort();
    v
}

/// The `rdfs:label` of every column, by column number.
fn column_labels(ds: &Dataset) -> Vec<(i64, String)> {
    let mut v: Vec<(i64, String)> = ds
        .iter()
        .filter(|q| q.predicate == rdf::TYPE && q.object == raw::COLUMN.into())
        .map(|q| {
            let of = |p: NamedNodeRef<'_>| {
                ds.iter()
                    .find(|x| x.subject == q.subject && x.predicate == p)
                    .map(|x| {
                        match x.object {
                            TermRef::Literal(l) => l.value().to_owned(),
                            o => o.to_string(),
                        }
                    })
                    .unwrap()
            };
            (
                of(raw::COLUMN_NUMBER).parse().unwrap(),
                of(rdfs::LABEL),
            )
        })
        .collect();
    v.sort();
    v
}

const LINES: &str = r#"{"id": 1, "name": "Ann", "score": 1.50, "tags": ["a", "b"]}

{"id": 2, "active": true, "address": {"city": "Oslo", "zip": null}, "big": 12345678901234567890}
{"id": 3, "name": null, "e": 2.5e3, "tags": []}
"#;

#[tokio::test]
async fn json_lines_keys_become_columns_in_order_of_first_appearance() {
    let ds = capture("people.jsonl", LINES.as_bytes()).await.unwrap();
    assert_eq!(column_labels(&ds), [
        (1, "id".to_owned()),
        (2, "name".to_owned()),
        (3, "score".to_owned()),
        (4, "tags".to_owned()),
        (5, "active".to_owned()),
        (6, "address".to_owned()),
        (7, "big".to_owned()),
        (8, "e".to_owned()),
    ]);
    assert_eq!(
        typed(&ds, raw::ROW),
        3,
        "the blank line is no row"
    );
    // Values keep JSON's types; the source's lexical forms are kept.
    let values = objects(&ds, raw::LITERAL_VALUE);
    for v in [
        "1^^integer",
        "Ann^^string",
        "1.50^^decimal",
        "true^^boolean",
        "12345678901234567890^^decimal",
        "2500^^double",
        "Oslo^^string",
    ] {
        assert!(
            values.contains(&v.to_owned()),
            "{v} in {values:?}"
        );
    }
    // Two lists (one empty) and one struct; explicit nulls are NullValues
    // (the top-level `name` and the member `zip`).
    assert_eq!(typed(&ds, raw::LIST_VALUE), 2);
    assert_eq!(typed(&ds, raw::STRUCT_VALUE), 1);
    // Nulls are absent by default (--keep-nulls captures them).
    assert_eq!(typed(&ds, raw::NULL_VALUE), 0);
    // `"zip": null` is an absent member, like a null cell.
    assert_eq!(objects(&ds, raw::MEMBER_KEY), ["city^^string"]);
    assert_eq!(objects(&ds, raw::MEMBER_INDEX), [
        "0^^nonNegativeInteger",
        "1^^nonNegativeInteger"
    ]);
    // A key a row does not have, or a null one (row 3's `name`), is no
    // value: 4 + 4 + 3 top-level values.
    assert_eq!(
        ds.iter()
            .filter(|q| q.predicate == raw::FOR_COLUMN)
            .filter(|q| {
                !ds.iter().any(|x| {
                    x.subject == q.subject && x.predicate == raw::IS_MEMBER_OF
                })
            })
            .count(),
        11
    );
    assert!(
        ds.iter().any(|q| {
            q.predicate == rdf::TYPE && q.object == raw::FILE.into()
        })
    );
}

#[tokio::test]
async fn json_array_of_objects_is_one_row_per_element() {
    let ds = capture("a.json", br#"[{"a": 1}, {"b": "x", "a": 2}]"#)
        .await
        .unwrap();
    assert_eq!(column_labels(&ds), [
        (1, "a".to_owned()),
        (2, "b".to_owned())
    ]);
    assert_eq!(typed(&ds, raw::ROW), 2);
}

#[tokio::test]
async fn json_object_is_one_row() {
    let ds = capture("o.json", br#"{"k": {"n": [1, {"m": false}]}}"#)
        .await
        .unwrap();
    assert_eq!(column_labels(&ds), [(1, "k".to_owned())]);
    assert_eq!(typed(&ds, raw::ROW), 1);
    assert_eq!(typed(&ds, raw::STRUCT_VALUE), 2);
    assert_eq!(typed(&ds, raw::LIST_VALUE), 1);
}

#[tokio::test]
async fn other_json_is_one_value() {
    let ds = capture("s.json", b"[1, 2, 3]").await.unwrap();
    assert_eq!(column_labels(&ds), [(1, "value".to_owned())]);
    assert_eq!(typed(&ds, raw::ROW), 1);
    assert_eq!(typed(&ds, raw::LIST_VALUE), 1);
    let ds = capture("n.json", b" \"hi\" ").await.unwrap();
    assert!(ds.iter().any(|q| {
        q.object == Literal::new_simple_literal("hi").as_ref().into()
    }));
}

#[tokio::test]
async fn invalid_json_fails_the_source() {
    for (name, content) in [
        ("utf8.jsonl", &b"{\"a\": \"caf\xE9\"}\n"[..]),
        ("utf8.json", &b"{\"a\": \"caf\xE9\"}"[..]),
        ("dup.jsonl", &b"{\"a\": 1, \"a\": 2}\n"[..]),
        (
            "dup.json",
            &b"[{\"a\": {\"b\": 1, \"b\": 1}}]"[..],
        ),
        ("array.jsonl", &b"{\"a\": 1}\n[1, 2]\n"[..]),
        ("scalar.jsonl", &b"42\n"[..]),
        ("mixed.json", &b"[{\"a\": 1}, 2]"[..]),
        ("trailing.json", &b"{} {}"[..]),
    ] {
        assert!(capture(name, content).await.is_none(), "{name}");
    }
}

#[tokio::test]
async fn gzip_compressed_json_lines_are_read_as_stored() {
    use std::io::Write as _;
    let mut gz = flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::default(),
    );
    gz.write_all(b"{\"id\": 1, \"name\": \"Acme\"}\n{\"id\": 2}\n")
        .unwrap();
    let ds = capture("orders.jsonl.gz", &gz.finish().unwrap())
        .await
        .expect("captured");
    let values = objects(&ds, triplify::vocab::raw::LITERAL_VALUE);
    for v in ["1^^integer", "2^^integer", "Acme^^string"] {
        assert!(
            values.contains(&v.to_owned()),
            "{v} in {values:?}"
        );
    }
    assert!(
        objects(&ds, triplify::vocab::dcat::COMPRESS_FORMAT)
            .iter()
            .any(|f| f.contains("application/gzip")),
        "recorded as gzip-compressed"
    );
}

#[tokio::test]
async fn keep_nulls_captures_nulls_empty_text_and_markers() {
    let input = tempfile::tempdir().unwrap();
    std::fs::write(
        input.path().join("t.jsonl"),
        "{\"a\": null, \"b\": \"\", \"c\": \"NULL\", \"d\": [1, null]}\n",
    )
    .unwrap();
    let out = tempfile::tempdir().unwrap();
    let file = out.path().join("raw.nq");
    Triplify::new(
        vec![input.path().to_owned()],
        Output::file(file.clone(), false)
            .unwrap()
            .with_checksum(ChecksumMode::None),
    )
    .with_null_markers(triplify::null::NullMarkers::keep_all())
    .run()
    .await
    .unwrap();
    let ds: Dataset = RdfParser::from_format(RdfFormat::NQuads)
        .for_slice(&std::fs::read(&file).unwrap())
        .collect::<Result<_, _>>()
        .unwrap();
    // `a` and the list's second member are nulls; "" and "NULL" are text.
    assert_eq!(typed(&ds, raw::NULL_VALUE), 2);
    let values = objects(&ds, raw::LITERAL_VALUE);
    for v in ["^^string", "NULL^^string", "1^^integer"] {
        assert!(
            values.contains(&v.to_owned()),
            "{v} in {values:?}"
        );
    }
}

#[tokio::test]
async fn by_default_nulls_empty_text_and_markers_are_absent() {
    let ds = capture(
        "t.jsonl",
        b"{\"a\": null, \"b\": \"\", \"c\": \"NULL\", \"d\": [1, null, 3]}\n",
    )
    .await
    .unwrap();
    assert_eq!(typed(&ds, raw::NULL_VALUE), 0);
    assert_eq!(objects(&ds, raw::LITERAL_VALUE), [
        "1^^integer",
        "3^^integer"
    ]);
    // The remaining list members keep their source positions.
    assert_eq!(objects(&ds, raw::MEMBER_INDEX), [
        "0^^nonNegativeInteger",
        "2^^nonNegativeInteger"
    ]);
}
