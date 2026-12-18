//! `.triplifyignore` files, in .gitignore syntax, decide which files are
//! sources, and can re-include files that .gitignore excludes.

use {
    oxrdf::Dataset,
    oxrdfio::{RdfFormat, RdfParser},
    triplify::{Triplify, checksum::ChecksumMode, vocab::raw, writer::Output},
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
    std::fs::write(dir.join("orders.json"), r#"[{"id": 1}]"#).unwrap();
    std::fs::write(dir.join("package.json"), r#"{"name": "app"}"#).unwrap();
    std::fs::create_dir(dir.join("logs")).unwrap();
    std::fs::write(dir.join("logs/run.csv"), "a\n1\n").unwrap();
    std::fs::write(dir.join("generated.csv"), "b\n2\n").unwrap();
    std::fs::write(dir.join(".gitignore"), "generated.csv\n").unwrap();
    std::fs::write(
        dir.join(".triplifyignore"),
        "package.json\nlogs/\n!generated.csv\n",
    )
    .unwrap();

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
        .for_slice(&std::fs::read(&file).unwrap())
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
