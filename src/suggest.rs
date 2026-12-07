//! Suggested values: typed conveniences beside captured literals.
//!
//! Triplify's output is loaded into a working store where transformation
//! steps pick what they need; it is not copied into the target as is. So
//! when a column-level rule is unambiguous, triplify saves those steps a
//! conversion: a text column whose values are all one of a known boolean
//! pair (`Y`/`N`, `yes`/`no`, ...) gets `raw:suggestedDatatype xsd:boolean`
//! with its true and false texts, and each value a `raw:suggestedValue`.
//! `raw:literalValue` stays the captured text.
//!
//! A column is only known to qualify once all of it has been read, so each
//! candidate column keeps one `u64` per value until its view ends, up to
//! [`MAX_VALUES`].

mod typed;

pub use typed::{MAX_TEXT_BYTES, TypedColumn, TypedSuggestion};

use crate::{emit::CellValue, iri::RowNumber};

/// Watches one column for every kind of suggestion.
#[derive(Debug, Default)]
pub struct ColumnSuggester {
    boolean: BooleanColumn,
    typed:   TypedColumn,
}

/// What a column turned out to be.
pub enum Suggestion {
    Boolean(BooleanSuggestion),
    Typed(TypedSuggestion),
}

impl ColumnSuggester {
    pub fn observe(&mut self, row: RowNumber, cell: &CellValue) {
        self.boolean.observe(row, cell);
        self.typed.observe(row, cell);
    }

    /// A boolean pair first, otherwise the most specific shared datatype.
    pub fn finish(self) -> Option<Suggestion> {
        match self.boolean.finish() {
            Some(b) => Some(Suggestion::Boolean(b)),
            None => self.typed.finish().map(Suggestion::Typed),
        }
    }
}

/// Boolean text pairs, true first, compared case-insensitively. `1`/`0` is
/// left out: it is as likely a count, and is already an integer.
const PAIRS: &[(&str, &str)] = &[
    ("y", "n"),
    ("yes", "no"),
    ("t", "f"),
    ("true", "false"),
    ("j", "n"),
    ("ja", "nee"),
];

/// Above this many values a column gets no suggestion, bounding memory to
/// 128 MiB per candidate column.
pub const MAX_VALUES: usize = 16 * 1024 * 1024;

/// Marks a value that holds the column's second distinct text.
const SECOND: u64 = 1 << 63;

/// Watches one column for a boolean pair.
#[derive(Debug, Default)]
pub enum BooleanColumn {
    /// Every value so far is one of at most two distinct texts.
    #[default]
    Empty,
    Candidate {
        texts:  Vec<String>,
        /// Row numbers, with [`SECOND`] set for the second text.
        values: Vec<u64>,
    },
    /// Not a boolean column; nothing more is kept.
    Rejected,
}

/// A column found to be boolean: which text is true, and every value.
#[derive(Debug, PartialEq, Eq)]
pub struct BooleanSuggestion {
    pub true_text:  String,
    pub false_text: String,
    values:         Vec<u64>,
    first_is_true:  bool,
}

impl BooleanSuggestion {
    pub fn len(&self) -> usize { self.values.len() }

    pub fn is_empty(&self) -> bool { self.values.is_empty() }

    /// The `i`th value's row and suggested boolean.
    pub fn value(&self, i: usize) -> (RowNumber, bool) {
        let v = self.values[i];
        (
            RowNumber(v & !SECOND),
            (v & SECOND == 0) == self.first_is_true,
        )
    }

    /// Every value's row and suggested boolean.
    pub fn values(&self) -> impl Iterator<Item = (RowNumber, bool)> + '_ {
        (0..self.len()).map(|i| self.value(i))
    }
}

impl BooleanColumn {
    /// One captured cell of the column.
    pub fn observe(&mut self, row: RowNumber, cell: &CellValue) {
        if matches!(self, Self::Rejected) {
            return;
        }
        let CellValue::Text(text) = cell else {
            // A typed or null cell: not a column of boolean texts.
            *self = Self::Rejected;
            return;
        };
        if let Self::Empty = self {
            *self = Self::Candidate { texts: Vec::new(), values: Vec::new() };
        }
        let Self::Candidate { texts, values } = self else {
            return
        };
        let index = match texts.iter().position(|t| t == text) {
            Some(i) => i,
            None if texts.len() < 2 && is_boolean_text(text) => {
                texts.push(text.clone());
                texts.len() - 1
            },
            None => {
                *self = Self::Rejected;
                return;
            },
        };
        if values.len() >= MAX_VALUES || row.0 & SECOND != 0 {
            *self = Self::Rejected;
            return;
        }
        values.push(row.0 | if index == 1 { SECOND } else { 0 });
    }

    /// The suggestion, if the column held exactly the two texts of one pair.
    pub fn finish(self) -> Option<BooleanSuggestion> {
        let Self::Candidate { texts, values } = self else {
            return None
        };
        let [first, second] = <[String; 2]>::try_from(texts).ok()?;
        let (a, b) = (first.to_lowercase(), second.to_lowercase());
        let first_is_true = PAIRS.iter().find_map(|&(t, f)| {
            if (a.as_str(), b.as_str()) == (t, f) {
                Some(true)
            } else if (a.as_str(), b.as_str()) == (f, t) {
                Some(false)
            } else {
                None
            }
        })?;
        let (true_text, false_text) = if first_is_true {
            (first, second)
        } else {
            (second, first)
        };
        Some(BooleanSuggestion { true_text, false_text, values, first_is_true })
    }
}

fn is_boolean_text(text: &str) -> bool {
    let lower = text.to_lowercase();
    PAIRS.iter().any(|&(t, f)| lower == t || lower == f)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn column(texts: &[&str]) -> Option<BooleanSuggestion> {
        let mut c = BooleanColumn::default();
        for (row, t) in texts.iter().enumerate() {
            c.observe(
                RowNumber(row as u64),
                &CellValue::Text((*t).into()),
            );
        }
        c.finish()
    }

    #[test]
    fn a_column_of_one_pair_is_boolean_with_its_own_texts() {
        let s = column(&["N", "Y", "Y"]).unwrap();
        assert_eq!(
            (s.true_text.as_str(), s.false_text.as_str()),
            ("Y", "N")
        );
        let v: Vec<_> = s.values().map(|(r, b)| (r.0, b)).collect();
        assert_eq!(v, [(0, false), (1, true), (2, true)]);
        let s = column(&["Ja", "Nee"]).unwrap();
        assert_eq!(s.true_text, "Ja");
        assert!(column(&["no", "yes"]).is_some());
    }

    #[test]
    fn one_text_mixed_pairs_case_variants_and_others_are_not() {
        assert!(
            column(&["Y", "Y"]).is_none(),
            "both texts must appear"
        );
        assert!(
            column(&["Y", "no"]).is_none(),
            "one pair, not two"
        );
        assert!(
            column(&["Y", "y", "N"]).is_none(),
            "three distinct texts"
        );
        assert!(column(&["Y", "N", "Maybe"]).is_none());
        assert!(
            column(&["1", "0"]).is_none(),
            "1/0 stays an integer"
        );
        assert!(column(&[]).is_none());
    }

    #[test]
    fn a_typed_cell_rejects_the_column() {
        let mut c = BooleanColumn::default();
        c.observe(RowNumber(0), &CellValue::Text("Y".into()));
        c.observe(RowNumber(1), &CellValue::Boolean(false));
        c.observe(RowNumber(2), &CellValue::Text("N".into()));
        assert!(c.finish().is_none());
    }
}
