//! One memory budget for every column profile of a run.
//!
//! Each expensive measure of a column (its distinct values, its numeric
//! values for quartiles) holds a [`Meter`]. A meter takes memory from the
//! [`ProfileBudget`] ahead of need, a quarter of what it holds up to
//! [`CHUNK`] at a time, so most values touch no shared state while a column
//! with few values holds little.
//! When the budget is spent, the meters that hold the most are told to drop
//! their measure: the memory counts as returned at once, and each such
//! measure frees it at its column's next value, or when its view ends.

use {
    super::memory::ProfileMemory,
    std::sync::{
        Arc,
        Mutex,
        Weak,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    },
};

/// The most a meter takes from the budget ahead of need.
pub(super) const CHUNK: u64 = 64 << 10;

/// What a meter's takings are rounded up to.
const STEP: u64 = 1 << 10;

/// The memory budget shared by all column profiles of a run. Cloning it
/// shares it.
#[derive(Debug, Clone)]
pub struct ProfileBudget {
    ledger: Arc<Ledger>,
}

#[derive(Debug)]
struct Ledger {
    limit:  u64,
    used:   AtomicU64,
    /// Every meter that may hold memory; dropped ones are pruned lazily.
    meters: Mutex<Vec<Weak<Charge>>>,
}

/// What one meter holds of the budget, and whether it must let go.
#[derive(Debug, Default)]
struct Charge {
    reserved: AtomicU64,
    dropped:  AtomicBool,
}

impl ProfileBudget {
    pub fn new(memory: ProfileMemory) -> Self {
        Self {
            ledger: Arc::new(Ledger {
                limit:  memory.bytes().get(),
                used:   AtomicU64::new(0),
                meters: Mutex::new(Vec::new()),
            }),
        }
    }

    /// The budget, in bytes.
    pub fn limit(&self) -> u64 { self.ledger.limit }

    /// What the meters hold now, in bytes.
    pub fn used(&self) -> u64 { self.ledger.used.load(Relaxed) }

    /// A meter for one expensive measure of one column.
    pub(super) fn meter(&self) -> Meter {
        let charge = Arc::new(Charge::default());
        let mut meters = self.ledger.lock();
        if meters.len() >= 64 && meters.len().is_power_of_two() {
            meters.retain(|m| m.strong_count() > 0);
        }
        meters.push(Arc::downgrade(&charge));
        drop(meters);
        Meter { budget: self.clone(), charge, needed: 0, held: 0 }
    }

    fn try_take(&self, bytes: u64) -> bool {
        let limit = self.ledger.limit;
        self.ledger
            .used
            .try_update(Relaxed, Relaxed, |used| {
                used.checked_add(bytes).filter(|&n| n <= limit)
            })
            .is_ok()
    }

    /// Tell the meters that hold the most to drop their measures until
    /// `bytes` more fit with an eighth of the budget to spare, then take
    /// them. Sparing some means a full budget is not sorted out again at
    /// every next value. False when even dropping every measure does not
    /// make room.
    fn make_room(&self, bytes: u64) -> bool {
        // Held throughout, so that two columns do not both drop measures
        // for the same shortfall.
        let meters = self.ledger.lock();
        if self.try_take(bytes) {
            return true;
        }
        // bounded: one entry per column measure currently profiled.
        let mut live: Vec<Arc<Charge>> = meters
            .iter()
            .filter_map(Weak::upgrade)
            .filter(|c| !c.dropped.load(Relaxed))
            .collect();
        live.sort_unstable_by_key(|c| {
            std::cmp::Reverse(c.reserved.load(Relaxed))
        });
        let limit = self.ledger.limit;
        let target = limit - limit / 8;
        for charge in live {
            if self.used().saturating_add(bytes) <= target {
                break;
            }
            charge.dropped.store(true, Relaxed);
            self.give_back(charge.reserved.swap(0, Relaxed));
        }
        drop(meters);
        self.try_take(bytes)
    }

    fn give_back(&self, bytes: u64) {
        if bytes > 0 {
            self.ledger.used.fetch_sub(bytes, Relaxed);
        }
    }
}

impl Ledger {
    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Weak<Charge>>> {
        // A panic while holding this lock leaves only weak references.
        self.meters
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// The share of the budget one expensive measure of one column holds.
#[derive(Debug)]
pub(super) struct Meter {
    budget: ProfileBudget,
    charge: Arc<Charge>,
    /// What the measure is estimated to take, in bytes.
    needed: u64,
    /// What this meter took from the budget, as far as it knows.
    held:   u64,
}

impl Meter {
    /// Whether the measure must drop its values: the budget asked, or it
    /// could not grow.
    pub(super) fn dropped(&self) -> bool { self.charge.dropped.load(Relaxed) }

    /// The measure now needs `bytes` more. False when it must drop its
    /// values instead.
    pub(super) fn grow(&mut self, bytes: u64) -> bool {
        self.needed += bytes;
        if self.needed > self.held {
            let ahead = (self.held / 4).min(CHUNK);
            let more =
                (self.needed - self.held).max(ahead).div_ceil(STEP) * STEP;
            if !(self.budget.try_take(more) || self.budget.make_room(more)) {
                self.charge.dropped.store(true, Relaxed);
                return false;
            }
            self.charge.reserved.fetch_add(more, Relaxed);
            self.held += more;
        }
        !self.dropped()
    }
}

impl Drop for Meter {
    fn drop(&mut self) {
        self.budget.give_back(self.charge.reserved.swap(0, Relaxed));
    }
}

#[cfg(test)]
mod tests {
    use {super::*, std::num::NonZeroU64};

    fn budget(chunks: u64) -> ProfileBudget {
        ProfileBudget::new(ProfileMemory::from_bytes(
            NonZeroU64::new(chunks * CHUNK).unwrap(),
        ))
    }

    #[test]
    fn meters_take_ahead_of_need_and_give_back_when_dropped() {
        let b = budget(4);
        let mut m = b.meter();
        assert!(m.grow(1));
        assert_eq!(b.used(), STEP);
        assert!(m.grow(STEP));
        assert_eq!(b.used(), 2 * STEP);
        assert!(m.grow(CHUNK));
        assert_eq!(b.used(), 2 * STEP + CHUNK);
        drop(m);
        assert_eq!(b.used(), 0);
    }

    #[test]
    fn a_full_budget_drops_the_largest_measure_first() {
        let b = budget(4);
        let (mut big, mut small, mut new) = (b.meter(), b.meter(), b.meter());
        assert!(big.grow(3 * CHUNK));
        assert!(small.grow(CHUNK));
        assert!(new.grow(CHUNK));
        assert!(big.dropped());
        assert!(!small.dropped() && !new.dropped());
        assert_eq!(b.used(), 2 * CHUNK);
        drop(big);
        assert_eq!(b.used(), 2 * CHUNK, "already given back");
    }

    #[test]
    fn a_measure_larger_than_the_budget_drops_itself() {
        let b = budget(2);
        let mut m = b.meter();
        assert!(!m.grow(3 * CHUNK));
        assert!(m.dropped());
        drop(m);
        assert_eq!(b.used(), 0);
    }
}
