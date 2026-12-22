//! The distinct values of a column and how often each occurs, within the
//! run's profile budget.

mod arena;
mod encoded;

use {
    super::budget::{Meter, ProfileBudget},
    arena::{Arena, Span},
    encoded::Codec,
    hashbrown::{DefaultHashBuilder, HashTable},
    oxrdf::{Literal, LiteralRef},
    std::{fmt::Write as _, hash::BuildHasher},
};

/// One distinct value: where its bytes are, and how often it occurs.
#[derive(Debug, Clone, Copy)]
struct Entry {
    span:  Span,
    count: u64,
}

/// Every distinct literal of a column with its frequency, or nothing once
/// the budget asked for its memory back.
#[derive(Debug)]
pub(super) enum DistinctValues {
    Counting(Box<Counter>),
    Dropped,
}

#[derive(Debug)]
pub(super) struct Counter {
    table:  HashTable<Entry>,
    arena:  Arena,
    codec:  Codec,
    hasher: DefaultHashBuilder,
    meter:  Meter,
}

impl DistinctValues {
    pub(super) fn new(budget: &ProfileBudget) -> Self {
        Self::Counting(Box::new(Counter {
            table:  HashTable::new(),
            arena:  Arena::default(),
            codec:  Codec::default(),
            hasher: DefaultHashBuilder::default(),
            meter:  budget.meter(),
        }))
    }

    pub(super) fn observe(&mut self, literal: LiteralRef<'_>) {
        let Self::Counting(counter) = self else {
            return;
        };
        if !counter.observe(literal) {
            *self = Self::Dropped;
        }
    }

    pub(super) fn is_dropped(&self) -> bool {
        match self {
            Self::Counting(counter) => counter.meter.dropped(),
            Self::Dropped => true,
        }
    }

    /// The number of distinct values and the most frequent one, unless the
    /// measure was dropped.
    pub(super) fn finish(self) -> Option<(u64, Option<(Literal, u64)>)> {
        let Self::Counting(counter) = self else {
            return None;
        };
        (!counter.meter.dropped()).then(|| counter.finish())
    }
}

impl Counter {
    /// The size of a table entry, its control byte included.
    const ENTRY_BYTES: u64 = std::mem::size_of::<Entry>() as u64 + 1;

    /// Count `literal`. False when the measure must be dropped.
    fn observe(&mut self, literal: LiteralRef<'_>) -> bool {
        if self.meter.dropped() {
            return false;
        }
        let bytes = self.codec.encode(literal);
        let hash = self.hasher.hash_one(bytes);
        let arena = &self.arena;
        if let Some(e) =
            self.table.find_mut(hash, |e| arena.get(e.span) == bytes)
        {
            e.count += 1;
            return true;
        }
        let mut cost = self.arena.cost_of(bytes.len());
        if self.table.len() == self.table.capacity() {
            let buckets = Self::buckets(self.table.capacity());
            cost += buckets.max(4) * Self::ENTRY_BYTES;
        }
        if !self.meter.grow(cost) {
            return false;
        }
        let span = self.arena.push(bytes);
        let (arena, hasher) = (&self.arena, &self.hasher);
        self.table
            .insert_unique(hash, Entry { span, count: 1 }, |e| {
                hasher.hash_one(arena.get(e.span))
            });
        true
    }

    /// The buckets of a table that holds up to `capacity` entries.
    fn buckets(capacity: usize) -> u64 {
        if capacity == 0 {
            0
        } else {
            (capacity * 8 / 7 + 1).next_power_of_two() as u64
        }
    }

    fn finish(&self) -> (u64, Option<(Literal, u64)>) {
        let mut top: Option<Entry> = None;
        // Ties go to the first literal in N-Triples order.
        let (mut best, mut text) = (String::new(), String::new());
        for e in &self.table {
            let better = match top {
                None => true,
                Some(t) if e.count != t.count => e.count > t.count,
                Some(_) => {
                    self.render(*e, &mut text);
                    text < best
                },
            };
            if better {
                if top.is_none_or(|t| t.count != e.count) {
                    self.render(*e, &mut text);
                }
                std::mem::swap(&mut best, &mut text);
                top = Some(*e);
            }
        }
        let top = top.map(|e| (self.literal(e).into_owned(), e.count));
        (self.table.len() as u64, top)
    }

    fn literal(&self, e: Entry) -> LiteralRef<'_> {
        self.codec.decode(self.arena.get(e.span))
    }

    /// `e`'s literal in N-Triples, into `out`.
    fn render(&self, e: Entry, out: &mut String) {
        out.clear();
        write!(out, "{}", self.literal(e)).expect("writing to a string");
    }
}

#[cfg(test)]
mod tests {
    use {
        super::{super::memory::ProfileMemory, *},
        crate::vocab::xsd,
        std::num::NonZeroU64,
    };

    fn budget(bytes: u64) -> ProfileBudget {
        ProfileBudget::new(ProfileMemory::from_bytes(
            NonZeroU64::new(bytes).unwrap(),
        ))
    }

    #[test]
    fn counts_literals_by_term() {
        let b = budget(1 << 30);
        let mut d = DistinctValues::new(&b);
        for v in ["b", "a", "b", "a"] {
            d.observe(LiteralRef::new_simple_literal(v));
        }
        d.observe(LiteralRef::new_typed_literal("a", xsd::INTEGER));
        let (unique, top) = d.finish().unwrap();
        assert_eq!(unique, 3);
        let (top, freq) = top.unwrap();
        assert_eq!((top.value(), freq), ("a", 2));
        assert_eq!(top.datatype(), xsd::STRING);
        assert_eq!(b.used(), 0);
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
