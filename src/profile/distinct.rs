//! The distinct values of a column and how often each occurs, within the
//! run's profile budget.

use {
    super::budget::{Meter, ProfileBudget},
    crate::vocab::xsd,
    oxrdf::{Literal, LiteralRef},
    std::{
        borrow::Borrow,
        collections::HashMap,
        fmt::Write as _,
        hash::{Hash, Hasher},
    },
};

type Map = HashMap<Key, u64, foldhash::fast::RandomState>;

/// Every distinct literal of a column with its frequency, or nothing once
/// the budget asked for its memory back.
#[derive(Debug)]
pub(super) enum DistinctValues {
    Counting { map: Map, meter: Meter, table: u64 },
    Dropped,
}

impl DistinctValues {
    pub(super) fn new(budget: &ProfileBudget) -> Self {
        Self::Counting {
            map:   Map::default(),
            meter: budget.meter(),
            table: 0,
        }
    }

    pub(super) fn observe(&mut self, literal: LiteralRef<'_>) {
        let Self::Counting { map, meter, table } = self else {
            return;
        };
        if meter.dropped() {
            *self = Self::Dropped;
            return;
        }
        if let Some(n) = map.get_mut(&literal as &dyn KeyView) {
            *n += 1;
            return;
        }
        let grown = if map.len() == map.capacity() {
            Key::table_bytes((map.capacity() + 1).max(4) * 2)
        } else {
            *table
        };
        if !meter.grow(Key::heap_bytes(literal) + grown - *table) {
            *self = Self::Dropped;
            return;
        }
        map.insert(Key(literal.into_owned()), 1);
        let actual = Key::table_bytes(map.capacity());
        if actual > grown && !meter.grow(actual - grown) {
            *self = Self::Dropped;
            return;
        }
        *table = actual.max(grown);
    }

    pub(super) fn is_dropped(&self) -> bool {
        match self {
            Self::Counting { meter, .. } => meter.dropped(),
            Self::Dropped => true,
        }
    }

    /// The number of distinct values and the most frequent one, unless the
    /// measure was dropped.
    pub(super) fn finish(self) -> Option<(u64, Option<(Literal, u64)>)> {
        let Self::Counting { map, meter, .. } = self else {
            return None;
        };
        if meter.dropped() {
            return None;
        }
        let mut top: Option<(&Key, u64)> = None;
        // Ties go to the first literal in N-Triples order.
        let (mut best, mut text) = (String::new(), String::new());
        for (key, &n) in &map {
            let better = match top {
                None => true,
                Some((_, m)) if n != m => n > m,
                Some(_) => {
                    text.clear();
                    write!(text, "{}", key.0).ok();
                    text < best
                },
            };
            if better {
                if top.is_none_or(|(_, m)| n != m) {
                    text.clear();
                    write!(text, "{}", key.0).ok();
                }
                std::mem::swap(&mut best, &mut text);
                top = Some((key, n));
            }
        }
        let top = top.map(|(k, n)| (k.0.clone(), n));
        Some((map.len() as u64, top))
    }
}

/// A literal in the map, looked up by [`LiteralRef`] without copying it.
#[derive(Debug)]
pub(super) struct Key(Literal);

impl Key {
    /// What one entry holds on the heap, allocator rounding included.
    fn heap_bytes(l: LiteralRef<'_>) -> u64 {
        const ALLOCATION: u64 = 16;
        let value = l.value().len() as u64 + ALLOCATION;
        let extra = match l.language() {
            Some(lang) => lang.len() as u64 + ALLOCATION,
            None if l.datatype() == xsd::STRING => 0,
            None => l.datatype().as_str().len() as u64 + ALLOCATION,
        };
        value + extra
    }

    /// The table of a map that can hold `capacity` entries.
    fn table_bytes(capacity: usize) -> u64 {
        if capacity == 0 {
            return 0;
        }
        let buckets = (capacity * 8 / 7 + 1).next_power_of_two() as u64;
        buckets * (std::mem::size_of::<(Key, u64)>() as u64 + 1)
    }
}

trait KeyView {
    fn view(&self) -> LiteralRef<'_>;
}

impl KeyView for Key {
    fn view(&self) -> LiteralRef<'_> { self.0.as_ref() }
}

impl KeyView for LiteralRef<'_> {
    fn view(&self) -> LiteralRef<'_> { *self }
}

impl<'a> Borrow<dyn KeyView + 'a> for Key {
    fn borrow(&self) -> &(dyn KeyView + 'a) { self }
}

impl Hash for dyn KeyView + '_ {
    fn hash<H: Hasher>(&self, state: &mut H) { self.view().hash(state) }
}

impl PartialEq for dyn KeyView + '_ {
    fn eq(&self, other: &Self) -> bool { self.view() == other.view() }
}

impl Eq for dyn KeyView + '_ {}

impl Hash for Key {
    fn hash<H: Hasher>(&self, state: &mut H) {
        (self as &dyn KeyView).hash(state)
    }
}

impl PartialEq for Key {
    fn eq(&self, other: &Self) -> bool { self.0 == other.0 }
}

impl Eq for Key {}

#[cfg(test)]
mod tests {
    use {
        super::{super::memory::ProfileMemory, *},
        std::num::NonZeroU64,
    };

    fn budget(bytes: u64) -> ProfileBudget {
        ProfileBudget::new(ProfileMemory::from_bytes(
            NonZeroU64::new(bytes).unwrap(),
        ))
    }

    #[test]
    fn counts_by_borrowed_literal() {
        let b = budget(1 << 30);
        let mut d = DistinctValues::new(&b);
        for v in ["a", "b", "a"] {
            d.observe(LiteralRef::new_simple_literal(v));
        }
        d.observe(LiteralRef::new_typed_literal("a", xsd::INTEGER));
        let (unique, top) = d.finish().unwrap();
        assert_eq!(unique, 3);
        assert_eq!(top.unwrap().1, 2);
    }

    #[test]
    fn drops_itself_beyond_the_budget_and_returns_the_memory() {
        let b = budget(super::super::budget::CHUNK);
        let mut d = DistinctValues::new(&b);
        for i in 0..10_000 {
            d.observe(LiteralRef::new_simple_literal(&i.to_string()));
        }
        assert!(matches!(d, DistinctValues::Dropped));
        assert_eq!(b.used(), 0);
        assert_eq!(d.finish(), None);
    }
}
