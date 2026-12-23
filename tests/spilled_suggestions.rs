//! Suggested values that went through a temporary file come out complete
//! and at their own cells, from a reader that is an async task (CSV) and
//! from one with a thread of its own (JSON Lines).

mod support;

use {
    std::{collections::HashMap, fmt::Write as _},
    support::vocab::raw,
    triplify::{Triplify, checksum::ChecksumMode, writer::Output},
};

const ROWS: usize = 60_000;

/// Check that every value that is a number has itself as its suggestion.
async fn check(name: &str, content: &str) {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join(name);
    support::write(&input, content).await;
    let out = dir.path().join("out.nq");
    let summary = Triplify::new(
        vec![input],
        Output::file(out.clone(), false)
            .unwrap()
            .with_checksum(ChecksumMode::None),
    )
    .run()
    .await
    .unwrap();
    assert_eq!((summary.sources, summary.failed), (1, 0));
    let output = support::read_to_string(out).await;
    // The lexical forms of one predicate, by cell.
    let lexical = |predicate: oxrdf::NamedNodeRef<'_>| {
        let predicate = format!(" {predicate} ");
        output
            .lines()
            .filter_map(|line| line.split_once(&predicate))
            .map(|(cell, o)| (cell, o.split('"').nth(1).unwrap()))
            .filter(|(_, text)| !text.starts_with('x'))
            .collect::<HashMap<_, _>>()
    };
    let suggested = lexical(raw::SUGGESTED_VALUE);
    assert_eq!(suggested.len(), ROWS, "{name}");
    assert!(suggested == lexical(raw::LITERAL_VALUE), "{name}");
}

#[tokio::test]
async fn csv_and_json_lines_suggest_every_value() {
    let mut csv = String::from("id,amount\n");
    let mut json = String::new();
    for row in 0..ROWS {
        writeln!(csv, "x{row},{row}.25").unwrap();
        writeln!(json, r#"{{"id":"x{row}","amount":"{row}.25"}}"#).unwrap();
    }
    check("t.csv", &csv).await;
    check("t.jsonl", &json).await;
}
