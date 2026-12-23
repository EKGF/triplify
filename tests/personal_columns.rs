//! Columns that look like personal data: a SHACL warning in the run graph
//! that names the kind, the column and the counts, and never a value.
//! Only published example and test numbers.

#![cfg(feature = "standalone")]

mod support;

use {
    arrow_array::{ArrayRef, Int64Array, RecordBatch, StringArray},
    oxrdf::NamedNodeRef,
    parquet::arrow::ArrowWriter,
    std::{
        collections::BTreeMap,
        fmt::Write as _,
        path::Path,
        process::{Command, Output, Stdio},
        sync::Arc,
    },
    support::{
        cli::Run,
        vocab::{dcat, dcterms, dpv, dpv_pd, raw, rdf, rdfs, sh},
    },
    triplify::personal_data::UNDECLARED_PERSONAL_DATA,
};

const HEADER: [&str; 5] = ["id", "email", "iban", "card", "ssn"];

const PEOPLE: [[&str; 5]; 4] = [
    [
        "1",
        "ada@example.org",
        "NL91ABNA0417164300",
        "4111111111111111",
        "219-09-9999",
    ],
    [
        "2",
        "bob@example.org",
        "GB29NWBK60161331926819",
        "5555555555554444",
        "078-05-1120",
    ],
    [
        "3",
        "",
        "DE89370400440532013000",
        "378282246310005",
        "123-45-6789",
    ],
    ["4", "eve@example.org", "", "", ""],
];

