//! The numeric values of a column, kept for exact quartiles within the
//! run's profile budget.

use super::budget::{Meter, ProfileBudget};

/// One numeric value, tagged with the candidates it conforms to.
#[derive(Debug, Clone, Copy)]
pub(super) struct Sample {
    pub(super) value:   f64,
    pub(super) integer: bool,
    pub(super) decimal: bool,
}

/// Which samples a numeric datatype's quartiles are computed over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum NumericKind {
    Integer,
    Decimal,
    Double,
}

impl NumericKind {
    fn admits(self, s: &Sample) -> bool {
        match self {
            Self::Integer => s.integer,
            Self::Decimal => s.decimal,
            Self::Double => true,
        }
    }
}

#[derive(Debug)]
pub(super) enum Samples {
    Keeping { values: Vec<Sample>, meter: Meter },
    Dropped,
}

impl Samples {
    pub(super) fn new(budget: &ProfileBudget) -> Self {
        Self::Keeping { values: Vec::new(), meter: budget.meter() }
    }

    pub(super) fn push(&mut self, sample: Sample) {
        let Self::Keeping { values, meter } = self else {
            return;
        };
        if meter.dropped() {
            *self = Self::Dropped;
            return;
        }
        if values.len() == values.capacity() {
            let more = values.capacity().max(4);
            let bytes = (more * std::mem::size_of::<Sample>()) as u64;
            if !meter.grow(bytes) {
                *self = Self::Dropped;
                return;
            }
            values.reserve_exact(more);
        }
        values.push(sample);
    }

    pub(super) fn is_dropped(&self) -> bool {
        match self {
            Self::Keeping { meter, .. } => meter.dropped(),
            Self::Dropped => true,
        }
    }

    /// The 25th, 50th and 75th percentile of the samples of `kind`, sorted
    /// in place; none when dropped or there are none.
    pub(super) fn quartiles(self, kind: NumericKind) -> Option<[f64; 3]> {
        let Self::Keeping { mut values, meter } = self else {
            return None;
        };
        if meter.dropped() {
            return None;
        }
        values.retain(|s| kind.admits(s));
        if values.is_empty() {
            return None;
        }
        values.sort_unstable_by(|a, b| a.value.total_cmp(&b.value));
        Some([0.25, 0.5, 0.75].map(|p| Self::percentile(&values, p)))
    }

    /// Hyndman and Fan type 7: linear interpolation between closest ranks.
    fn percentile(sorted: &[Sample], p: f64) -> f64 {
        let h = (sorted.len() - 1) as f64 * p;
        let lo = h.floor() as usize;
        let hi = (lo + 1).min(sorted.len() - 1);
        let (lo_v, hi_v) = (sorted[lo].value, sorted[hi].value);
        lo_v + (h - lo as f64) * (hi_v - lo_v)
    }
}
