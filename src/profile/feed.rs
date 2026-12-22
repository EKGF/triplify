//! Feeds a view's cells to its column profiles: on the reader's thread
//! while the view is small, and on profiler threads beyond that, so that
//! profiling a large view does not slow its reader down.
//!
//! The reader hands its cells over in batches of fixed size; when a
//! profiler falls behind, the reader waits at its next [`Feed::flush`], as
//! it waits for the writer.

use {
    super::{
        ColumnProfile,
        ColumnProfiler,
        PersonalDataCheck,
        ProfileBudget,
        worker::Workers,
    },
    crate::{emit::CellValue, iri::ColumnNumber},
};

/// Cells profiled on the reader's thread before profiling moves to a
/// thread of its own.
const INLINE_CELLS: u64 = 1 << 16;

/// The cells of one batch, and the text they may hold.
const BATCH_CELLS: usize = 4096;
const BATCH_BYTES: usize = 1 << 20;

/// What every column of a run is profiled with.
#[derive(Debug, Clone)]
pub(super) struct Setup {
    pub(super) budget:   ProfileBudget,
    pub(super) personal: PersonalDataCheck,
}

impl Setup {
    fn profiler(&self) -> ColumnProfiler {
        ColumnProfiler::new(&self.budget).with_personal_data(self.personal)
    }
}

/// The profilers of a view's columns.
#[derive(Debug)]
pub(super) struct Columns {
    setup: Setup,
    /// Index `c - 1` holds column `c`'s profiler, once it has a cell.
    // bounded: one profiler per column of the view.
    list: Vec<Option<ColumnProfiler>>,
    /// The text of a typed cell's literal.
    text:  String,
}

impl Columns {
    pub(super) fn new(setup: Setup) -> Self {
        Self { setup, list: Vec::new(), text: String::new() }
    }

    pub(super) fn index(column: ColumnNumber) -> usize {
        let index = column.0.checked_sub(1).expect("column numbers start at 1");
        index as usize
    }

    pub(super) fn observe(&mut self, column: ColumnNumber, cell: &CellValue) {
        let index = Self::index(column);
        if index >= self.list.len() {
            self.list.resize_with(index + 1, || None);
        }
        let profiler =
            self.list[index].get_or_insert_with(|| self.setup.profiler());
        profiler.observe(cell, cell.literal_in(&mut self.text));
    }

    /// How many columns have profilers, at most.
    pub(super) fn width(&self) -> usize { self.list.len() }

    /// Deal the profilers out into `shares`: column `c` goes to share
    /// `(c - 1) % shares`.
    pub(super) fn split(self, shares: usize) -> Vec<Self> {
        let mut parts: Vec<Self> =
            (0..shares).map(|_| Self::new(self.setup.clone())).collect();
        for (index, profiler) in self.list.into_iter().enumerate() {
            let part = &mut parts[index % shares];
            if part.list.len() <= index {
                part.list.resize_with(index + 1, || None);
            }
            part.list[index] = profiler;
        }
        parts
    }

    /// Finish every profile; on a profiler thread, beside the others.
    pub(super) fn finish(self) -> Finished {
        let list = self
            .list
            .into_iter()
            .map(|p| p.map(ColumnProfiler::finish))
            .collect();
        Finished { setup: self.setup, list }
    }
}

/// The finished profiles of a view's columns.
#[derive(Debug)]
pub(super) struct Finished {
    setup: Setup,
    // bounded: one profile per column of the view.
    list:  Vec<Option<ColumnProfile>>,
}

impl Finished {
    /// Take over the profiles of `other`, of other columns.
    pub(super) fn merge(&mut self, other: Self) {
        for (index, profile) in other.list.into_iter().enumerate() {
            if let Some(profile) = profile {
                if self.list.len() <= index {
                    self.list.resize_with(index + 1, || None);
                }
                self.list[index] = Some(profile);
            }
        }
    }

