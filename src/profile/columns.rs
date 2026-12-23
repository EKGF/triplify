//! The profiles of one source's views and columns.

use {
    super::{
        ColumnProfile,
        PersonalDataCheck,
        ProfileBudget,
        feed::{Feed, Finished, Setup},
        personal::{ColumnName, Suspect, Suspects},
    },
    crate::{
        emit::CellValue,
        iri::{ColumnNumber, ViewNumber},
        term::Node,
    },
    std::{collections::BTreeMap, sync::Arc},
};

/// Profiling of one source: the run's budget, the source's name for
/// warnings, and where columns that look like personal data are noted.
#[derive(Debug, Clone)]
pub struct SourceProfiling {
    setup:    Setup,
    source:   Arc<str>,
    suspects: Suspects,
}

impl SourceProfiling {
    pub fn new(budget: ProfileBudget, source: impl Into<Arc<str>>) -> Self {
        let personal = PersonalDataCheck::default();
        Self {
            setup:    Setup { budget, personal },
            source:   source.into(),
            suspects: Suspects::default(),
        }
    }

    /// What to do about columns that look like personal data; with
    /// [`PersonalDataCheck::Detect`] they are added to `suspects`.
    pub fn with_personal_data(
        mut self,
        check: PersonalDataCheck,
        suspects: Suspects,
    ) -> Self {
        self.setup.personal = check;
        self.suspects = suspects;
        self
    }

    pub fn view(&self, view: ViewNumber) -> ViewProfiles {
        ViewProfiles {
            names:    Names {
                source: Arc::clone(&self.source),
                view,
                labels: BTreeMap::new(),
            },
            feed:     Feed::new(self.setup.clone()),
            check:    self.setup.personal,
            suspects: self.suspects.clone(),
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
    names:    Names,
    feed:     Feed,
    check:    PersonalDataCheck,
    suspects: Suspects,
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
            names:    self.names,
            columns:  self.feed.finish().await?,
            check:    self.check,
            suspects: self.suspects,
        })
    }
}

/// The profiles of a view whose cells have all been profiled.
#[derive(Debug)]
pub struct FinishedProfiles {
    names:    Names,
    columns:  Finished,
    check:    PersonalDataCheck,
    suspects: Suspects,
}

impl FinishedProfiles {
    /// The finished profile of `column`, whose IRI is `node`. Omitted
    /// measures are logged, and so is what looks like personal data unless
    /// the data is known to contain it.
    pub fn column(
        &mut self,
        column: ColumnNumber,
        node: &Node,
    ) -> ColumnProfile {
        let profile = self.columns.take(column);
        if let Some(reason) = profile.omitted.reason() {
            self.names.report(column, &profile, reason);
        }
        if self.check == PersonalDataCheck::Detect {
            for finding in &profile.personal {
                let name = self.names.of(column);
                let suspect = Suspect::new(node.clone(), name, *finding);
                self.names.warn(&suspect);
                self.suspects.add(suspect);
            }
        }
        profile
    }

    /// Whether the data is known to contain personal data.
    pub fn is_known_personal(&self) -> bool {
        self.check == PersonalDataCheck::Known
    }
}

impl Names {
    fn of(&self, column: ColumnNumber) -> ColumnName {
        let header = self.labels.get(&column).map(|l| &**l);
        ColumnName::new(self.view, column, header)
    }

    #[cfg(feature = "standalone")]
    fn warn(&self, suspect: &Suspect) {
        tracing::warn!(
            "{}: {suspect}. If that is known, state it with --personal-data \
             known",
            self.source,
        );
    }

    #[cfg(not(feature = "standalone"))]
    fn warn(&self, _suspect: &Suspect) {}

    #[cfg(feature = "standalone")]
    fn report(
        &self,
        column: ColumnNumber,
        profile: &ColumnProfile,
        reason: super::OmissionReason,
    ) {
        tracing::warn!(
            "{}: {}: omitted the {} of the column profile: {reason}",
            self.source,
            self.of(column),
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
