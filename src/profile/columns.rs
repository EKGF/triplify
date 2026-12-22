//! The profiles of one source's views and columns.

use {
    super::{
        ColumnProfile,
        ProfileBudget,
        feed::{Columns, Feed},
    },
    crate::{
        emit::CellValue,
        iri::{ColumnNumber, ViewNumber},
    },
    std::{collections::BTreeMap, sync::Arc},
};

/// Profiling of one source: the run's budget, and the source's name for
/// stating which measures were omitted.
#[derive(Debug, Clone)]
pub struct SourceProfiling {
    budget: ProfileBudget,
    source: Arc<str>,
}

impl SourceProfiling {
    pub fn new(budget: ProfileBudget, source: impl Into<Arc<str>>) -> Self {
        Self { budget, source: source.into() }
    }

    pub fn view(&self, view: ViewNumber) -> ViewProfiles {
        ViewProfiles {
            names: Names {
                source: Arc::clone(&self.source),
                view,
                labels: BTreeMap::new(),
            },
            feed:  Feed::new(self.budget.clone()),
        }
    }
}

/// What names a view's columns in warnings.
#[derive(Debug)]
#[cfg_attr(
    not(feature = "standalone"),
    expect(dead_code, reason = "only the command logs warnings")
)]
struct Names {
    source: Arc<str>,
    view:   ViewNumber,
    // bounded: one header per column of the view.
    labels: BTreeMap<ColumnNumber, Box<str>>,
}

/// The profiles of one view's columns, while its cells are read.
#[derive(Debug)]
pub struct ViewProfiles {
    names: Names,
    feed:  Feed,
}

impl ViewProfiles {
    /// Profile a cell of `column`; [`CellValue::Null`] for a cell that was
    /// not captured.
    pub fn push(&mut self, column: ColumnNumber, cell: CellValue) {
        self.feed.push(column, cell);
    }

    /// Remember a column's header, to name it when a measure is omitted.
    pub fn label(&mut self, column: ColumnNumber, header: &str) {
        self.names.labels.insert(column, header.into());
    }

    /// Hand the cells over to be profiled when enough are waiting; call
    /// after every row.
    pub async fn flush(&mut self) -> anyhow::Result<()> {
        self.feed.flush().await
    }

    /// [`Self::flush`] for a reader on a thread of its own.
    pub fn flush_blocking(&mut self) -> anyhow::Result<()> {
        self.feed.flush_blocking()
    }

    /// Wait until every cell is profiled.
    pub async fn finish(self) -> anyhow::Result<FinishedProfiles> {
        Ok(FinishedProfiles {
            names:   self.names,
            columns: self.feed.finish().await?,
        })
    }
}

/// The profiles of a view whose cells have all been profiled.
#[derive(Debug)]
pub struct FinishedProfiles {
    names:   Names,
    columns: Columns,
}

impl FinishedProfiles {
    /// The finished profile of `column`; omitted measures are reported.
    pub fn column(&mut self, column: ColumnNumber) -> ColumnProfile {
        let profile = self.columns.take(column).finish();
        if let Some(reason) = profile.omitted.reason() {
            self.names.report(column, &profile, reason);
        }
        profile
    }
}

impl Names {
    #[cfg(feature = "standalone")]
    fn report(
        &self,
        column: ColumnNumber,
        profile: &ColumnProfile,
        reason: super::OmissionReason,
    ) {
        let label = self
            .labels
            .get(&column)
            .map(|l| format!(" ({l})"))
            .unwrap_or_default();
        tracing::warn!(
            "{}: view {}, column {}{label}: omitted the {} of the column \
             profile: {reason}",
            self.source,
            self.view.0,
            column.0,
            profile.omitted,
        );
    }

    #[cfg(not(feature = "standalone"))]
    fn report(
        &self,
        _column: ColumnNumber,
        _profile: &ColumnProfile,
        _reason: super::OmissionReason,
    ) {
    }
}
