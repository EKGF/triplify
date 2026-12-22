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

/// A sample's candidates, one bit each, beside its value.
const INTEGER: u8 = 1;
const DECIMAL: u8 = 2;

impl NumericKind {
    fn admits_flags(self, flags: u8) -> bool {
        match self {
            Self::Integer => flags & INTEGER != 0,
            Self::Decimal => flags & DECIMAL != 0,
            Self::Double => true,
        }
    }
}

impl Sample {
    fn flags(self) -> u8 {
        (u8::from(self.integer) * INTEGER) | (u8::from(self.decimal) * DECIMAL)
    }
}

#[derive(Debug)]
pub(super) enum Samples {
    Keeping { values: Vec<f64>, flags: Vec<u8>, meter: Meter },
    Dropped,
}

impl Samples {
    /// What one sample takes: its value and its flags.
    const BYTES: u64 = std::mem::size_of::<f64>() as u64 + 1;

    pub(super) fn new(budget: &ProfileBudget) -> Self {
        Self::Keeping {
            values: Vec::new(),
            flags:  Vec::new(),
            meter:  budget.meter(),
        }
    }

    pub(super) fn push(&mut self, sample: Sample) {
        let Self::Keeping { values, flags, meter } = self else {
            return;
        };
        if meter.dropped() {
            *self = Self::Dropped;
            return;
        }
        if values.len() == values.capacity() {
            let more = values.capacity().max(4);
            if !meter.grow(more as u64 * Self::BYTES) {
                *self = Self::Dropped;
                return;
            }
            values.reserve_exact(more);
            flags.reserve_exact(values.capacity() - flags.len());
        }
        values.push(sample.value);
        flags.push(sample.flags());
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
        let Self::Keeping { mut values, flags, meter } = self else {
            return None;
        };
        if meter.dropped() {
            return None;
        }
        let mut kept = 0;
        for i in 0..values.len() {
            if kind.admits_flags(flags[i]) {
                values[kept] = values[i];
                kept += 1;
            }
        }
        values.truncate(kept);
        if values.is_empty() {
            return None;
        }
        values.sort_unstable_by(f64::total_cmp);
        Some([0.25, 0.5, 0.75].map(|p| Self::percentile(&values, p)))
    }

    /// Hyndman and Fan type 7: linear interpolation between closest ranks.
    fn percentile(sorted: &[f64], p: f64) -> f64 {
        let h = (sorted.len() - 1) as f64 * p;
        let lo = h.floor() as usize;
        let hi = (lo + 1).min(sorted.len() - 1);
        sorted[lo] + (h - lo as f64) * (sorted[hi] - sorted[lo])
    }
}