    /// The profile of `column`; that of a column without cells if it has
    /// none.
    pub(super) fn take(&mut self, column: ColumnNumber) -> ColumnProfile {
        self.list
            .get_mut(Columns::index(column))
            .and_then(Option::take)
            .unwrap_or_else(|| self.setup.profiler().finish())
    }
}

/// Cells on their way to the profiler.
#[derive(Debug, Default)]
pub(super) struct Batch {
    // bounded: BATCH_CELLS cells and BATCH_BYTES of text.
    pub(super) cells: Vec<(ColumnNumber, CellValue)>,
    bytes:            usize,
}

impl Batch {
    pub(super) fn push(&mut self, column: ColumnNumber, cell: CellValue) {
        if let CellValue::Text(t) | CellValue::Decimal(t) = &cell {
            self.bytes += t.len();
        }
        self.cells.push((column, cell));
    }

    pub(super) fn is_full(&self) -> bool {
        self.cells.len() >= BATCH_CELLS || self.bytes >= BATCH_BYTES
    }

    pub(super) fn clear(&mut self) {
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
    Threaded(Workers),
    /// Only while changing from one to the other.
    Moving,
}

impl Feed {
    pub(super) fn new(setup: Setup) -> Self {
        Self::Inline { columns: Columns::new(setup), seen: 0 }
    }

    /// Profile `cell` of `column`, now or once its batch is sent.
    pub(super) fn push(&mut self, column: ColumnNumber, cell: CellValue) {
        match self {
            Self::Inline { columns, seen } => {
                columns.observe(column, &cell);
                *seen += 1;
            },
            Self::Threaded(w) => w.push(column, cell),
            Self::Moving => unreachable!("a feed is moved within one call"),
        }
    }

    /// Hand a full batch to the profiler thread, starting it when the view
    /// has grown large; waits while the profiler is behind.
    pub(super) async fn flush(&mut self) -> anyhow::Result<()> {
        self.start_if_large()?;
        if let Self::Threaded(w) = self {
            w.send_full().await?;
        }
        Ok(())
    }

    /// [`Self::flush`] for a reader on a thread of its own.
    pub(super) fn flush_blocking(&mut self) -> anyhow::Result<()> {
        self.start_if_large()?;
        if let Self::Threaded(w) = self {
            w.send_full_blocking()?;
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
        *self = Self::Threaded(Workers::start(columns)?);
        Ok(())
    }

    /// The profiles, once every cell is profiled.
    pub(super) async fn finish(self) -> anyhow::Result<Finished> {
        match self {
            Self::Inline { columns, .. } => Ok(columns.finish()),
            Self::Threaded(w) => w.finish().await,
            Self::Moving => unreachable!("a feed is moved within one call"),
        }
    }
}

#[cfg(test)]
mod tests {
    use {super::*, crate::profile::ProfileMemory, std::num::NonZeroU64};

    /// Enough rows of five columns to move profiling onto threads; each
    /// column must come back with every one of its cells counted.
    #[tokio::test]
    async fn threads_profile_every_cell_of_their_columns() {
        let budget = ProfileBudget::new(ProfileMemory::from_mib(
            NonZeroU64::new(64).unwrap(),
        ));
        let mut feed = Feed::new(Setup {
            budget:   budget.clone(),
            personal: PersonalDataCheck::Detect,
        });
        let rows = INLINE_CELLS / 5 * 3;
        for r in 0..rows {
            for c in 1..=5 {
                let cell = CellValue::Integer((r % (c * 10)) as i64);
                feed.push(ColumnNumber(c as u32), cell);
            }
            feed.flush().await.unwrap();
        }
        assert!(matches!(feed, Feed::Threaded(_)));
        let mut columns = feed.finish().await.unwrap();
        for c in 1..=5 {
            let p = columns.take(ColumnNumber(c as u32));
            assert_eq!(
                (p.count, p.unique),
                (rows, Some(c * 10)),
                "column {c}"
            );
        }
        assert_eq!(budget.used(), 0);
    }
}
