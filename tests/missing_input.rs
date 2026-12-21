//! An input that cannot be read is a failed run, not an empty one.

mod support;

use std::process::{Command, Output};

fn triplify(args: &[&std::ffi::OsStr]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_triplify"))
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn a_path_that_does_not_exist_fails_the_run_and_is_named() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("no-such-dir");
    let out = triplify(&[missing.as_os_str()]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("no-such-dir"), "{stderr}");
    assert!(stderr.contains("1 source(s) failed"), "{stderr}");
}

#[tokio::test]
async fn a_missing_path_fails_the_run_beside_one_that_exists() {
    let dir = tempfile::tempdir().unwrap();
    let good = dir.path().join("good.csv");
    support::write(&good, "a\n1\n").await;
    let missing = dir.path().join("typo.csv");
    for args in [[&good, &missing], [&missing, &good]] {
        let out = triplify(&args.map(|p| p.as_os_str()));
        assert_eq!(out.status.code(), Some(1));
    }
}

#[test]
fn an_empty_directory_is_not_a_failure() {
    let dir = tempfile::tempdir().unwrap();
    assert!(triplify(&[dir.path().as_os_str()]).status.success());
}
