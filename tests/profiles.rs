//! Column profiles are on by default, share one memory budget, and can be
//! turned off.

#![cfg(feature = "standalone")]

mod support;

use {
    arrow_array::{ArrayRef, Int64Array, RecordBatch, StringArray},
    oxrdf::{Dataset, NamedNodeRef, TermRef},
    oxrdfio::{RdfFormat, RdfParser},
    std::{
        collections::HashMap,
        num::NonZeroU64,
        path::Path,
        process::Command,
        sync::Arc,
    },
    triplify::{
        Triplify,
        profile::{ProfileMemory, Profiling},
        vocab::{raw, rdfs},
        writer::Output,
    },
};

fn load(bytes: &[u8]) -> Dataset {
    RdfParser::from_format(RdfFormat::NQuads)
        .for_reader(bytes)
        .collect::<Result<_, _>>()
        .unwrap()
}

/// How many subjects state `p`.
fn stated(ds: &Dataset, p: NamedNodeRef<'_>) -> usize {
    ds.iter().filter(|q| q.predicate == p).count()
}

/// The integer measures of every labelled column, by label and predicate.
struct Measures(HashMap<String, HashMap<String, u64>>);

impl Measures {
    fn of(ds: &Dataset) -> Self {
        let labels: HashMap<_, _> = ds
            .iter()
            .filter(|q| q.predicate == rdfs::LABEL)
            .filter_map(|q| {
                match q.object {
                    TermRef::Literal(l) => {
                        Some((q.subject, l.value().to_owned()))
                    },
                    _ => None,
                }
            })
            .collect();
        let mut by_label: HashMap<String, HashMap<String, u64>> =
            HashMap::new();
        for q in ds.iter() {
            if let (Some(label), TermRef::Literal(l)) =
                (labels.get(&q.subject), q.object) &&
                let Ok(n) = l.value().parse()
            {
                by_label
                    .entry(label.clone())
                    .or_default()
                    .insert(q.predicate.as_str().to_owned(), n);
            }
        }
        Self(by_label)
    }

    /// The integer object of `p` on the column labelled `label`.
    fn get(&self, label: &str, p: NamedNodeRef<'_>) -> Option<u64> {
        self.0.get(label)?.get(p.as_str()).copied()
    }
}

/// The integer object of `p` on the column labelled `label`.
fn measure(ds: &Dataset, label: &str, p: NamedNodeRef<'_>) -> Option<u64> {
    Measures::of(ds).get(label, p)
}

async fn run(dir: &Path, profiling: Profiling) -> Dataset {
    let out_dir = tempfile::tempdir().unwrap();
    let out = out_dir.path().join("out.nq");
    Triplify::new(
        vec![dir.to_owned()],
        Output::file(out.clone(), false).unwrap(),
    )
    .with_profile(profiling)
    .run()
    .await
    .unwrap();
    load(&support::read(&out).await)
}

/// `columns` columns; even ones have a distinct value in every row, odd
/// ones the row number modulo 3.
fn wide_csv(columns: usize, rows: usize) -> String {
    let header: Vec<String> = (0..columns).map(|c| format!("c{c}")).collect();
    let mut csv = header.join(",");
    csv.push('\n');
    for r in 0..rows {
        let row: Vec<String> = (0..columns)
            .map(|c| {
                if c % 2 == 0 {
                    format!("v{r}-{c}")
                } else {
                    (r % 3).to_string()
                }
            })
            .collect();
        csv.push_str(&row.join(","));
        csv.push('\n');
    }
    csv
}

#[tokio::test]
async fn profiles_are_on_by_default_for_every_format() {
    let dir = tempfile::tempdir().unwrap();
    support::write(dir.path().join("a.csv"), "n\n1\n2\n").await;
    let mut wb = rust_xlsxwriter::Workbook::new();
    let ws = wb.add_worksheet();
    ws.write_string(0, 0, "x").unwrap();
    ws.write_number(1, 0, 3).unwrap();
    wb.save(dir.path().join("b.xlsx")).unwrap();
    let batch = RecordBatch::try_from_iter([(
        "p",
        Arc::new(Int64Array::from(vec![4, 5, 6])) as ArrayRef,
    )])
    .unwrap();
    let mut bytes = Vec::new();
    let mut w =
        parquet::arrow::ArrowWriter::try_new(&mut bytes, batch.schema(), None)
            .unwrap();
    w.write(&batch).unwrap();
    w.close().unwrap();
    support::write(dir.path().join("c.parquet"), bytes).await;
    let ds = run(dir.path(), Profiling::Detected).await;
    assert_eq!(measure(&ds, "n", raw::COUNT), Some(2));
    assert_eq!(measure(&ds, "x", raw::COUNT), Some(1));
    assert_eq!(measure(&ds, "p", raw::COUNT), Some(3));
    assert_eq!(measure(&ds, "p", raw::UNIQUE), Some(3));
}