/// The category stated for each column of [`PEOPLE`] that has one.
const KINDS: [(&str, NamedNodeRef<'static>); 4] = [
    ("email", dpv_pd::EMAIL_ADDRESS),
    ("iban", dpv_pd::FINANCIAL_ACCOUNT_NUMBER),
    ("card", dpv_pd::PAYMENT_CARD_NUMBER),
    ("ssn", dpv_pd::OFFICIAL_ID),
];

fn delimited(delimiter: char) -> String {
    let mut text = HEADER.join(&delimiter.to_string());
    for row in PEOPLE {
        text.push('\n');
        text.push_str(&row.join(&delimiter.to_string()));
    }
    text.push('\n');
    text
}

/// The rows as JSON objects, one per line, card numbers as numbers.
fn json_lines() -> String {
    let mut text = String::new();
    for row in PEOPLE {
        let members: Vec<String> = HEADER
            .iter()
            .zip(row)
            .map(|(name, value)| {
                match (*name, value) {
                    (_, "") => format!("\"{name}\":null"),
                    ("id" | "card", v) => format!("\"{name}\":{v}"),
                    (_, v) => format!("\"{name}\":\"{v}\""),
                }
            })
            .collect();
        writeln!(text, "{{{}}}", members.join(",")).unwrap();
    }
    text
}

fn xml() -> String {
    let mut text = "<people>".to_owned();
    for row in PEOPLE {
        text.push_str("<person>");
        for (name, value) in HEADER.iter().zip(row) {
            if !value.is_empty() {
                write!(text, "<{name}>{value}</{name}>").unwrap();
            }
        }
        text.push_str("</person>");
    }
    text + "</people>"
}

fn postgres() -> String {
    let mut text = "--\n-- PostgreSQL database dump\n--\n\nCREATE TABLE \
                    public.people (\n    id integer,\n    email text,\n    \
                    iban text,\n    card bigint,\n    ssn text\n);\n\nCOPY \
                    public.people (id, email, iban, card, ssn) FROM stdin;\n"
        .to_owned();
    for row in PEOPLE {
        let row = row.map(|v| if v.is_empty() { "\\N" } else { v });
        writeln!(text, "{}", row.join("\t")).unwrap();
    }
    text + "\\.\n"
}

fn mysql() -> String {
    let rows: Vec<String> = PEOPLE
        .iter()
        .map(|row| {
            let row = row.map(|v| {
                if v.is_empty() {
                    "NULL".to_owned()
                } else {
                    format!("'{v}'")
                }
            });
            format!("({})", row.join(","))
        })
        .collect();
    format!(
        "-- MySQL dump 10.13  Distrib 8.4.0, for Linux (x86_64)\n\nCREATE \
         TABLE `people` (\n  `id` int DEFAULT NULL,\n  `email` text,\n  \
         `iban` text,\n  `card` bigint DEFAULT NULL,\n  `ssn` text\n) \
         ENGINE=InnoDB;\n\nINSERT INTO `people` VALUES {};\n",
        rows.join(",")
    )
}

fn xlsx(path: &Path) {
    let mut book = rust_xlsxwriter::Workbook::new();
    let sheet = book.add_worksheet();
    for (r, row) in std::iter::once(HEADER).chain(PEOPLE).enumerate() {
        for (c, value) in row.into_iter().enumerate() {
            let (r, c) = (r as u32, c as u16);
            match value.parse::<f64>() {
                _ if value.is_empty() => {},
                Ok(number) => {
                    sheet.write_number(r, c, number).unwrap();
                },
                Err(_) => {
                    sheet.write_string(r, c, value).unwrap();
                },
            }
        }
    }
    book.save(path).unwrap();
}

fn parquet() -> Vec<u8> {
    let columns = HEADER.iter().enumerate().map(|(c, name)| {
        let cells = PEOPLE.map(|row| Some(row[c]).filter(|v| !v.is_empty()));
        let array: ArrayRef = if matches!(*name, "id" | "card") {
            Arc::new(Int64Array::from_iter(
                cells.map(|v| v.map(|v| v.parse::<i64>().unwrap())),
            ))
        } else {
            Arc::new(StringArray::from_iter(cells))
        };
        (*name, array)
    });
    let batch = RecordBatch::try_from_iter(columns).unwrap();
    let mut out = Vec::new();
    let mut w = ArrowWriter::try_new(&mut out, batch.schema(), None).unwrap();
    w.write(&batch).unwrap();
    w.close().unwrap();
    out
}

/// Run the command with `args` on `input`, writing to stdout.
fn command(input: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_triplify"))
        .arg(input)
        .args(args)
        .env_remove("RUST_LOG")
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

/// Messages of the column findings, by category.
fn findings(run: &Run) -> BTreeMap<String, String> {
    run.data
        .iter()
        .filter(|q| q.predicate == dcterms::SUBJECT)
        .map(|q| {
            let r = q.subject;
            assert_eq!(
                run.iri_of(r, rdf::TYPE),
                Some(sh::VALIDATION_RESULT.as_str())
            );
            assert_eq!(
                run.iri_of(r, sh::RESULT_SEVERITY),
                Some(sh::WARNING.as_str())
            );
            assert_eq!(
                run.iri_of(r, sh::SOURCE_CONSTRAINT_COMPONENT),
                Some(UNDECLARED_PERSONAL_DATA.as_str())
            );
            assert!(run.object(r, sh::VALUE).is_none());
            let message = run.text_of(r, sh::RESULT_MESSAGE).unwrap();
            assert_no_value(message);
            (
                run.iri_of(r, dcterms::SUBJECT).unwrap().to_owned(),
                message.to_owned(),
            )
        })
        .collect()
}

/// The label of the column a finding on `category` is about.
fn column_of<'a>(run: &'a Run, category: NamedNodeRef<'_>) -> Option<&'a str> {
    let result = run
        .data
        .iter()
        .find(|q| {
            q.predicate == dcterms::SUBJECT && q.object == category.into()
        })?
        .subject;
    let column = NamedNodeRef::new(run.iri_of(result, sh::FOCUS_NODE)?).ok()?;
    assert_eq!(
        run.iri_of(column, rdf::TYPE),
        Some(raw::COLUMN.as_str())
    );
    run.text_of(column, rdfs::LABEL)
}

fn assert_no_value(text: &str) {
    for value in PEOPLE.iter().flat_map(|row| &row[1..]) {
        assert!(
            value.is_empty() || !text.contains(value),
            "{value} in {text}"
        );
    }
}

#[tokio::test]
async fn every_input_format_reports_the_same_columns() {
    let dir = tempfile::tempdir().unwrap();
    let files: [(&str, Vec<u8>); 10] = [
        ("p.csv", delimited(',').into()),
        ("p.tsv", delimited('\t').into()),
        ("p.jsonl", json_lines().into()),
        (
            "p.json",
            format!("[{}]", json_lines().trim_end().replace('\n', ",")).into(),
        ),
        ("p.xml", xml().into()),
        ("pg.sql", postgres().into()),
        ("my.sql", mysql().into()),
        ("p.parquet", parquet()),
        (
            "p.avro",
            include_bytes!("fixtures/arrow/people.avro").into(),
        ),
        (
            "p.orc",
            include_bytes!("fixtures/arrow/people.orc").into(),
        ),
    ];
    for (name, content) in files {
        support::write(dir.path().join(name), content).await;
    }
    xlsx(&dir.path().join("p.xlsx"));
    for path in support::entries(dir.path()).await {
        let out = tempfile::tempdir().unwrap();
        let run = Run::new(&path, out.path(), "nq", &[]).await;
        let found = findings(&run);
        assert_eq!(found.len(), KINDS.len(), "{path:?}: {found:?}");
        for (label, category) in KINDS {
            assert_eq!(column_of(&run, category), Some(label), "{path:?}");
            let message = &found[category.as_str()];
            assert!(
                message.contains("3 of 3 values match") &&
                    message.contains(&format!("({label}) looks like")),
                "{path:?}: {message}"
            );
        }
        assert!(
            found[dpv_pd::PAYMENT_CARD_NUMBER.as_str()]
                .contains("a valid check digit")
        );
        assert!(
            found[dpv_pd::EMAIL_ADDRESS.as_str()].contains("their form alone")
        );
        // A finding is a warning, not a statement about the column.
        assert!(!run.has(dpv::HAS_PERSONAL_DATA));
    }
}

#[tokio::test]
async fn findings_are_logged_without_values_and_the_run_succeeds() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("p.csv");
    support::write(&path, delimited(',')).await;
    let out = command(&path, &["-vvv"]);
    assert!(out.status.success());
    let log = String::from_utf8(out.stderr).unwrap();
    assert_no_value(&log);
    assert!(
        log.contains(
            "view 1, column 2 (email) looks like it holds e-mail addresses: 3 \
             of 3 values match"
        ),
        "{log}"
    );
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.lines().all(|l| l.ends_with(" .")),
        "only N-Quads"
    );
}

