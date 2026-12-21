//! Stopping a run whose store does not take, or does not answer, the
//! output: the request is cancelled and its connection dropped, and the
//! store never sees a body that looks complete.

#![cfg(all(unix, feature = "standalone"))]

mod support;

use {
    std::{
        fmt::Write as _,
        io::Read as _,
        path::Path,
        process::{Child, Command, Stdio},
        time::{Duration, Instant},
    },
    support::{Seen, Silence, SilentStore},
    tokio::io::AsyncWriteExt as _,
    triplify::gsp::{GspDelivery, GspEndpoint, GspGraph, GspTarget, GspUpload},
};

/// How long a stopped run may take to end.
const PROMPTLY: Duration = Duration::from_secs(10);

/// Far more output than a stalled connection can hold.
async fn big_sources(dir: &Path) {
    let mut csv = String::from("a,b,c\n");
    for r in 0..200_000 {
        writeln!(csv, "{r},{},same", r % 13).unwrap();
    }
    for file in 0..4 {
        support::write(dir.join(format!("{file}.csv")), &csv).await;
    }
}

async fn small_source(dir: &Path) {
    support::write(
        dir.join("people.csv"),
        "id,name\n1,Alice\n2,Bob\n",
    )
    .await;
}

fn spawn(input: &Path, store: &str, stream: bool) -> Child {
    let mut command = Command::new(env!("CARGO_BIN_EXE_triplify"));
    if stream {
        command.arg("--gsp-stream");
    }
    command
        .args(["-o", store])
        .arg(input)
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

fn interrupt(run: &Child) {
    let kill = Command::new("kill")
        .args(["-INT", &run.id().to_string()])
        .status();
    assert!(kill.unwrap().success());
}

/// The exit code and the error message of a run that must end promptly.
async fn ends_promptly(mut run: Child) -> (Option<i32>, String) {
    let started = Instant::now();
    while started.elapsed() < PROMPTLY {
        if let Some(status) = run.try_wait().unwrap() {
            let mut stderr = String::new();
            run.stderr
                .take()
                .unwrap()
                .read_to_string(&mut stderr)
                .unwrap();
            return (status.code(), stderr);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    run.kill().unwrap();
    panic!("still running {PROMPTLY:?} after the signal");
}

fn assert_interrupted(outcome: (Option<i32>, String)) {
    let (code, stderr) = outcome;
    assert_eq!(code, Some(130), "{stderr}");
    assert!(
        stderr.contains("interrupted; the output is incomplete"),
        "{stderr}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_interrupt_ends_a_stream_to_a_store_that_never_reads() {
    let input = tempfile::tempdir().unwrap();
    big_sources(input.path()).await;
    let store = SilentStore::start(Silence::NeverReads).await;
    let run = spawn(input.path(), &store.url(), true);
    // Long enough to fill every buffer on the way to the store.
    tokio::time::sleep(Duration::from_secs(3)).await;
    interrupt(&run);
    assert_interrupted(ends_promptly(run).await);
    let seen = store.finish().await;
    assert_eq!(seen, Seen { complete: false, closed: true });
}

#[tokio::test(flavor = "multi_thread")]
async fn an_interrupt_ends_a_stream_to_a_store_that_never_answers() {
    let input = tempfile::tempdir().unwrap();
    small_source(input.path()).await;
    let store = SilentStore::start(Silence::NeverAnswers).await;
    let run = spawn(input.path(), &store.url(), true);
    store.received().await;
    interrupt(&run);
    assert_interrupted(ends_promptly(run).await);
    assert!(store.finish().await.closed);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_interrupt_ends_a_post_to_a_store_that_never_answers() {
    let input = tempfile::tempdir().unwrap();
    small_source(input.path()).await;
    let store = SilentStore::start(Silence::NeverAnswers).await;
    let run = spawn(input.path(), &store.url(), false);
    store.received().await;
    interrupt(&run);
    assert_interrupted(ends_promptly(run).await);
    assert!(store.finish().await.closed);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_buffered_post_to_a_store_that_never_reads_is_cancelled() {
    let input = tempfile::tempdir().unwrap();
    big_sources(input.path()).await;
    let store = SilentStore::start(Silence::NeverReads).await;
    let run = spawn(input.path(), &store.url(), false);
    // The output is buffered first, then posted to a store that takes
    // nothing of it.
    store.accepted().await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    interrupt(&run);
    assert_interrupted(ends_promptly(run).await);
    let seen = store.finish().await;
    assert_eq!(seen, Seen { complete: false, closed: true });
}

/// A run that failed while its request was held up by the store: the
/// request ends at once, and what the store got is not a complete body.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_run_cancels_a_request_the_store_does_not_take() {
    let store = SilentStore::start(Silence::NeverReads).await;
    let endpoint: GspEndpoint = store.url().parse().unwrap();
    let target = GspTarget::new(
        endpoint,
        None::<GspGraph>,
        GspDelivery::Streamed,
        None,
    )
    .unwrap();
    let mut upload = GspUpload::start(&target, "application/n-quads")
        .await
        .unwrap();
    let mut writer = upload.writer();
    let block = vec![b'x'; 1 << 16];
    let held_up = loop {
        let write = tokio::time::timeout(
            Duration::from_millis(500),
            writer.write_all(&block),
        );
        if write.await.is_err() {
            break true;
        }
    };
    assert!(held_up);
    // The run failed halfway: the writer is gone, then the upload aborted.
    drop(writer);
    let aborted = tokio::time::timeout(PROMPTLY, upload.abort()).await;
    assert!(aborted.expect("abort waited for the store").is_none());
    let seen = store.finish().await;
    assert_eq!(seen, Seen { complete: false, closed: true });
}
