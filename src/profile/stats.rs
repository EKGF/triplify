//! Streaming statistics of one column: moments and extremes.

use {
    super::reading::DecimalText,
    crate::term::{Datatype, Literal},
};

/// Streaming statistics over one numeric candidate.
#[derive(Debug, Default, Clone)]
pub(super) struct Moments {
    pub(super) n:    u64,
    pub(super) mean: f64,
    m2:              f64,
}

impl Moments {
    pub(super) fn push(&mut self, x: f64) {
        self.n += 1;
        let delta = x - self.mean;
        self.mean += delta / self.n as f64;
        self.m2 += delta * (x - self.mean);
    }

    pub(super) fn std(&self) -> Option<f64> {
        (self.n >= 2).then(|| (self.m2 / (self.n - 1) as f64).sqrt())
    }
}

/// Least and greatest value seen. Their literals are made only when the
/// profile is finished.
#[derive(Debug, Clone, Copy)]
pub(super) struct Extremes<K> {
    min: Option<K>,
    max: Option<K>,
}

impl<K> Default for Extremes<K> {
    fn default() -> Self { Self { min: None, max: None } }
}

/// Which extremes a value replaced.
#[derive(Debug, Clone, Copy)]
pub(super) struct Replaced {
    pub(super) min: bool,
    pub(super) max: bool,
}

impl<K: PartialOrd + Copy> Extremes<K> {
    /// Keep `key` if it is a new extreme; the first of equal values stays.
    pub(super) fn push(&mut self, key: K) -> Replaced {
        let min = self.min.is_none_or(|m| key < m);
        let max = self.max.is_none_or(|m| key > m);
        if min {
            self.min = Some(key);
        }
        if max {
            self.max = Some(key);
        }
        Replaced { min, max }
    }

    pub(super) fn literals(
        &self,
        literal: impl Fn(K) -> Literal,
    ) -> Option<(Literal, Literal)> {
        Some((literal(self.min?), literal(self.max?)))
    }
}

/// The extremes of decimal values, with the lexical form each was read in.
#[derive(Debug, Default)]
pub(super) struct DecimalExtremes {
    keys: Extremes<f64>,
    min:  String,
    max:  String,
}

impl DecimalExtremes {
    pub(super) fn push(&mut self, value: f64, text: DecimalText<'_>) {
        let replaced = self.keys.push(value);
        if replaced.min {
            text.write_into(&mut self.min);
        }
        if replaced.max {
            text.write_into(&mut self.max);
        }
    }

    pub(super) fn literals(&self) -> Option<(Literal, Literal)> {
        self.keys.min?;
        let typed = |t: &str| Literal::typed(t, Datatype::Decimal);
        Some((typed(&self.min), typed(&self.max)))
    }
}