/// Without `--no-header`, the first value of a file without a header row is
/// the column's label. Messages must not repeat it.
#[tokio::test]
async fn a_header_that_is_a_value_is_not_repeated() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("p.csv");
    let rows = PEOPLE.map(|row| row.join(","));
    support::write(&path, rows.join("\n")).await;
    // A low budget would name the column in another warning.
    let log = String::from_utf8(command(&path, &[]).stderr).unwrap();
    assert_no_value(&log);
    assert!(
        log.contains("view 1, column 2 looks like"),
        "{log}"
    );
    let out = tempfile::tempdir().unwrap();
    let run = Run::new(&path, out.path(), "nq", &[]).await;
    assert!(!findings(&run).is_empty());
}

#[tokio::test]
async fn known_personal_data_is_stated_instead_of_warned_about() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("p.csv");
    support::write(&path, delimited(',')).await;
    let known = ["--personal-data", "known"];
    assert!(command(&path, &known).stderr.is_empty());
    let out = tempfile::tempdir().unwrap();
    let run = Run::new(&path, out.path(), "nq", &known).await;
    assert!(!run.has(sh::RESULT));
    let mut stated: Vec<(String, String)> = run
        .data
        .iter()
        .filter(|q| q.predicate == dpv::HAS_PERSONAL_DATA)
        .map(|q| {
            let about = run
                .text_of(q.subject, rdfs::LABEL)
                .unwrap_or("the data set")
                .to_owned();
            if about == "the data set" {
                assert_eq!(
                    run.iri_of(q.subject, rdf::TYPE),
                    Some(dcat::DATASET.as_str())
                );
            }
            (about, q.object.to_string())
        })
        .collect();
    stated.sort();
    let mut expected: Vec<(String, String)> = KINDS
        .iter()
        .map(|(label, kind)| ((*label).to_owned(), kind.to_string()))
        .collect();
    expected.push((
        "the data set".into(),
        dpv::PERSONAL_DATA.to_string(),
    ));
    expected.sort();
    assert_eq!(stated, expected);
}

/// Also without profiles, which would find the columns.
#[tokio::test]
async fn known_personal_data_is_stated_without_profiles() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("p.csv");
    support::write(&path, "id\n1\n").await;
    let out = tempfile::tempdir().unwrap();
    let args = ["--personal-data=known", "--no-profile"];
    let run = Run::new(&path, out.path(), "nq", &args).await;
    assert!(run.has(dpv::HAS_PERSONAL_DATA));
}

#[tokio::test]
async fn the_check_can_be_turned_off() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("p.csv");
    support::write(&path, delimited(',')).await;
    for args in [&["--personal-data", "off"][..], &["--no-profile"]] {
        assert!(command(&path, args).stderr.is_empty(), "{args:?}");
        let out = tempfile::tempdir().unwrap();
        let run = Run::new(&path, out.path(), "nq", args).await;
        assert!(!run.has(sh::RESULT) && !run.has(dpv::HAS_PERSONAL_DATA));
    }
    let both = command(&path, &[
        "--no-profile",
        "--personal-data",
        "detect",
    ]);
    assert!(!both.status.success());
}

/// More cells than are profiled on the reader's thread, in many columns, and
/// matching values only at the end of a column.
#[tokio::test]
async fn large_views_count_every_value() {
    const ROWS: usize = 30_000;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("p.csv");
    let mut text = "id,contact,a,b,late\n".to_owned();
    for i in 0..ROWS {
        let late = if i < ROWS / 2 {
            format!("order {i}")
        } else {
            format!("late{i}@example.org")
        };
        writeln!(text, "{i},user{i}@example.org,{i},x,{late}").unwrap();
    }
    support::write(&path, text).await;
    let log = String::from_utf8(command(&path, &[]).stderr).unwrap();
    assert!(
        log.contains(
            "(contact) looks like it holds e-mail addresses: 30000 of 30000 \
             values"
        ),
        "{log}"
    );
    assert!(
        log.contains(
            "(late) looks like it holds e-mail addresses: 15000 of 30000 \
             values"
        ),
        "{log}"
    );
    assert_eq!(log.lines().count(), 2, "{log}");
}
