//! Measures a profile leaves out, and why.

use {
    crate::{term::NodeRef, vocab::raw},
    std::fmt,
};

/// An expensive measure, which a profile omits rather than approximates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Measure {
    /// `raw:unique`.
    Unique,
    /// `raw:top` and `raw:freq`.
    Top,
    /// `raw:percentile25`, `raw:percentile50` and `raw:percentile75`.
    Quartiles,
}

impl Measure {
    /// The properties that state this measure.
    pub fn properties(self) -> &'static [NodeRef<'static>] {
        match self {
            Self::Unique => &[raw::UNIQUE],
            Self::Top => &[raw::TOP, raw::FREQ],
            Self::Quartiles => &[raw::P25, raw::P50, raw::P75],
        }
    }
}

impl fmt::Display for Measure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Unique => "distinct value count",
            Self::Top => "most frequent value and its frequency",
            Self::Quartiles => "quartiles",
        })
    }
}

/// Why a measure was omitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OmissionReason {
    /// The run's profile memory budget (`--profile-memory`) was spent, and
    /// this column's values for the measure held the most of it.
    MemoryBudget,
}

impl OmissionReason {
    /// The `raw:OmissionReason` individual that states this reason.
    pub fn term(self) -> NodeRef<'static> {
        match self {
            Self::MemoryBudget => raw::MEMORY_BUDGET_REACHED,
        }
    }
}

impl fmt::Display for OmissionReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MemoryBudget => {
                f.write_str(
                    "the profile memory budget was reached (raise it with \
                     --profile-memory)",
                )
            },
        }
    }
}

/// The measures one column's profile omits; all for the same reason.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Omitted {
    distinct:  bool,
    quartiles: bool,
}

impl Omitted {
    pub(super) fn new(distinct: bool, quartiles: bool) -> Self {
        Self { distinct, quartiles }
    }

    pub fn is_empty(self) -> bool { !self.distinct && !self.quartiles }

    pub fn measures(self) -> impl Iterator<Item = Measure> {
        let distinct = self.distinct.then_some([Measure::Unique, Measure::Top]);
        distinct
            .into_iter()
            .flatten()
            .chain(self.quartiles.then_some(Measure::Quartiles))
    }

    /// The properties of every omitted measure.
    pub fn properties(self) -> impl Iterator<Item = NodeRef<'static>> {
        self.measures().flat_map(|m| m.properties().iter().copied())
    }

    pub fn reason(self) -> Option<OmissionReason> {
        (!self.is_empty()).then_some(OmissionReason::MemoryBudget)
    }
}

impl fmt::Display for Omitted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, m) in self.measures().enumerate() {
            if i > 0 {
                f.write_str(", ")?;
            }
            write!(f, "{m}")?;
        }
        Ok(())
    }
}
