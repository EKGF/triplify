//! The profiles of one source's views and columns.

use {
    super::{ColumnProfile, ColumnProfiler, ProfileBudget},
    crate::iri::{ColumnNumber, ViewNumber},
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
            source: self.clone(),
            view,
            columns: BTreeMap::new(),
            labels: BTreeMap::new(),
        }
    }
}

/// The profiles of one view's columns.
#[derive(Debug)]
pub struct ViewProfiles {
    source:  SourceProfiling,
    view:    ViewNumber,
    // bounded: one profiler per column of the view.
    columns: BTreeMap<ColumnNumber, ColumnProfiler>,
    // bounded: one header per column of the view.
    labels:  BTreeMap<ColumnNumber, Box<str>>,
}

impl ViewProfiles {
    /// The profiler of `column`.
    pub fn column(&mut self, column: ColumnNumber) -> &mut ColumnProfiler {
        let budget = &self.source.budget;
        self.columns
            .entry(column)
            .or_insert_with(|| ColumnProfiler::new(budget))
    }

    /// Remember a column's header, to name it when a measure is omitted.
    pub fn label(&mut self, column: ColumnNumber, header: &str) {
        self.labels.insert(column, header.into());
    }

    /// The finished profile of `column`; omitted measures are reported.
    pub fn finish(&mut self, column: ColumnNumber) -> ColumnProfile {
        let profile = match self.columns.remove(&column) {
            Some(p) => p.finish(),
            None => ColumnProfiler::new(&self.source.budget).finish(),
        };
        if let Some(reason) = profile.omitted.reason() {
            self.report(column, &profile, reason);
        }
        profile
    }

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
            self.source.source,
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
