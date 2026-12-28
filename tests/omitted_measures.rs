//! A column whose profile lost measures to the memory budget states which
//! ones, with `raw:omittedMeasure`, and why, with `raw:omissionReason`.

#![cfg(feature = "standalone")]

mod support;

use {
    arrow_array::{ArrayRef, Int64Array, RecordBatch, StringArray},
    oxrdf::{NamedNodeRef, TermRef},
    oxrdfio::{JsonLdProfileSet, RdfFormat, RdfParser},
    std::{
        collections::{BTreeSet, HashMap},
        num::NonZeroU64,
        path::Path,
        sync::Arc,
    },
    support::vocab::{raw, rdfs},
    triplify::{
        Triplify,
        profile::{ProfileMemory, Profiling},
        writer::Output,
    },
};

/// Every measure property, to check none is both stated and omitted.
const MEASURES: [NamedNodeRef<'static>; 14] = [
    raw::COUNT,
    raw::NULL_COUNT,
    raw::UNIQUE,
    raw::TOP,
    raw::FREQ,
    raw::INFERRED_DATATYPE,
    raw::CONFORMING_COUNT,
    raw::MIN,
    raw::MAX,
    raw::MEAN,
    raw::STD,
    raw::P25,
    raw::P50,
    raw::P75,
];

/// What each column states, by label: its predicates and the measures it
/// lists as omitted, with its reasons.
#[derive(Default, Debug)]
struct Column {
    stated:  BTreeSet<String>,
    omitted: BTreeSet<String>,
    reasons: Vec<String>,
}

struct Columns(HashMap<String, Column>);

impl Columns {
    fn parse(bytes: &[u8], format: RdfFormat) -> Self {
        let quads: Vec<_> = RdfParser::from_format(format)
            .for_reader(bytes)
            .collect::<Result<_, _>>()
            .unwrap();
        let mut labels = HashMap::new();
        for q in &quads {
            if q.predicate.as_ref() == rdfs::LABEL &&
                let TermRef::Literal(l) = q.object.as_ref()
            {
                labels.insert(q.subject.clone(), l.value().to_owned());
            }
        }
        let mut columns: HashMap<String, Column> = HashMap::new();
        for q in &quads {
            let Some(label) = labels.get(&q.subject) else {
                continue
            };
            let column = columns.entry(label.clone()).or_default();
            let iri = |t: TermRef<'_>| {
                match t {
                    TermRef::NamedNode(n) => n.as_str().to_owned(),
                    other => panic!("{other} is not an IRI"),
                }
            };
            let p = q.predicate.as_ref();
            if p == raw::OMITTED_MEASURE {
                column.omitted.insert(iri(q.object.as_ref()));
            } else if p == raw::OMISSION_REASON {
                column.reasons.push(iri(q.object.as_ref()));
            } else {
                column.stated.insert(p.as_str().to_owned());
            }
        }
        let this = Self(columns);
        this.check_shape();
        this
    }

    /// The rules of `raw:ColumnProfileShape` for omissions.
    fn check_shape(&self) {
        for (label, c) in &self.0 {
            for m in &c.omitted {
                assert!(
                    !c.stated.contains(m),
                    "{label}: {m} stated and omitted"
                );
                assert!(
                    MEASURES.iter().any(|p| p.as_str() == m),
                    "{label}: {m} is no measure"
                );
            }
            let expected = if c.omitted.is_empty() {
                vec![]
            } else {
                vec![raw::MEMORY_BUDGET_REACHED.as_str().to_owned()]
            };
            assert_eq!(c.reasons, expected, "{label}");
            let has = |p: NamedNodeRef<'_>| c.omitted.contains(p.as_str());
            assert_eq!(
                has(raw::TOP),
                has(raw::FREQ),
                "{label}: top with freq"
            );
        }
    }

    fn get(&self, label: &str) -> &Column { &self.0[label] }

    fn omits(&self, label: &str) -> Vec<NamedNodeRef<'static>> {
        let c = self.get(label);
        MEASURES
            .into_iter()
            .filter(|p| c.omitted.contains(p.as_str()))
            .collect()
    }

    fn omitting(&self) -> usize {
        self.0.values().filter(|c| !c.omitted.is_empty()).count()
    }
}

/// 20 text and 20 integer columns, a distinct value in every row of each.
fn distinct_csv(rows: usize) -> String {
    let mut csv: Vec<String> = (0..20)
        .map(|c| format!("t{c}"))
        .chain((0..20).map(|c| format!("n{c}")))
        .collect::<Vec<_>>();
    let mut out = csv.join(",");
    out.push('\n');
    for r in 0..rows {
        csv.clear();
        csv.extend((0..20).map(|c| format!("v{r}-{c}")));
        csv.extend((0..20).map(|c| (r * 40 + c).to_string()));
        out.push_str(&csv.join(","));
        out.push('\n');
    }
    out
}

async fn run(dir: &Path, file: &str) -> Vec<u8> {
    let out_dir = tempfile::tempdir().unwrap();
    let out = out_dir.path().join(file);
    let budget = ProfileMemory::from_bytes(NonZeroU64::new(1 << 20).unwrap());
    Triplify::new(
        vec![dir.to_owned()],
        Output::file(out.clone(), false).unwrap(),
    )
    .with_profile(Profiling::Within(budget))
    .run()
    .await
    .unwrap();
    support::read(&out).await
}

