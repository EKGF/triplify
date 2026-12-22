//! Feeds a view's cells to its column profiles: on the reader's thread
//! while the view is small, and on a thread of its own beyond that, so that
//! profiling a large view does not slow its reader down.
//!
//! The reader hands its cells over in batches of fixed size, through a
//! queue of [`QUEUED`] batches; when the profiler falls behind, the reader
//! waits at its next [`Feed::flush`], as it waits for the writer.

use {
    super::{ColumnProfiler, ProfileBudget},
    crate::{emit::CellValue, iri::ColumnNumber},
    anyhow::Context as _,
};

/// Cells profiled on the reader's thread before profiling moves to a
/// thread of its own.
const INLINE_CELLS: u64 = 1 << 16;

/// The cells of one batch, and the text they may hold.
const BATCH_CELLS: usize = 4096;
const BATCH_BYTES: usize = 1 << 20;

/// Batches waiting for the profiler beside the one being filled.
const QUEUED: usize = 2;

/// The profilers of a view's columns.
#[derive(Debug)]
pub(super) struct Columns {
    budget: ProfileBudget,
    /// Index `c - 1` holds column `c`'s profiler, once it has a cell.
    // bounded: one profiler per column of the view.
    list: Vec<Option<ColumnProfiler>>,
    /// The text of a typed cell's literal.
    text:   String,
}

impl Columns {
    pub(super) fn new(budget: ProfileBudget) -> Self {
        Self { budget, list: Vec::new(), text: String::new() }
    }

    fn index(column: ColumnNumber) -> usize {
        let index = column.0.checked_sub(1).expect("column numbers start at 1");
        index as usize
    }

    fn observe(&mut self, column: ColumnNumber, cell: &CellValue) {
        let index = Self::index(column);
        if index >= self.list.len() {
            self.list.resize_with(index + 1, || None);
        }
        let budget = &self.budget;
        let profiler =
            self.list[index].get_or_insert_with(|| ColumnProfiler::new(budget));
        profiler.observe(cell, cell.literal_in(&mut self.text));
    }

    /// The profiler of `column`, which has seen all its cells.
    pub(super) fn take(&mut self, column: ColumnNumber) -> ColumnProfiler {
        self.list
            .get_mut(Self::index(column))
            .and_then(Option::take)
            .unwrap_or_else(|| ColumnProfiler::new(&self.budget))
    }
}

/// Cells on their way to the profiler.
#[derive(Debug, Default)]
struct Batch {
    // bounded: BATCH_CELLS cells and BATCH_BYTES of text.
    cells: Vec<(ColumnNumber, CellValue)>,
    bytes: usize,
}

impl Batch {
    fn push(&mut self, column: ColumnNumber, cell: CellValue) {
        if let CellValue::Text(t) | CellValue::Decimal(t) = &cell {
            self.bytes += t.len();
        }
        self.cells.push((column, cell));
    }

    fn is_full(&self) -> bool {
        self.cells.len() >= BATCH_CELLS || self.bytes >= BATCH_BYTES
    }

    fn clear(&mut self) {
        self.cells.clear();
        self.bytes = 0;
    }
}

/// Where a view's cells are profiled.
#[derive(Debug)]
pub(super) enum Feed {
    Inline {
        columns: Columns,
        seen:    u64,
    },
    Threaded(Worker),
    /// Only while changing from one to the other.
    Moving,
}

/// The profiler thread of a view, and the batch being filled for it.
#[derive(Debug)]
pub(super) struct Worker {
    batch: Batch,
    work:  flume::Sender<Batch>,
    empty: flume::Receiver<Batch>,
    done:  flume::Receiver<Columns>,
}

impl Feed {
    pub(super) fn new(budget: ProfileBudget) -> Self {
        Self::Inline { columns: Columns::new(budget), seen: 0 }
    }

    /// Profile `cell` of `column`, now or once its batch is sent.
    pub(super) fn push(&mut self, column: ColumnNumber, cell: CellValue) {
        match self {
            Self::Inline { columns, seen } => {
                columns.observe(column, &cell);
                *seen += 1;
            },
            Self::Threaded(w) => w.batch.push(column, cell),
            Self::Moving => unreachable!("a feed is moved within one call"),
        }
    }

    /// Hand a full batch to the profiler thread, starting it when the view
    /// has grown large; waits while the profiler is behind.
    pub(super) async fn flush(&mut self) -> anyhow::Result<()> {
        self.start_if_large()?;
        if let Self::Threaded(w) = self &&
            w.batch.is_full()
        {
            let batch = w.next_batch();
            w.work
                .send_async(batch)
                .await
                .ok()
                .context(Worker::STOPPED)?;
        }
        Ok(())
    }

    /// [`Self::flush`] for a reader on a thread of its own.
    pub(super) fn flush_blocking(&mut self) -> anyhow::Result<()> {
        self.start_if_large()?;
        if let Self::Threaded(w) = self &&
            w.batch.is_full()
        {
            let batch = w.next_batch();
            w.work.send(batch).ok().context(Worker::STOPPED)?;
        }
        Ok(())
    }

    fn start_if_large(&mut self) -> anyhow::Result<()> {
        if !matches!(self, Self::Inline { seen, .. } if *seen >= INLINE_CELLS) {
            return Ok(());
        }
        let Self::Inline { columns, .. } =
            std::mem::replace(self, Self::Moving)
        else {
            unreachable!("checked above");
        };
        *self = Self::Threaded(Worker::start(columns)?);
        Ok(())
    }

    /// The profilers, once they have seen every cell.
    pub(super) async fn finish(self) -> anyhow::Result<Columns> {
        match self {
            Self::Inline { columns, .. } => Ok(columns),
            Self::Threaded(w) => w.finish().await,
            Self::Moving => unreachable!("a feed is moved within one call"),
        }
    }
}

impl Worker {
    const STOPPED: &str = "the column profiler stopped";

    fn start(columns: Columns) -> anyhow::Result<Self> {
        let (work, work_rx) = flume::bounded::<Batch>(QUEUED);
        let (empty_tx, empty) = flume::bounded::<Batch>(QUEUED + 1);
        let (done_tx, done) = flume::bounded::<Columns>(1);
        std::thread::Builder::new()
            .name("triplify-profile".into())
            .spawn(move || {
                let mut columns = columns;
                for mut batch in work_rx.iter() {
                    for (column, cell) in batch.cells.drain(..) {
                        columns.observe(column, &cell);
                    }
                    batch.clear();
                    // A full queue of empty batches only means the reader
                    // allocates a new one.
                    let _ = empty_tx.try_send(batch);
                }
                // The view may have been abandoned: then nobody waits.
                let _ = done_tx.send(columns);
            })
            .context("cannot start the column profiler")?;
        Ok(Self { batch: Batch::default(), work, empty, done })
    }

    /// The full batch, replaced by an empty one.
    fn next_batch(&mut self) -> Batch {
        let empty = self.empty.try_recv().unwrap_or_default();
        std::mem::replace(&mut self.batch, empty)
    }

    async fn finish(mut self) -> anyhow::Result<Columns> {
        if !self.batch.cells.is_empty() {
            let batch = std::mem::take(&mut self.batch);
            self.work
                .send_async(batch)
                .await
                .ok()
                .context(Self::STOPPED)?;
        }
        let Self { work, done, .. } = self;
        drop(work);
        done.recv_async().await.ok().context(Self::STOPPED)
    }
}
