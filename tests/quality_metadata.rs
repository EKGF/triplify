//! The data is linked to its quality metadata, the run's graph, and an
//! input can have an IRI of the user's own (`--distribution`).

#![cfg(feature = "standalone")]

mod support;

use {
    oxrdf::{NamedNodeRef, TermRef},
    std::process::Command,
    support::{
        cli::{Run, private_texts},
        vocab::{dcat, dqv, raw, rdf},
    },
};

const IRI: &str = "https://data.example/distribution/orders";

/// The one object of `dqv:hasQualityMetadata`, typed `dqv:QualityMetadata`,
/// and its subject.
fn quality_link(run: &Run) -> (String, String) {
    let links: Vec<_> = run
        .data
        .iter()
        .filter(|q| q.predicate == dqv::HAS_QUALITY_METADATA)
        .collect();
    assert_eq!(links.len(), 1, "{}", run.text);
    let TermRef::NamedNode(graph) = links[0].object else {
        panic!("not an IRI")
    };
    assert_eq!(
        run.iri_of(graph, rdf::TYPE),
        Some(dqv::QUALITY_METADATA.as_str())
    );
    // The quality metadata is the graph the link is in: the run's graph.
    assert_eq!(links[0].graph_name.to_string(), graph.to_string());
    (
        links[0].subject.to_string(),
        graph.as_str().to_owned(),
    )
}

fn is_a(run: &Run, s: NamedNodeRef<'_>, class: NamedNodeRef<'_>) -> bool {
    run.data.iter().any(|q| {
        q.subject == s.into() &&
            q.predicate == rdf::TYPE &&
            q.object == class.into()
    })
}

#[tokio::test]
async fn one_input_links_to_the_quality_metadata_under_its_own_iri() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("orders.csv");
    support::write_below(&file, "id,contact\n1,a@example.org\n").await;
    let out = tempfile::tempdir().unwrap();
    let arg = format!("{}={IRI}", file.display());
    let run =
        Run::new(&file, out.path(), "nq", &["--distribution", &arg]).await;
    let (subject, _) = quality_link(&run);
    assert_eq!(subject, format!("<{IRI}>"));
    let iri = NamedNodeRef::new(IRI).unwrap();
    assert!(is_a(&run, iri, dcat::DISTRIBUTION));
    assert!(is_a(&run, iri, raw::FILE));
    // The path only found the input: it is not in the output.
    run.assert_omits(&private_texts(&[&file]).await);
}

#[tokio::test]
async fn several_inputs_link_through_a_dataset_of_them() {
    let dir = tempfile::tempdir().unwrap();
    support::write_below(&dir.path().join("a.csv"), "id\n1\n").await;
    support::write_below(&dir.path().join("b.csv"), "id\n2\n").await;
    let out = tempfile::tempdir().unwrap();
    let arg = format!("{}={IRI}", dir.path().join("a.csv").display());
    let run = Run::new(dir.path(), out.path(), "nq", &[
        "--distribution",
        &arg,
    ])
    .await;
    let (subject, _) = quality_link(&run);
    let inputs: Vec<String> = run
        .data
        .iter()
        .filter(|q| {
            q.subject.to_string() == subject &&
                q.predicate == dcat::DISTRIBUTION_P
        })
        .map(|q| q.object.to_string())
        .collect();
    assert_eq!(inputs.len(), 2);
    assert!(inputs.contains(&format!("<{IRI}>")));
}

#[tokio::test]
async fn a_distribution_that_names_no_input_fails_the_run() {
    let dir = tempfile::tempdir().unwrap();
    support::write_below(&dir.path().join("a.csv"), "id\n1\n").await;
    let out = tempfile::tempdir().unwrap();
    let missing = format!("{}={IRI}", dir.path().join("other.csv").display());
    let bad = Command::new(env!("CARGO_BIN_EXE_triplify"))
        .arg(dir.path())
        .arg("-o")
        .arg(out.path().join("raw.nq"))
        .args(["--distribution", &missing])
        .output()
        .unwrap();
    assert!(!bad.status.success());
    assert!(String::from_utf8_lossy(&bad.stderr).contains("names no input"));
    let syntax = Command::new(env!("CARGO_BIN_EXE_triplify"))
        .arg(dir.path())
        .args(["--distribution", "a.csv=not an iri"])
        .output()
        .unwrap();
    assert!(!syntax.status.success());
}
