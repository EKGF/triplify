//! Stopping a run whose pipelines all wait for the output.

#![cfg(all(unix, feature = "standalone"))]

mod support;

use {
    std::{
        fmt::Write as _,
        io::Write as _,
        path::Path,
        process::{Child, Command},
        time::Duration,
    },
    support::StallingStore,
};

/// A zip of CSV files, which is extracted into the temporary directory, and
/// a file that is read as it is.
async fn sources(dir: &Path) {
    let mut csv = String::from("a,b,c\n");
    for r in 0..5_000 {
        writeln!(csv, "{r},{},same", r % 13).unwrap();
    }
    support::write(dir.join("plain.csv"), &csv).await;
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for member in 0..30 {
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file(format!("{member}.csv"), options).unwrap();
        zip.write_all(format!("{csv}{member},,\n").as_bytes())
            .unwrap();
    }
    let bytes = zip.finish().unwrap().into_inner();
    support::write(dir.join("members.zip"), bytes).await;
}

async fn exit_code(mut run: Child) -> Option<i32> {
    for _ in 0..600 {
        if let Some(status) = run.try_wait().unwrap() {
            return status.code();
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    run.kill().unwrap();
    panic!("still running 30 s after the signal");
}

#[tokio::test]
async fn a_signal_ends_waiting_pipelines_and_removes_their_files() {
    let input = tempfile::tempdir().unwrap();
    sources(input.path()).await;
    let scratch = tempfile::tempdir().unwrap();
    let store = StallingStore::start(1 << 20).await;
    let run = Command::new(env!("CARGO_BIN_EXE_triplify"))
        .args(["--gsp-stream", "-o", &store.url()])
        .arg(input.path())
        .env("TMPDIR", scratch.path())
        .spawn()
        .unwrap();
    store.stalled().await;
    let kill = Command::new("kill")
        .args(["-INT", &run.id().to_string()])
        .status();
    assert!(kill.unwrap().success());
    // The store takes nothing more, and the run does not wait for it.
    assert_eq!(exit_code(run).await, Some(130));
    store.close().await;
    let left = support::entries(scratch.path()).await;
    assert!(left.is_empty(), "left {left:?} behind");
}
