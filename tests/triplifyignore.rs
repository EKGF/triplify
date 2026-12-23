//! `.triplifyignore` files, in .gitignore syntax, decide which files are
//! sources, and can re-include files that .gitignore excludes.

mod support;

use {
    oxrdf::Dataset,
    oxrdfio::{RdfFormat, RdfParser},
    support::vocab::raw,
    triplify::{Triplify, checksum::ChecksumMode, writer::Output},
};

#[tokio::test]
async fn ignored_files_are_not_sources_and_negation_overrides_gitignore() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    // .gitignore only applies inside a git repository.
    let git = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(dir)
        .status()
        .unwrap();
    assert!(git.success());
    support::write(dir.join("orders.json"), r#"[{"id": 1}]"#).await;
    support::write(dir.join("package.json"), r#"{"name": "app"}"#).await;
    async_fs_io::create_dir(dir.join("logs")).await.unwrap();
    support::write(dir.join("logs/run.csv"), "a\n1\n").await;
    support::write(dir.join("generated.csv"), "b\n2\n").await;
    support::write(dir.join(".gitignore"), "generated.csv\n").await;
    support::write(
        dir.join(".triplifyignore"),
        "package.json\nlogs/\n!generated.csv\n",
    )
    .await;

    let out = tempfile::tempdir().unwrap();
    let file = out.path().join("raw.nq");
    let summary = Triplify::new(
        vec![dir.to_owned()],
        Output::file(file.clone(), false)
            .unwrap()
            .with_checksum(ChecksumMode::None),
    )
    .run()
    .await
    .unwrap();
    let ds: Dataset = RdfParser::from_format(RdfFormat::NQuads)
        .for_slice(&support::read(&file).await)
        .collect::<Result<_, _>>()
        .unwrap();
    let mut names: Vec<String> = ds
        .iter()
        .filter(|q| q.predicate == raw::FILE_NAME)
        .map(|q| {
            match q.object {
                oxrdf::TermRef::Literal(l) => l.value().to_owned(),
                o => o.to_string(),
            }
        })
        .collect();
    names.sort();
    assert_eq!(
        names,
        ["generated.csv", "orders.json"],
        "{summary:?}"
    );
}
