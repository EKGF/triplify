//! The columns of a run that look like personal data.

use {
    super::{PersonalFinding, PersonalKind},
    crate::{
        emit::Node,
        iri::{ColumnNumber, ViewNumber},
    },
    std::{
        fmt,
        sync::{Arc, Mutex, PoisonError},
    },
};

/// A column that looks like personal data.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Suspect {
    /// The column's IRI. First, so that suspects sort by it.
    pub node:    Node,
    pub finding: PersonalFinding,
    name:        ColumnName,
}

impl Suspect {
    pub(in crate::profile) fn new(
        node: Node,
        name: ColumnName,
        finding: PersonalFinding,
    ) -> Self {
        Self { node, finding, name }
    }
}

impl fmt::Display for Suspect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.name, self.finding)
    }
}

/// How messages name a column.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(in crate::profile) struct ColumnName {
    view:   ViewNumber,
    column: ColumnNumber,
    header: Option<Box<str>>,
}

impl ColumnName {
    /// A header that itself looks like personal data is left out: in a file
    /// without a header row it is the first value.
    pub(in crate::profile) fn new(
        view: ViewNumber,
        column: ColumnNumber,
        header: Option<&str>,
    ) -> Self {
        let header = header
            .filter(|h| PersonalKind::of_text(h).is_none())
            .map(Into::into);
        Self { view, column, header }
    }
}

impl fmt::Display for ColumnName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "view {}, column {}",
            self.view.0, self.column.0
        )?;
        match &self.header {
            Some(header) => write!(f, " ({header})"),
            None => Ok(()),
        }
    }
}

/// Collects a run's suspect columns for its quality report.
#[derive(Debug, Clone, Default)]
pub struct Suspects {
    // bounded: one per suspect column and kind, a few hundred bytes each;
    // like the run's list of sources.
    found: Arc<Mutex<Vec<Suspect>>>,
}

impl Suspects {
    pub(in crate::profile) fn add(&self, suspect: Suspect) {
        // A panicking writer has failed the run already.
        self.found
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(suspect);
    }

    /// The suspects, in the order of their columns' IRIs: sources finish in
    /// any order.
    pub fn sorted(&self) -> Vec<Suspect> {
        let mut all = self
            .found
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        all.sort_unstable();
        all
    }
}