/// Text columns list only what they would have stated; numeric columns
/// may also list their quartiles.
fn check_measures(columns: &Columns) {
    assert!(columns.omitting() > 0, "the budget must be spent");
    for c in 0..20 {
        let omitted = columns.omits(&format!("t{c}"));
        assert!(
            omitted.is_empty() || omitted == [raw::UNIQUE, raw::TOP, raw::FREQ],
            "t{c}: {omitted:?}"
        );
    }
    for c in 0..20 {
        for p in columns.omits(&format!("n{c}")) {
            assert!(
                [
                    raw::UNIQUE,
                    raw::TOP,
                    raw::FREQ,
                    raw::P25,
                    raw::P50,
                    raw::P75
                ]
                .contains(&p)
            );
        }
    }
}

#[tokio::test]
async fn every_output_format_states_the_omitted_measures() {
    let dir = tempfile::tempdir().unwrap();
    support::write(dir.path().join("d.csv"), distinct_csv(2_000)).await;
    for (file, format) in [
        ("out.nq", RdfFormat::NQuads),
        ("out.nt", RdfFormat::NTriples),
        ("out.trig", RdfFormat::TriG),
        ("out.n3", RdfFormat::N3),
        ("out.rdf", RdfFormat::RdfXml),
        ("out.jsonld", RdfFormat::JsonLd {
            profile: JsonLdProfileSet::empty(),
        }),
    ] {
        let bytes = run(dir.path(), file).await;
        check_measures(&Columns::parse(&bytes, format));
    }
}

#[tokio::test]
async fn a_text_column_never_lists_quartiles() {
    let dir = tempfile::tempdir().unwrap();
    support::write(dir.path().join("d.csv"), distinct_csv(2_000)).await;
    let columns = Columns::parse(
        &run(dir.path(), "out.nq").await,
        RdfFormat::NQuads,
    );
    let text = (0..20)
        .map(|c| columns.get(&format!("t{c}")))
        .filter(|c| !c.omitted.is_empty())
        .count();
    assert!(text > 0, "some text column must lose measures");
    for c in 0..20 {
        let column = columns.get(&format!("t{c}"));
        assert!(!column.stated.contains(raw::P50.as_str()));
        assert!(
            !column.omitted.contains(raw::P50.as_str()),
            "t{c}"
        );
    }
}

#[tokio::test]
async fn workbooks_and_parquet_state_their_omissions() {
    let dir = tempfile::tempdir().unwrap();
    let mut wb = rust_xlsxwriter::Workbook::new();
    let ws = wb.add_worksheet();
    for c in 0..20u16 {
        ws.write_string(0, c, format!("x{c}")).unwrap();
        for r in 1..2_000u32 {
            ws.write_string(r, c, format!("w{r}-{c}")).unwrap();
        }
    }
    wb.save(dir.path().join("b.xlsx")).unwrap();
    let rows = 4_000;
    let mut fields: Vec<(String, ArrayRef)> = Vec::new();
    for c in 0..10 {
        let ints: Vec<i64> = (0..rows).map(|r| r * 10 + c).collect();
        fields.push((format!("p{c}"), Arc::new(Int64Array::from(ints))));
        let texts: Vec<String> =
            (0..rows).map(|r| format!("s{r}-{c}")).collect();
        fields.push((
            format!("q{c}"),
            Arc::new(StringArray::from(texts)),
        ));
    }
    let batch = RecordBatch::try_from_iter(fields).unwrap();
    let mut bytes = Vec::new();
    let mut w =
        parquet::arrow::ArrowWriter::try_new(&mut bytes, batch.schema(), None)
            .unwrap();
    w.write(&batch).unwrap();
    w.close().unwrap();
    support::write(dir.path().join("c.parquet"), bytes).await;
    let columns = Columns::parse(
        &run(dir.path(), "out.nq").await,
        RdfFormat::NQuads,
    );
    assert!(columns.omitting() > 0);
    for label in (0..20)
        .map(|c| format!("x{c}"))
        .chain((0..10).map(|c| format!("q{c}")))
    {
        assert!(
            !columns.get(&label).omitted.contains(raw::P50.as_str()),
            "{label}"
        );
    }
}

/// Integer columns long enough that their quartile samples outgrow the
/// budget once their distinct values are gone.
#[tokio::test]
async fn integer_columns_list_their_quartiles() {
    let dir = tempfile::tempdir().unwrap();
    let mut csv: String = (0..10)
        .map(|c| format!("n{c}"))
        .collect::<Vec<_>>()
        .join(",");
    csv.push('\n');
    for r in 0..20_000 {
        let row: Vec<String> =
            (0..10).map(|c| (r * 10 + c).to_string()).collect();
        csv.push_str(&row.join(","));
        csv.push('\n');
    }
    support::write(dir.path().join("n.csv"), csv).await;
    let columns = Columns::parse(
        &run(dir.path(), "out.nq").await,
        RdfFormat::NQuads,
    );
    let all = [
        raw::UNIQUE,
        raw::TOP,
        raw::FREQ,
        raw::P25,
        raw::P50,
        raw::P75,
    ];
    let quartiles = (0..10)
        .filter(|c| columns.omits(&format!("n{c}")) == all)
        .count();
    assert!(
        quartiles > 0,
        "some integer column must lose its quartiles"
    );
}

#[tokio::test]
async fn a_profile_within_its_budget_omits_nothing() {
    let dir = tempfile::tempdir().unwrap();
    support::write(dir.path().join("d.csv"), distinct_csv(50)).await;
    let columns = Columns::parse(
        &run(dir.path(), "out.nq").await,
        RdfFormat::NQuads,
    );
    assert_eq!(columns.omitting(), 0);
}
