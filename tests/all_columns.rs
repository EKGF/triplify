//! `--all-columns`: a predicate for every column, linked from the column
//! with `raw:predicate`, and `--activity`: the run as part of the caller's.

mod support;

use {
    oxrdf::{Dataset, NamedNode, TermRef},
    oxrdfio::{RdfFormat, RdfParser},
    std::{collections::BTreeMap, path::Path, process::Command},
    support::vocab::{dcat, prov, raw, rdf},
    triplify::{
        Triplify,
        checksum::ChecksumMode,
        mapping::Mapping,
        writer::Output,
    },
};

const NS: &str = "https://example.org/ontology/";

async fn load(file: &Path) -> Dataset {
    RdfParser::from_format(RdfFormat::NQuads)
        .for_slice(&support::read(file).await)
        .collect::<Result<_, _>>()
        .unwrap()
}

/// Triplify one file with every column mapped.
async fn run_with(name: &str, body: &str, mapping: Mapping) -> Dataset {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join(name);
    support::write(&input, body).await;
    let file = dir.path().join("raw.nq");
    let summary = Triplify::new(
        vec![input],
        Output::file(file.clone(), false)
            .unwrap()
            .with_checksum(ChecksumMode::None),
    )
    .with_mapping(Some(mapping))
    .run()
    .await
    .unwrap();
    assert_eq!((summary.sources, summary.failed), (1, 0));
    load(&file).await
}

async fn run(name: &str, body: &str) -> Dataset {
    run_with(
        name,
        body,
        Mapping::all_columns(NS.parse().unwrap()),
    )
    .await
}

/// `raw:predicate` local names by column number; one per column.
fn predicates(ds: &Dataset) -> BTreeMap<u32, String> {
    let mut found = BTreeMap::new();
    for q in ds.iter().filter(|q| q.predicate == raw::PREDICATE) {
        let number = ds
            .iter()
            .find(|n| {
                n.subject == q.subject && n.predicate == raw::COLUMN_NUMBER
            })
            .map(|n| {
                match n.object {
                    TermRef::Literal(l) => l.value().parse().unwrap(),
                    other => panic!("{other}"),
                }
            })
            .unwrap();
        let TermRef::NamedNode(p) = q.object else {
            panic!("{}", q.object)
        };
        let name = p.as_str().strip_prefix(NS).unwrap_or(p.as_str());
        assert!(
            found.insert(number, name.to_owned()).is_none(),
            "column {number} has two predicates"
        );
    }
    found
}

fn names(ds: &Dataset) -> Vec<String> {
    let columns = ds
        .iter()
        .filter(|q| q.predicate == rdf::TYPE && q.object == raw::COLUMN.into())
        .count();
    let names: Vec<String> = predicates(ds).into_values().collect();
    assert_eq!(
        names.len(),
        columns,
        "every column has a predicate"
    );
    names
}

/// The values `?row <NS name> ?value` finds.
fn values(ds: &Dataset, name: &str) -> Vec<String> {
    let p = NamedNode::new(format!("{NS}{name}")).unwrap();
    let mut v: Vec<String> = ds
        .iter()
        .filter(|q| q.predicate == p.as_ref())
        .map(|q| {
            match q.object {
                TermRef::Literal(l) => l.value().to_owned(),
                other => other.to_string(),
            }
        })
        .collect();
    v.sort();
    v
}

#[tokio::test]
async fn every_column_has_a_predicate_that_reads_its_values() {
    let ds = run(
        "a.csv",
        "Data Point Name,VAT-number,Empty\nx,1,\ny,2,\n",
    )
    .await;
    assert_eq!(names(&ds), [
        "dataPointName",
        "vatNumber",
        "empty"
    ]);
    assert_eq!(values(&ds, "dataPointName"), ["x", "y"]);
    assert_eq!(values(&ds, "vatNumber"), ["1", "2"]);
    assert!(values(&ds, "empty").is_empty());
    // The rows the predicates are stated on are the raw rows.
    let p = NamedNode::new(format!("{NS}vatNumber")).unwrap();
    for q in ds.iter().filter(|q| q.predicate == p.as_ref()) {
        assert!(ds.iter().any(|r| {
            r.subject == q.subject &&
                r.predicate == rdf::TYPE &&
                r.object == raw::ROW.into()
        }));
    }
}

#[tokio::test]
async fn names_are_stable_across_versions_of_a_file() {
    let v1 = run("a.csv", "Name,Unit Price\nx,1\n").await;
    let v2 = run("a.csv", "Id,Unit Price,Note,Name\n7,2,n,z\n").await;
    assert_eq!(names(&v1), ["name", "unitPrice"]);
    assert_eq!(names(&v2), ["id", "unitPrice", "note", "name"]);
    assert_eq!(values(&v2, "name"), ["z"]);
}

#[tokio::test]
async fn unusable_headers_are_named_by_position() {
    // Duplicate (also after camel-casing), blank, and a leading digit.
    let ds = run(
        "a.csv",
        "Name,name,,2nd address,Name\na,b,c,d,e\n",
    )
    .await;
    assert_eq!(names(&ds), [
        "name", "column2", "column3", "column4", "column5"
    ]);
    assert_eq!(values(&ds, "column5"), ["e"]);
    // A header that reads like a fallback name keeps it.
    let ds = run("a.csv", "Column 2,\na,b\n").await;
    assert_eq!(names(&ds), ["column2", "column2_"]);
}

