//! Personal data in the run's own metadata is a SHACL warning that names
//! its kind, never its value.

#![cfg(feature = "standalone")]

mod support;

use {
    oxrdf::{NamedNodeRef, TermRef},
    std::path::Path,
    support::{
        cli::{Run, git},
        vocab::{prov, raw, rdf, sh},
    },
    triplify::personal_data::UNDECLARED_PERSONAL_DATA,
};

const EMAIL: &str = "ada@example.org";

/// The messages of the report, each checked to be a warning about
/// personal data on `path`.
fn warnings<'a>(run: &'a Run, path: NamedNodeRef<'_>) -> Vec<&'a str> {
    run.data
        .iter()
        .filter(|q| {
            q.predicate == rdf::TYPE && q.object == sh::VALIDATION_RESULT.into()
        })
        .filter(|q| run.object(q.subject, sh::RESULT_PATH) == Some(path.into()))
        .map(|q| {
            assert_eq!(
                run.iri_of(q.subject, sh::RESULT_SEVERITY),
                Some(sh::WARNING.as_str())
            );
            assert_eq!(
                run.iri_of(q.subject, sh::SOURCE_CONSTRAINT_COMPONENT),
                Some(UNDECLARED_PERSONAL_DATA.as_str())
            );
            assert!(run.object(q.subject, sh::VALUE).is_none());
            run.text_of(q.subject, sh::RESULT_MESSAGE).unwrap()
        })
        .collect()
}

fn host() -> Option<String> {
    let name = gethostname::gethostname().to_string_lossy().into_owned();
    let short = name.split('.').next()?.to_owned();
    (!short.is_empty() && short != "localhost").then_some(short)
}

async fn input(dir: &Path) {
    support::write_below(&dir.join("x.csv"), "id\n1\n").await;
}

#[tokio::test]
async fn a_recorded_path_with_an_email_address_and_host_name_is_reported() {
    let root = tempfile::tempdir().unwrap();
    let mut dir = root.path().join(EMAIL);
    let host = host();
    if let Some(host) = &host {
        dir = dir.join(host);
    }
    input(&dir).await;
    let out = tempfile::tempdir().unwrap();
    let run = Run::new(&dir, out.path(), "nq", &[]).await;
    assert!(
        !run.has(sh::RESULT),
        "no path written, nothing to report"
    );
    let run = Run::new(&dir, out.path(), "nq", &["--record-paths=hash"]).await;
    assert!(!run.has(sh::RESULT));
    let run = Run::new(&dir, out.path(), "nq", &["--record-paths"]).await;
    let report = run.subject_with(sh::RESULT).unwrap();
    assert_eq!(
        run.iri_of(report, rdf::TYPE),
        Some(sh::VALIDATION_REPORT.as_str())
    );
    let Some(TermRef::Literal(conforms)) = run.object(report, sh::CONFORMS)
    else {
        panic!("no sh:conforms")
    };
    assert_eq!(conforms.value(), "false");
    let messages = warnings(&run, prov::AT_LOCATION);
    // On Windows the temporary directory is below C:\Users\<account>,
    // which adds findings of its own.
    assert!(messages.iter().any(|m| m.contains("an e-mail address")));
    if host.is_some() {
        assert!(
            messages
                .iter()
                .any(|m| m.contains("the name of this machine"))
        );
    }
    for m in &messages {
        assert!(!m.contains(EMAIL) && !m.contains("ada"), "{m}");
        if let Some(host) = &host {
            assert!(
                !m.to_lowercase().contains(&host.to_lowercase()),
                "{m}"
            );
        }
    }
}

#[tokio::test]
async fn an_email_address_in_a_git_remote_is_reported_by_default() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("clone");
    input(&dir).await;
    git(&dir, &["init", "-q"]);
    git(&dir, &[
        "remote",
        "add",
        "origin",
        "https://git.example.org/ada@example.org/r.git",
    ]);
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-q", "-m", "x"]);
    let out = tempfile::tempdir().unwrap();
    let run = Run::new(&dir, out.path(), "nq", &[]).await;
    assert_eq!(warnings(&run, raw::GIT_REPOSITORY).len(), 1);
}
