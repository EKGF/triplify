//! `--canonical` sorts in its memory budget, however large the dataset is.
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
    },
    triplify::{Triplify, writer::Output},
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

/// Peak heap while capturing a CSV of `rows` rows, and the output size.
async fn peak(dir: &Path, rows: usize) -> (usize, u64) {
    let input = dir.join(format!("{rows}.csv"));
    let mut csv = String::from("a,b,c,d,e\n");
    for r in 0..rows {
        writeln!(csv, "{r},{},{},same,{}", r * 7, r % 13, rows - r).unwrap();
    }
    support::write(&input, csv).await;
    let out = dir.join(format!("{rows}.nq"));
    let output = Output::file(out.clone(), true)
        .unwrap()
        .with_sort_memory("16".parse().unwrap());
    let before = HEAP.live.load(Ordering::Relaxed);
    HEAP.peak.store(before, Ordering::Relaxed);
    let summary = Triplify::new(vec![input], output).run().await.unwrap();
    assert_eq!((summary.sources, summary.failed), (1, 0));
    let peak = HEAP.peak.load(Ordering::Relaxed) - before;
    (
        peak,
        async_fs_io::metadata(&out).await.unwrap().len(),
    )
}

#[tokio::test]
async fn memory_stays_within_the_budget() {
    let dir = tempfile::tempdir().unwrap();
    let (small, small_output) = peak(dir.path(), 5_000).await;
    let (large, large_output) = peak(dir.path(), 20_000).await;
    eprintln!(
        "peak {} MiB for {} MiB, {} MiB for {} MiB",
        small / MIB,
        small_output / MIB as u64,
        large / MIB,
        large_output / MIB as u64,
    );
    assert!(
        large_output > 60 * MIB as u64,
        "more than fits the budget"
    );
    // The sort's 16 MiB, and the batches on their way to it.
    assert!(large < 56 * MIB, "{} MiB", large / MIB);
    assert!(
        large < small + 8 * MIB,
        "grew from {} to {} MiB",
        small / MIB,
        large / MIB
    );
}
