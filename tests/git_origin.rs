//! A file in a Git work tree is named by its repository, when that is on
//! another host, and never by a path on this machine unless asked.

#![cfg(feature = "standalone")]

mod support;

use {
    std::path::{Path, PathBuf},
    support::{
        cli::{FORMATS, Run, git, head, private_texts},
        vocab::{dcat, prov, raw},
    },
};

const FILE: &str = "data/a b/é.csv";
const ENCODED: &str = "data/a%20b/%C3%A9.csv";

/// A work tree with `FILE` committed and `remote` as its origin.
async fn repo(remote: Option<&str>) -> (tempfile::TempDir, PathBuf) {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("clone of acme");
    support::write_below(&dir.join(FILE), "id\n1\n").await;
    git(&dir, &["init", "-q"]);
    if let Some(remote) = remote {
        git(&dir, &["remote", "add", "origin", remote]);
    }
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-q", "-m", "data"]);
    (root, dir)
}

async fn run(dir: &Path, ext: &str, args: &[&str]) -> (Run, tempfile::TempDir) {
    let out = tempfile::tempdir().unwrap();
    let run = Run::new(dir, out.path(), ext, args).await;
    (run, out)
}

#[tokio::test]
async fn a_forge_remote_gives_a_pinned_download_url_without_credentials() {
    let (root, dir) = repo(Some(
        "https://alice:ghp_secret@github.com/o/r.git",
    ))
    .await;
    let commit = head(&dir);
    let private = private_texts(&[root.path(), &dir]).await;
    for ext in FORMATS {
        let (run, _out) = run(&dir, ext, &[]).await;
        run.assert_omits(&private);
        assert!(
            !run.text.contains("alice") && !run.text.contains("ghp_secret")
        );
        let s = run.subject_with(raw::GIT_COMMIT).unwrap();
        assert_eq!(
            run.text_of(s, raw::GIT_REPOSITORY),
            Some("https://github.com/o/r.git")
        );
        assert_eq!(
            run.iri_of(s, prov::WAS_DERIVED_FROM),
            Some("https://github.com/o/r.git")
        );
        assert_eq!(
            run.text_of(s, raw::GIT_COMMIT),
            Some(commit.as_str())
        );
        assert_eq!(run.text_of(s, raw::GIT_PATH), Some(FILE));
        assert_eq!(run.text_of(s, raw::GIT_MODIFIED), Some("false"));
        assert_eq!(
            run.iri_of(s, dcat::DOWNLOAD_URL),
            Some(
                format!(
                    "https://raw.githubusercontent.com/o/r/{commit}/{ENCODED}"
                )
                .as_str()
            )
        );
        assert!(!run.has(prov::AT_LOCATION));
    }
}

#[tokio::test]
async fn an_scp_remote_is_kept_but_is_no_iri() {
    let (_root, dir) = repo(Some("git@gitlab.com:g/sub/r.git")).await;
    let commit = head(&dir);
    let (run, _out) = run(&dir, "nq", &[]).await;
    let s = run.subject_with(raw::GIT_COMMIT).unwrap();
    assert_eq!(
        run.text_of(s, raw::GIT_REPOSITORY),
        Some("gitlab.com:g/sub/r.git")
    );
    assert!(run.object(s, prov::WAS_DERIVED_FROM).is_none());
    assert_eq!(
        run.iri_of(s, dcat::DOWNLOAD_URL),
        Some(
            format!("https://gitlab.com/g/sub/r/-/raw/{commit}/{ENCODED}")
                .as_str()
        )
    );
}

#[tokio::test]
async fn another_host_is_recorded_without_a_download_url() {
    let (_root, dir) = repo(Some("https://git.example.org/o/r.git")).await;
    let (run, _out) = run(&dir, "nq", &[]).await;
    let s = run.subject_with(raw::GIT_COMMIT).unwrap();
    assert_eq!(
        run.text_of(s, raw::GIT_REPOSITORY),
        Some("https://git.example.org/o/r.git")
    );
    assert!(!run.has(dcat::DOWNLOAD_URL));
}

#[tokio::test]
async fn a_changed_or_untracked_file_has_no_download_url() {
    let (_root, dir) = repo(Some("https://github.com/o/r.git")).await;
    support::write(dir.join(FILE), "id\n2\n").await;
    support::write(dir.join("new.csv"), "id\n3\n").await;
    let (run, _out) = run(&dir, "nq", &[]).await;
    let modified: Vec<_> = run
        .data
        .iter()
        .filter(|q| q.predicate == raw::GIT_MODIFIED)
        .map(|q| q.object.to_string())
        .collect();
    assert_eq!(modified.len(), 2);
    assert!(
        modified.iter().all(|m| m.starts_with("\"true\"")),
        "{modified:?}"
    );
    assert!(!run.has(dcat::DOWNLOAD_URL));
}

#[tokio::test]
async fn a_repository_without_a_network_remote_is_local_detail() {
    for remote in [
        None,
        Some("/srv/git/acme.git"),
        Some("file:///srv/git/acme.git"),
    ] {
        let (root, dir) = repo(remote).await;
        let private = private_texts(&[root.path(), &dir]).await;
        for args in [&[][..], &["--record-paths=hash"]] {
            let (run, _out) = run(&dir, "nq", args).await;
            run.assert_omits(&private);
            assert!(!run.has(raw::GIT_COMMIT), "{remote:?} {args:?}");
            assert!(
                !run.has(raw::GIT_REPOSITORY),
                "{remote:?} {args:?}"
            );
            assert!(
                !run.text.contains("/srv/git"),
                "{remote:?} {args:?}"
            );
        }
        let (run, _out) = run(&dir, "nq", &["--record-paths=full"]).await;
        let s = run.subject_with(raw::GIT_COMMIT).unwrap();
        assert_eq!(run.text_of(s, raw::GIT_PATH), Some(FILE));
        assert_eq!(run.text_of(s, raw::GIT_REPOSITORY), remote);
        assert!(run.object(s, prov::WAS_DERIVED_FROM).is_none());
        assert!(!run.has(dcat::DOWNLOAD_URL));
    }
}

#[tokio::test]
async fn outside_a_work_tree_there_is_no_git_origin() {
    let root = tempfile::tempdir().unwrap();
    support::write(root.path().join("a.csv"), "id\n1\n").await;
    let (run, _out) = run(root.path(), "nq", &["--record-paths"]).await;
    assert!(!run.has(raw::GIT_COMMIT));
    assert!(!run.has(raw::GIT_REPOSITORY));
}
