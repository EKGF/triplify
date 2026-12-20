//! Suggested values take the same memory however many rows a view has.
//!
//! The only test in this file: it counts every allocation of the process.

use {
    std::{
        alloc::{GlobalAlloc, Layout, System},
        sync::atomic::{AtomicUsize, Ordering},
    },
    triplify::{
        emit::{CellValue, GraphEmitter, SourceEmitter},
        iri::{ColumnNumber, ContentDigest, RowNumber, SourceIris, ViewNumber},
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

const KIB: usize = 1 << 10;

/// One value of every kind of column that gets suggestions.
fn cells(row: u64) -> [String; 7] {
    let (minute, second) = (row / 60 % 60, row % 60);
    [
        row.to_string(),
        format!("{row}.25"),
        format!("{row}E-3"),
        format!("2026-12-{:02}", row % 31 + 1),
        format!("09:{minute:02}:{second:02}"),
        format!("2026-12-07 09:{minute:02}:{second:02}"),
        if row % 3 == 0 { "Y" } else { "N" }.to_owned(),
    ]
}

/// Peak heap while emitting a view of `rows` rows whose batches are dropped
/// at once, and the quads that came after its last row.
fn peak(rows: u64) -> (usize, u64) {
    let before = HEAP.live.load(Ordering::Relaxed);
    HEAP.peak.store(before, Ordering::Relaxed);
    let (tx, batches) = flume::unbounded();
    let iris = SourceIris::new(ContentDigest::new([1; 32]));
    let mut source =
        SourceEmitter::new(iris.clone(), GraphEmitter::new(iris.graph(), tx));
    let mut view = source.view(ViewNumber(1), None).unwrap();
    for row in (0..rows).map(RowNumber) {
        let cells = cells(row.0).map(CellValue::Text);
        view.row(row, row.0 + 1, &[]).unwrap();
        for (column, cell) in (1..).map(ColumnNumber).zip(&cells) {
            view.value(row, column, cell).unwrap();
        }
        view.out().flush_if_full_blocking().unwrap();
        batches.drain().for_each(drop);
    }
    view.out().flush_blocking().unwrap();
    batches.drain().for_each(drop);
    let mut suggestions = view.take_suggestions();
    let mut quads = 0;
    while view.emit_suggestions(&mut suggestions).unwrap() {
        view.out().flush_if_full_blocking().unwrap();
        quads += batches.drain().map(|b| b.quad_count()).sum::<u64>();
    }
    view.out().flush_blocking().unwrap();
    quads += batches.drain().map(|b| b.quad_count()).sum::<u64>();
    (HEAP.peak.load(Ordering::Relaxed) - before, quads)
}

#[test]
fn memory_does_not_grow_with_rows() {
    const ROWS: u64 = 25_000;
    let (small, small_quads) = peak(ROWS);
    let (large, large_quads) = peak(4 * ROWS);
    eprintln!(
        "peak {} KiB for {ROWS} rows, {} KiB for {} rows",
        small / KIB,
        large / KIB,
        4 * ROWS
    );
    // Every value, the datatype of every column, and the boolean texts.
    assert_eq!(small_quads, 7 * ROWS + 7 + 2);
    assert_eq!(large_quads, 7 * 4 * ROWS + 7 + 2);
    assert!(
        large < small + 64 * KIB,
        "grew from {} to {} KiB",
        small / KIB,
        large / KIB
    );
}
