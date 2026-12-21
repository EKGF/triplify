//! Partitioned datasets: a directory of part files is one source, one view.

#![cfg(feature = "standalone")]

mod support;

use {
    arrow_array::{ArrayRef, Int64Array, RecordBatch, StringArray},
    oxrdf::{Dataset, NamedNodeRef, NamedOrBlankNodeRef, TermRef},
    oxrdfio::{RdfFormat, RdfParser},
    parquet::arrow::ArrowWriter,
    std::{path::Path, sync::Arc},
    triplify::{
        Summary,
        Triplify,
        vocab::{raw, rdf, spdx},
        writer::Output,
    },
};

async fn write_parquet(path: &Path, ids: &[i64], names: &[&str]) {
    async_fs_io::ensure_dir(path.parent().unwrap())
        .await
        .unwrap();
    let columns: Vec<(&str, ArrayRef)> = vec![
        ("id", Arc::new(Int64Array::from(ids.to_vec()))),
        (
            "name",
            Arc::new(StringArray::from(names.to_vec())),
        ),
    ];
    let batch = RecordBatch::try_from_iter(columns).unwrap();
    let mut file = Vec::new();
    let mut w = ArrowWriter::try_new(&mut file, batch.schema(), None).unwrap();
    w.write(&batch).unwrap();
    w.close().unwrap();
    support::write(path, file).await;
}

async fn write(path: &Path, content: &str) {
    support::write_below(path, content).await;
}

async fn run(root: &Path) -> (Summary, Dataset) {
    let out_dir = tempfile::tempdir().unwrap();
    let out = out_dir.path().join("raw.nq");
    let summary = Triplify::new(
        vec![root.to_owned()],
        Output::file(out.clone(), false).unwrap(),
    )
    .run()
    .await
    .unwrap();
    let ds = RdfParser::from_format(RdfFormat::NQuads)
        .for_slice(&support::read(&out).await)
        .collect::<Result<_, _>>()
        .unwrap();
    (summary, ds)
}

fn count(ds: &Dataset, p: NamedNodeRef<'_>, o: NamedNodeRef<'_>) -> usize {
    ds.iter()
        .filter(|q| q.predicate == p && q.object == o.into())
        .count()
}

fn text(
    ds: &Dataset,
    s: NamedOrBlankNodeRef<'_>,
    p: NamedNodeRef<'_>,
) -> String {
    ds.iter()
        .find(|q| q.subject == s && q.predicate == p)
        .and_then(|q| {
            match q.object {
                TermRef::Literal(l) => Some(l.value().to_owned()),
                _ => None,
            }
        })
        .unwrap_or_else(|| panic!("no {p} on {s}"))
}

/// `(viewRowNumber, part path, literal values by column)` of every row.
fn rows(ds: &Dataset) -> Vec<(u64, String, Vec<String>)> {
    let number = |s: NamedOrBlankNodeRef<'_>, p| -> u64 {
        text(ds, s, p).parse().unwrap()
    };
    let mut rows: Vec<_> = ds
        .iter()
        .filter(|q| q.predicate == raw::VIEW_ROW_NUMBER)
        .map(|q| {
            let row = q.subject;
            let part = ds
                .iter()
                .find(|q| q.subject == row && q.predicate == raw::FROM_PART)
                .map(|q| {
                    let TermRef::NamedNode(p) = q.object else {
                        panic!()
                    };
                    text(ds, p.into(), raw::PART_PATH)
                })
                .unwrap_or_default();
            let mut values: Vec<(u64, String)> = ds
                .iter()
                .filter(|v| {
                    v.predicate == raw::VALUE_OF && v.object == row.into()
                })
                .map(|v| {
                    let column = ds
                        .iter()
                        .find(|c| {
                            c.subject == v.subject &&
                                c.predicate == raw::FOR_COLUMN
                        })
                        .unwrap()
                        .object;
                    let TermRef::NamedNode(column) = column else {
                        panic!()
                    };
                    (
                        number(column.into(), raw::COLUMN_NUMBER),
                        text(ds, v.subject, raw::LITERAL_VALUE),
                    )
                })
                .collect();
            values.sort();
            (
                number(row, raw::VIEW_ROW_NUMBER),
                part,
                values.into_iter().map(|(_, v)| v).collect(),
            )
        })
        .collect();
    rows.sort();
    rows
}

#[tokio::test]
async fn spark_parquet_parts_are_one_view_with_part_provenance() {
    let t = tempfile::tempdir().unwrap();
    let table = t.path().join("orders");
    write_parquet(&table.join("part-00001.parquet"), &[3], &["c"]).await;
    write_parquet(&table.join("part-00000.parquet"), &[1, 2], &[
        "a", "b",
    ])
    .await;
    write(&table.join("_SUCCESS"), "").await;
    write(&table.join(".part-00000.parquet.crc"), "crc").await;

    let (summary, ds) = run(t.path()).await;
    assert_eq!((summary.sources, summary.failed), (1, 0));
    assert_eq!(count(&ds, rdf::TYPE, raw::PARTITIONED_DATASET), 1);
    assert_eq!(count(&ds, rdf::TYPE, raw::VIEW), 1);
    assert_eq!(count(&ds, rdf::TYPE, raw::COLUMN), 2);
    assert_eq!(count(&ds, rdf::TYPE, raw::PARQUET_FILE), 2);
    // Every part keeps its own checksum.
    let checksummed = ds
        .iter()
        .filter(|q| q.predicate == raw::PART_NUMBER)
        .filter(|p| {
            ds.iter().any(|q| {
                q.subject == p.subject && q.predicate == spdx::CHECKSUM
            })
        })
        .count();
    assert_eq!(checksummed, 2);
    assert_eq!(rows(&ds), [
        (0, "part-00000.parquet".into(), vec![
            "1".into(),
            "a".into()
        ]),
        (1, "part-00000.parquet".into(), vec![
            "2".into(),
            "b".into()
        ]),
        (2, "part-00001.parquet".into(), vec![
            "3".into(),
            "c".into()
        ]),
    ]);
    let numbers: Vec<String> = ds
        .iter()
        .filter(|q| q.predicate == raw::PART_NUMBER)
        .map(|q| {
            text(&ds, q.subject, raw::PART_PATH) + "#" + &q.object.to_string()
        })
        .collect();
    assert_eq!(numbers.len(), 2);
    assert!(
        numbers
            .iter()
            .any(|n| n.starts_with("part-00000.parquet#\"1\""))
    );
}

