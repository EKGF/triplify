//! Counts, per kind of personal data, the values of one column that match.

use {super::PersonalKind, crate::emit::CellValue, std::fmt};

/// The matches of one column so far; a fixed, small amount of memory.
#[derive(Debug, Default)]
pub(in crate::profile) struct PersonalTally {
    kinds: [KindTally; PersonalKind::ALL.len()],
}

/// The matches of one kind.
#[derive(Debug, Default)]
struct KindTally {
    matches:  u64,
    distinct: FewDistinct,
}

/// Up to [`Self::MAX`] different values, as hashes.
#[derive(Debug, Default)]
struct FewDistinct {
    hashes: [u64; Self::MAX],
    len:    usize,
}

impl FewDistinct {
    /// The most any kind asks for.
    const MAX: usize = 3;

    /// Count `cell`, unless enough different values were seen already.
    fn add(&mut self, cell: &CellValue) {
        if self.len < Self::MAX {
            let hash = Self::hash(cell);
            if !self.hashes[..self.len].contains(&hash) {
                self.hashes[self.len] = hash;
                self.len += 1;
            }
        }
    }

    /// FNV-1a: the same in every run.
    fn hash(cell: &CellValue) -> u64 {
        let of = |bytes: &[u8]| {
            bytes.iter().fold(0xCBF2_9CE4_8422_2325, |h: u64, b| {
                (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01B3)
            })
        };
        match cell {
            CellValue::Text(t) | CellValue::Decimal(t) => {
                of(t.trim().as_bytes())
            },
            CellValue::Integer(i) => of(&i.to_le_bytes()),
            CellValue::Double(d) => of(&d.to_bits().to_le_bytes()),
            _ => 0,
        }
    }
}

impl PersonalTally {
    pub(in crate::profile) fn observe(&mut self, cell: &CellValue) {
        if let Some(kind) = PersonalKind::of(cell) {
            let tally = &mut self.kinds[kind as usize];
            tally.matches += 1;
            tally.distinct.add(cell);
        }
    }

    /// The kinds that enough of the column's `values` values look like.
    pub(in crate::profile) fn findings(
        &self,
        values: u64,
    ) -> Vec<PersonalFinding> {
        PersonalKind::ALL
            .into_iter()
            .zip(&self.kinds)
            .filter(|(kind, tally)| {
                tally.distinct.len >= kind.distinct() &&
                    u128::from(tally.matches) * 100 >=
                        u128::from(values) *
                            u128::from(kind.share_percent())
            })
            .map(|(kind, tally)| {
                PersonalFinding { kind, matches: tally.matches, values }
            })
            .collect() // bounded: one per kind
    }
}

/// A column looks like it holds one kind of personal data.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct PersonalFinding {
    pub kind:    PersonalKind,
    /// How many values match.
    pub matches: u64,
    /// How many values, without nulls, the column has.
    pub values:  u64,
}

/// What the finding says of its column; never a value.
impl fmt::Display for PersonalFinding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "looks like it holds {}: {} of {} values match, by {}",
            self.kind,
            self.matches,
            self.values,
            self.kind.basis()
        )
    }
}