#[tokio::test]
async fn columns_without_rows_and_ragged_columns_have_predicates() {
    let ds = run("a.csv", "A,B\n").await;
    assert_eq!(names(&ds), ["a", "b"]);
    let ds = run("a.csv", "A\n1\n2,3\n").await;
    assert_eq!(names(&ds), ["a", "column2"]);
    assert_eq!(values(&ds, "column2"), ["3"]);
}

#[tokio::test]
async fn keys_that_appear_later_in_json_have_predicates() {
    let ds = run(
        "a.json",
        r#"[{"first name": "x"}, {"first name": "y", "age": 4}]"#,
    )
    .await;
    assert_eq!(names(&ds), ["firstName", "age"]);
    assert_eq!(values(&ds, "age"), ["4"]);
}

const FILE: &str = r#"
source = "crm"
namespace = "https://example.org/crm/"
[[table]]
id = "t"
file = "*.csv"
[[table.column]]
column = "Label"
predicate = "name"
"#;

#[tokio::test]
async fn a_mapping_entry_overrides_the_generated_name() {
    let mapping = Mapping::parse(FILE)
        .unwrap()
        .with_all_columns(Some(NS.parse().unwrap()))
        .unwrap();
    let ds = run_with("a.csv", "Name,Label,X\n1,2,3\n", mapping).await;
    // `Label` has the entry's name and namespace, so `Name` cannot have it.
    assert_eq!(names(&ds), [
        "column1",
        "https://example.org/crm/name",
        "x"
    ]);
}

#[tokio::test]
async fn the_mapping_file_namespace_is_the_default() {
    let mapping = Mapping::parse(FILE).unwrap();
    let only_listed =
        run_with("a.csv", "Label,X\n2,3\n", mapping.clone()).await;
    assert_eq!(
        predicates(&only_listed).into_values().collect::<Vec<_>>(),
        ["https://example.org/crm/name"],
        "a mapped column links to its predicate without --all-columns too"
    );
    let all = mapping.with_all_columns(None).unwrap();
    let ds = run_with("a.csv", "Label,X\n2,3\n", all).await;
    assert_eq!(names(&ds), [
        "https://example.org/crm/name",
        "https://example.org/crm/x"
    ]);
    let no_namespace = Mapping::parse(
        "source = \"s\"\n[[table]]\nid = \"t\"\nfile = \"*\"\nkey = { column \
         = 1 }\n",
    )
    .unwrap();
    assert!(no_namespace.with_all_columns(None).is_err());
}

#[tokio::test]
async fn the_callers_activity_is_used_throughout() {
    let activity = "https://example.org/job/42";
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("a.csv");
    support::write(&input, "a\n1\n").await;
    let file = dir.path().join("raw.nq");
    Triplify::new(
        vec![input],
        Output::file(file.clone(), false).unwrap(),
    )
    .with_mapping(Some(Mapping::all_columns(NS.parse().unwrap())))
    .with_activity(Some(activity.parse().unwrap()))
    .run()
    .await
    .unwrap();
    let ds = load(&file).await;
    let node = NamedNode::new(activity).unwrap();
    let activities: Vec<_> = ds
        .iter()
        .filter(|q| {
            q.predicate == rdf::TYPE && q.object == prov::ACTIVITY.into()
        })
        .map(|q| q.subject.to_string())
        .collect();
    assert_eq!(activities, [node.to_string()], "none is minted");
    let generated: Vec<_> = ds
        .iter()
        .filter(|q| q.predicate == prov::WAS_GENERATED_BY)
        .collect();
    assert_eq!(
        generated.len(),
        3,
        "raw graph, mapped graph, output"
    );
    assert!(generated.iter().all(|q| q.object == node.as_ref().into()));
    let about = |p| {
        ds.iter()
            .filter(|q| q.subject == node.as_ref().into() && q.predicate == p)
            .count()
    };
    assert_eq!(about(prov::USED), 1);
    assert_eq!(about(prov::WAS_ASSOCIATED_WITH), 1);
    // Its start and end are the caller's to state.
    assert_eq!(about(prov::STARTED_AT_TIME), 0);
    assert_eq!(about(prov::ENDED_AT_TIME), 0);
    assert_eq!(
        ds.iter()
            .filter(|q| q.predicate == dcat::DISTRIBUTION_P)
            .count(),
        2
    );
}

#[tokio::test]
async fn the_command_line_needs_a_namespace_and_valid_iris() {
    let dir = tempfile::tempdir().unwrap();
    support::write(dir.path().join("a.csv"), "A\n1\n").await;
    let run = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_triplify"))
            .arg(dir.path())
            .args(args)
            .output()
            .unwrap();
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    };
    let (ok, _, err) = run(&["--all-columns"]);
    assert!(
        !ok && err.contains("--predicate-namespace"),
        "{err}"
    );
    assert!(!run(&["--predicate-namespace", NS]).0);
    assert!(!run(&["--activity", "not an iri"]).0);
    assert!(!run(&["--git-metadata", "x=commit"]).0);
    let (ok, nq, err) = run(&["--all-columns", "--predicate-namespace", NS]);
    assert!(ok, "{err}");
    assert!(nq.contains(&format!("<{NS}a> \"1\"")), "{nq}");
}