#[tokio::test]
async fn hive_csv_partitions_are_captured_on_parts() {
    let t = tempfile::tempdir().unwrap();
    let table = t.path().join("events");
    write(
        &table.join("year=2026/month=12/part-0.csv"),
        "id,what\n3,c\n",
    )
    .await;
    write(
        &table.join("year=2025/month=1/part-0.csv"),
        "id,what\n1,a\n2,b\n",
    )
    .await;

    let (summary, ds) = run(&table).await;
    assert_eq!((summary.sources, summary.failed), (1, 0));
    assert_eq!(count(&ds, rdf::TYPE, raw::CSV_FILE), 2);
    assert_eq!(count(&ds, rdf::TYPE, raw::COLUMN), 2);
    // The header repeats in every part but is captured once.
    assert_eq!(rows(&ds), [
        (0, "year=2025/month=1/part-0.csv".into(), vec![
            "1".into(),
            "a".into()
        ]),
        (1, "year=2025/month=1/part-0.csv".into(), vec![
            "2".into(),
            "b".into()
        ]),
        (2, "year=2026/month=12/part-0.csv".into(), vec![
            "3".into(),
            "c".into()
        ]),
    ]);
    let mut partitions: Vec<String> = ds
        .iter()
        .filter(|q| q.predicate == raw::PARTITION_KEY)
        .map(|q| {
            format!(
                "{}={}",
                text(&ds, q.subject, raw::PARTITION_KEY),
                text(&ds, q.subject, raw::PARTITION_VALUE)
            )
        })
        .collect();
    partitions.sort();
    assert_eq!(partitions, [
        "month=1",
        "month=12",
        "year=2025",
        "year=2026"
    ]);
}

#[tokio::test]
async fn unrelated_files_stay_separate_sources() {
    let t = tempfile::tempdir().unwrap();
    write(&t.path().join("part-0.csv"), "a\n1\n").await;
    write(&t.path().join("notes.csv"), "b\n2\n").await;
    let (summary, ds) = run(t.path()).await;
    assert_eq!((summary.sources, summary.failed), (2, 0));
    assert_eq!(count(&ds, rdf::TYPE, raw::PARTITIONED_DATASET), 0);
}

#[tokio::test]
async fn mismatched_parquet_schema_fails_naming_the_part() {
    let t = tempfile::tempdir().unwrap();
    write_parquet(&t.path().join("part-0.parquet"), &[1], &["a"]).await;
    // Same names, different column order: not the same schema.
    let batch = RecordBatch::try_from_iter([
        (
            "name",
            Arc::new(StringArray::from(vec!["b"])) as ArrayRef,
        ),
        (
            "id",
            Arc::new(Int64Array::from(vec![2])) as ArrayRef,
        ),
    ])
    .unwrap();
    let mut file = Vec::new();
    let mut w = ArrowWriter::try_new(&mut file, batch.schema(), None).unwrap();
    w.write(&batch).unwrap();
    w.close().unwrap();
    support::write(t.path().join("part-1.parquet"), file).await;

    let (summary, ds) = run(t.path()).await;
    assert_eq!((summary.sources, summary.failed), (0, 1));
    assert_eq!(count(&ds, rdf::TYPE, raw::PARQUET_FILE), 0);
}

#[tokio::test]
async fn mismatched_csv_header_fails() {
    let t = tempfile::tempdir().unwrap();
    write(&t.path().join("part-0.csv"), "a,b\n1,2\n").await;
    write(&t.path().join("part-1.csv"), "a,c\n3,4\n").await;
    let (summary, _) = run(t.path()).await;
    assert_eq!((summary.sources, summary.failed), (0, 1));
}

#[tokio::test]
async fn mixed_part_formats_fail() {
    let t = tempfile::tempdir().unwrap();
    write(&t.path().join("part-0.csv"), "a\n1\n").await;
    write(&t.path().join("part-1.tsv"), "a\n1\n").await;
    let (summary, _) = run(t.path()).await;
    assert_eq!((summary.sources, summary.failed), (0, 1));
}

#[tokio::test]
async fn schema_mismatch_error_names_the_part() {
    let t = tempfile::tempdir().unwrap();
    write_parquet(&t.path().join("part-0.parquet"), &[1], &["a"]).await;
    let batch = RecordBatch::try_from_iter([(
        "id",
        Arc::new(StringArray::from(vec!["2"])) as ArrayRef,
    )])
    .unwrap();
    let mut file = Vec::new();
    let mut w = ArrowWriter::try_new(&mut file, batch.schema(), None).unwrap();
    w.write(&batch).unwrap();
    w.close().unwrap();
    support::write(t.path().join("part-1.parquet"), file).await;
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_triplify"))
        .arg(t.path())
        .arg("-o")
        .arg(t.path().join("raw.nq"))
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("part-1.parquet: schema") &&
            stderr.contains("differs from the first part's"),
        "{stderr}"
    );
}
