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
//! candidate column logs its values until its view ends: at most
//! [`BLOCK_BYTES`] of them in memory, and the rest in a temporary file (see
//! [`spool`]).

pub mod spool;
mod typed;

use {
    crate::{
        emit::CellValue,
        iri::RowNumber,
        spill::SpillError,
        term::Literal,
    },
    spool::{Spool, ValueLog, ValueReader},
};
pub use {
    spool::BLOCK_BYTES,
    typed::{MAX_TEXT_BYTES, TypedColumn, TypedSuggestion},
};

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
    /// One captured cell of the column. Every column of a view shares its
    /// `spool`.
    pub fn observe(
        &mut self,
        row: RowNumber,
        cell: &CellValue,
        spool: &mut Spool,
    ) {
        self.boolean.observe(row, cell, spool);
        self.typed.observe(row, cell, spool);
    }

    /// A boolean pair first, otherwise the most specific shared datatype.
    pub fn finish(self) -> Option<Suggestion> {
        match self.boolean.finish() {
            Some(b) => Some(Suggestion::Boolean(b)),
            None => self.typed.finish().map(Suggestion::Typed),
        }
    }
}

impl Suggestion {
    fn values(&self) -> Option<&ValueReader> {
        match self {
            Self::Boolean(s) => Some(&s.values),
            Self::Typed(s) => s.values(),
        }
    }

    /// The number of suggested values not read yet.
    pub fn remaining(&self) -> usize {
        self.values().map_or(0, ValueReader::remaining)
    }

    /// Whether [`Self::load`] must come before [`Self::next_value`].
    pub fn must_load(&self) -> bool {
        self.values().is_some_and(ValueReader::must_load)
    }

    /// Get the next values from the view's `spool`.
    pub async fn load(&mut self, spool: &mut Spool) -> Result<(), SpillError> {
        let values = match self {
            Self::Boolean(s) => Some(&mut s.values),
            Self::Typed(s) => s.values_mut(),
        };
        match values {
            Some(values) => values.load(spool).await,
            None => Ok(()),
        }
    }

    /// The next value's row and suggested literal.
    pub fn next_value(
        &mut self,
    ) -> Result<Option<(RowNumber, Literal)>, SpillError> {
        match self {
            Self::Boolean(s) => s.next_value(),
            Self::Typed(s) => s.next_value(),
        }
    }
}

impl BooleanSuggestion {
    fn next_value(
        &mut self,
    ) -> Result<Option<(RowNumber, Literal)>, SpillError> {
        let value = self.values.next_value()?;
        Ok(value
            .map(|(row, text)| (row, Literal::from(text == self.true_text))))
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

/// Above this many values a boolean column gets no suggestion.
pub const MAX_VALUES: usize = 16 * 1024 * 1024;

/// Watches one column for a boolean pair.
#[derive(Debug, Default)]
pub enum BooleanColumn {
    /// Every value so far is one of at most two distinct texts.
    #[default]
    Empty,
    Candidate {
        texts:  Vec<String>,
        values: ValueLog,
    },
    /// Not a boolean column; nothing more is kept.
    Rejected,
}

/// A column found to be boolean: which text is true, and every value.
#[derive(Debug)]
pub struct BooleanSuggestion {
    pub true_text:  String,
    pub false_text: String,
    values:         ValueReader,
}

impl BooleanColumn {
    /// One captured cell of the column.
    pub fn observe(
        &mut self,
        row: RowNumber,
        cell: &CellValue,
        spool: &mut Spool,
    ) {
        if matches!(self, Self::Rejected) {
            return;
        }
        let CellValue::Text(text) = cell else {
            // A typed or null cell: not a column of boolean texts.
            *self = Self::Rejected;
            return;
        };
        if let Self::Empty = self {
            *self = Self::Candidate {
                texts:  Vec::new(),
                values: ValueLog::default(),
            };
        }
        let Self::Candidate { texts, values } = self else {
            return
        };
        if !texts.contains(text) {
            if texts.len() == 2 || !is_boolean_text(text) {
                *self = Self::Rejected;
                return;
            }
            texts.push(text.clone());
        }
        if values.len() >= MAX_VALUES {
            *self = Self::Rejected;
            return;
        }
        values.push(row, text, spool);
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
        Some(BooleanSuggestion {
            true_text,
            false_text,
            values: values.into_reader(),
        })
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
        let mut spool = Spool::default();
        for (row, t) in texts.iter().enumerate() {
            c.observe(
                RowNumber(row as u64),
                &CellValue::Text((*t).into()),
                &mut spool,
            );
        }
        c.finish()
    }

    #[tokio::test]
    async fn a_column_of_one_pair_is_boolean_with_its_own_texts() {
        let mut s = column(&["N", "Y", "Y"]).unwrap();
        assert_eq!(
            (s.true_text.as_str(), s.false_text.as_str()),
            ("Y", "N")
        );
        s.values.load(&mut Spool::default()).await.unwrap();
        for (row, value) in [(0, false), (1, true), (2, true)] {
            assert_eq!(
                s.next_value().unwrap(),
                Some((RowNumber(row), Literal::from(value)))
            );
        }
        assert_eq!(s.next_value().unwrap(), None);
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
        let mut spool = Spool::default();
        for (row, cell) in [
            CellValue::Text("Y".into()),
            CellValue::Boolean(false),
            CellValue::Text("N".into()),
        ]
        .iter()
        .enumerate()
        {
            c.observe(RowNumber(row as u64), cell, &mut spool);
        }
        assert!(c.finish().is_none());
    }
}
