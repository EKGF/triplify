//! A slow output holds up the readers: nothing piles up in memory.
//!
//! The only test in this file: it counts every allocation of the process.

#![cfg(feature = "standalone")]

mod support;

use {
    std::{
        alloc::{GlobalAlloc, Layout, System},
        fmt::Write as _,
        path::Path,
        sync::atomic::{AtomicUsize, Ordering},
        time::Duration,
    },
    support::StallingStore,
    triplify::{
        Triplify,
        gsp::{GspDelivery, GspTarget},
        writer::Output,
    },
};

/// Live and peak heap bytes.
struct Counting {
    live: AtomicUsize,
    peak: AtomicUsize,
}

// SAFETY: every call is forwarded unchanged to the system allocator.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let live = self.live.fetch_add(layout.size(), Ordering::Relaxed) +
            layout.size();
        self.peak.fetch_max(live, Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        self.live.fetch_sub(layout.size(), Ordering::Relaxed);
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static HEAP: Counting = Counting {
    live: AtomicUsize::new(0),
    peak: AtomicUsize::new(0),
};

const MIB: usize = 1 << 20;
const FILES: usize = 6;
const ROWS: usize = 9_000;

async fn sources(dir: &Path) {
    for file in 0..FILES {
        let mut csv = String::from("a,b,c,d,e\n");
        for r in 0..ROWS {
            writeln!(csv, "{file},{r},{},same,{}", r % 13, ROWS - r).unwrap();
        }
        support::write(dir.join(format!("{file}.csv")), csv).await;
    }
}

/// While the store takes nothing, every file waits with its own buffers full.
/// All of the output still arrives, one whole statement after the other.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stalled_output_stops_the_readers() {
    let input = tempfile::tempdir().unwrap();
    sources(input.path()).await;
    let store = StallingStore::start(MIB).await;
    let target = GspTarget::new(
        store.url().parse().unwrap(),
        None,
        GspDelivery::Streamed,
        None,
    )
    .unwrap();
    let before = HEAP.live.load(Ordering::Relaxed);
    HEAP.peak.store(before, Ordering::Relaxed);
    let run = tokio::spawn(
        Triplify::new(
            vec![input.path().to_owned()],
            Output::to_store(target, false),
        )
        .run(),
    );
    store.stalled().await;
    // Long enough to produce everything, if anything still did.
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(!run.is_finished());
    let (mut heap, mut idle) = (HEAP.live.load(Ordering::Relaxed), 0);
    while idle < 5 {
        tokio::time::sleep(Duration::from_millis(200)).await;
        let now = HEAP.live.load(Ordering::Relaxed);
        idle = if now <= heap { idle + 1 } else { 0 };
        heap = now;
    }
    let peak = HEAP.peak.load(Ordering::Relaxed) - before;
    let body = store.release().await;
    let summary = run.await.unwrap().unwrap();
    assert_eq!(
        (summary.sources, summary.failed),
        (FILES as u64, 0)
    );
    eprintln!(
        "peak {} MiB for {} MiB",
        peak / MIB,
        body.len() / MIB
    );
    assert!(body.len() > 200 * MIB, "{} bytes", body.len());
    // Four buffers of 1 MiB for each file, and what reading and sending
    // take.
    assert!(
        peak < (5 * FILES + 16) * MIB,
        "{} MiB",
        peak / MIB
    );
    let text = String::from_utf8(body).unwrap();
    let lines: Vec<&str> = text.split_terminator('\n').collect();
    assert_eq!(lines.len() as u64, summary.quads);
    for line in lines {
        assert!(
            line.starts_with('<') &&
                line.ends_with("> .") &&
                line.matches("> <http").count() >= 1,
            "{line}"
        );
    }
}
