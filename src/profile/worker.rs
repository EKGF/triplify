//! The profiler threads of a large view. Its columns are dealt out over a
//! few threads, each fed batches of its columns' cells through a queue of
//! [`QUEUED`] batches.

use {
    super::feed::{Batch, Columns, Finished},
    crate::{emit::CellValue, iri::ColumnNumber},
    anyhow::Context as _,
};

/// Batches waiting for a profiler beside the one being filled.
const QUEUED: usize = 2;

/// The most profiler threads one view gets.
const MAX_THREADS: usize = 4;

/// The profiler threads of one view.
#[derive(Debug)]
pub(super) struct Workers {
    // bounded: at most MAX_THREADS.
    workers: Vec<Worker>,
}

/// One profiler thread, and the batch being filled for it.
#[derive(Debug)]
struct Worker {
    batch: Batch,
    work:  flume::Sender<Batch>,
    empty: flume::Receiver<Batch>,
    done:  flume::Receiver<Finished>,
}

impl Workers {
    const STOPPED: &str = "the column profiler stopped";

    /// Profile the columns from now on with one thread for every two
    /// columns, up to [`MAX_THREADS`].
    pub(super) fn start(columns: Columns) -> anyhow::Result<Self> {
        let threads = columns.width().div_ceil(2).clamp(1, MAX_THREADS);
        let workers = columns
            .split(threads)
            .into_iter()
            .map(Worker::start)
            .collect::<anyhow::Result<_>>()?;
        Ok(Self { workers })
    }

    fn worker(&mut self, column: ColumnNumber) -> &mut Worker {
        let n = self.workers.len();
        &mut self.workers[Columns::index(column) % n]
    }

    pub(super) fn push(&mut self, column: ColumnNumber, cell: CellValue) {
        self.worker(column).batch.push(column, cell);
    }

    /// Send every full batch, waiting while its profiler is behind.
    pub(super) async fn send_full(&mut self) -> anyhow::Result<()> {
        for w in &mut self.workers {
            if w.batch.is_full() {
                let batch = w.next_batch();
                w.work.send_async(batch).await.ok().context(Self::STOPPED)?;
            }
        }
        Ok(())
    }

    /// [`Self::send_full`] for a reader on a thread of its own.
    pub(super) fn send_full_blocking(&mut self) -> anyhow::Result<()> {
        for w in &mut self.workers {
            if w.batch.is_full() {
                let batch = w.next_batch();
                w.work.send(batch).ok().context(Self::STOPPED)?;
            }
        }
        Ok(())
    }

    /// Every profiler, once all cells are profiled.
    pub(super) async fn finish(self) -> anyhow::Result<Finished> {
        let mut all: Option<Finished> = None;
        for w in self.workers {
            let columns = w.finish().await?;
            match &mut all {
                Some(all) => all.merge(columns),
                None => all = Some(columns),
            }
        }
        all.context("a view has at least one profiler")
    }
}

impl Worker {
    fn start(columns: Columns) -> anyhow::Result<Self> {
        let (work, work_rx) = flume::bounded::<Batch>(QUEUED);
        let (empty_tx, empty) = flume::bounded::<Batch>(QUEUED + 1);
        let (done_tx, done) = flume::bounded::<Finished>(1);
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
                let _ = done_tx.send(columns.finish());
            })
            .context("cannot start the column profiler")?;
        Ok(Self { batch: Batch::default(), work, empty, done })
    }

    /// The full batch, replaced by an empty one.
    fn next_batch(&mut self) -> Batch {
        let empty = self.empty.try_recv().unwrap_or_default();
        std::mem::replace(&mut self.batch, empty)
    }

    async fn finish(mut self) -> anyhow::Result<Finished> {
        if !self.batch.cells.is_empty() {
            let batch = std::mem::take(&mut self.batch);
            self.work
                .send_async(batch)
                .await
                .ok()
                .context(Workers::STOPPED)?;
        }
        let Self { work, done, .. } = self;
        drop(work);
        done.recv_async().await.ok().context(Workers::STOPPED)
    }
}