#[tokio::test]
async fn no_profile_turns_profiles_off() {
    let dir = tempfile::tempdir().unwrap();
    support::write(dir.path().join("a.csv"), "n\n1\n2\n").await;
    let ds = run(dir.path(), Profiling::Off).await;
    assert_eq!(stated(&ds, raw::COUNT), 0);
    assert_eq!(stated(&ds, raw::VALUE_OF), 2);
}

#[tokio::test]
async fn many_columns_are_all_profiled() {
    let dir = tempfile::tempdir().unwrap();
    support::write(dir.path().join("wide.csv"), wide_csv(2_000, 20)).await;
    let ds = run(dir.path(), Profiling::Detected).await;
    assert_eq!(stated(&ds, raw::COUNT), 2_000);
    assert_eq!(stated(&ds, raw::UNIQUE), 2_000);
    assert_eq!(measure(&ds, "c0", raw::UNIQUE), Some(20));
    assert_eq!(measure(&ds, "c1", raw::UNIQUE), Some(3));
}

/// A budget far too small for every distinct value: the columns with a
/// value per row lose their distinct counts, the small ones keep theirs,
/// and every column keeps its cheap measures.
#[tokio::test]
async fn a_spent_budget_drops_the_costliest_measures_only() {
    let dir = tempfile::tempdir().unwrap();
    support::write(dir.path().join("wide.csv"), wide_csv(40, 2_000)).await;
    let budget = ProfileMemory::from_bytes(NonZeroU64::new(1 << 20).unwrap());
    let ds = run(dir.path(), Profiling::Within(budget)).await;
    let m = Measures::of(&ds);
    assert_eq!(stated(&ds, raw::COUNT), 40);
    assert_eq!(stated(&ds, raw::NULL_COUNT), 40);
    assert_eq!(stated(&ds, raw::INFERRED_DATATYPE), 20);
    for c in (1..40).step_by(2) {
        let label = format!("c{c}");
        assert_eq!(m.get(&label, raw::UNIQUE), Some(3), "{label}");
        assert_eq!(m.get(&label, raw::FREQ), Some(667));
    }
    let kept = (0..40)
        .step_by(2)
        .filter(|c| m.get(&format!("c{c}"), raw::UNIQUE).is_some())
        .count();
    assert!(kept < 20, "some distinct counts must be dropped");
    for c in (0..40).step_by(2) {
        assert_eq!(m.get(&format!("c{c}"), raw::COUNT), Some(2_000));
        let unique = m.get(&format!("c{c}"), raw::UNIQUE);
        assert!(
            unique.is_none_or(|n| n == 2_000),
            "exact or omitted"
        );
    }
}

fn triplify(args: &[&std::ffi::OsStr]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_triplify"))
        .args(args)
        .output()
        .unwrap()
}

#[tokio::test]
async fn the_command_profiles_to_stdout_and_names_omitted_measures() {
    let dir = tempfile::tempdir().unwrap();
    support::write(dir.path().join("wide.csv"), wide_csv(40, 2_000)).await;
    let out = triplify(&[dir.path().as_os_str()]);
    assert!(out.status.success());
    let ds = load(&out.stdout);
    assert_eq!(stated(&ds, raw::UNIQUE), 40);
    let out = triplify(&[
        dir.path().as_os_str(),
        "--profile-memory".as_ref(),
        "1".as_ref(),
    ]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert!(
        stderr.contains(
            "omitted the distinct value count, most frequent value and its \
             frequency of the column profile: the profile memory budget was \
             reached"
        ),
        "{stderr}"
    );
    let ds = load(&out.stdout);
    assert!(stated(&ds, raw::UNIQUE) < 40);
    assert_eq!(stated(&ds, raw::COUNT), 40);
    let out = triplify(&[dir.path().as_os_str(), "--no-profile".as_ref()]);
    assert!(out.status.success());
    assert_eq!(stated(&load(&out.stdout), raw::COUNT), 0);
    let out = triplify(&[dir.path().as_os_str(), "--profile".as_ref()]);
    assert!(!out.status.success(), "--profile is gone");
}
