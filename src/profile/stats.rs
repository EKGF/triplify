//! Streaming statistics of one column: moments and extremes.

use oxrdf::Literal;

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

/// Least and greatest value seen, each with its literal.
#[derive(Debug, Clone)]
pub(super) struct Extremes<K: PartialOrd> {
    min: Option<(K, Literal)>,
    max: Option<(K, Literal)>,
}

impl<K: PartialOrd + Clone> Default for Extremes<K> {
    fn default() -> Self { Self { min: None, max: None } }
}

impl<K: PartialOrd + Clone> Extremes<K> {
    pub(super) fn push(&mut self, key: K, literal: impl FnOnce() -> Literal) {
        let below = self.min.as_ref().is_none_or(|(m, _)| key < *m);
        let above = self.max.as_ref().is_none_or(|(m, _)| key > *m);
        if below || above {
            let lit = literal();
            if below {
                self.min = Some((key.clone(), lit.clone()));
            }
            if above {
                self.max = Some((key, lit));
            }
        }
    }

    pub(super) fn literals(&self) -> Option<(Literal, Literal)> {
        Some((
            self.min.as_ref()?.1.clone(),
            self.max.as_ref()?.1.clone(),
        ))
    }
}
