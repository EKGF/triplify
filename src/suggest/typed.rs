//! Suggested numbers, dates, times and date-times for text columns.
//!
//! A text column gets a suggested datatype when every one of its values has
//! a strict lexical form of it (see [`crate::lexical`]). The first datatype in
//! [`Kind`] order that all values conform to wins, so `1` and `1.5` together
//! suggest `xsd:decimal`. Each value's suggestion is its trimmed text,
//! without a leading `+`, and with a space before a date-time's time
//! replaced by `T`.

use {
    crate::{
        emit::CellValue,
        iri::RowNumber,
        lexical::{
            date_time_lexical,
            decimal_lexical,
            double_lexical,
            is_date,
            is_time,
            parse_date_time,
        },
        vocab::xsd,
    },
    oxrdf::{Literal, NamedNodeRef},
};

/// Above this many bytes of kept text a column still gets its suggested
/// datatype, but no per-value suggestions.
pub const MAX_TEXT_BYTES: usize = 64 * 1024 * 1024;

/// Candidate datatypes, most specific first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Integer,
    Decimal,
    Double,
    Date,
    Time,
    DateTime,
}

impl Kind {
    const ALL: [Self; 6] = [
        Self::Integer,
        Self::Decimal,
        Self::Double,
        Self::Date,
        Self::Time,
        Self::DateTime,
    ];

    fn bit(self) -> u8 { 1 << self as u8 }

    fn datatype(self) -> NamedNodeRef<'static> {
        match self {
            Self::Integer => xsd::INTEGER,
            Self::Decimal => xsd::DECIMAL,
            Self::Double => xsd::DOUBLE,
            Self::Date => xsd::DATE,
            Self::Time => xsd::TIME,
            Self::DateTime => xsd::DATE_TIME,
        }
    }

    /// The kinds a trimmed text conforms to.
    fn of(s: &str) -> u8 {
        let mut kinds = 0;
        if let Some(d) = decimal_lexical(s) {
            if s.parse::<f64>().is_ok_and(f64::is_finite) {
                if d.integer_only {
                    kinds |= Self::Integer.bit();
                }
                kinds |= Self::Decimal.bit() | Self::Double.bit();
            }
        } else if double_lexical(s) &&
            s.parse::<f64>().is_ok_and(f64::is_finite)
        {
            kinds |= Self::Double.bit();
        }
        if is_date(s) {
            kinds |= Self::Date.bit();
        }
        if is_time(s) {
            kinds |= Self::Time.bit();
        }
        if parse_date_time(s).is_some() {
            kinds |= Self::DateTime.bit();
        }
        kinds
    }

    /// The suggested literal for a text that conforms to this kind.
    fn literal(self, s: &str) -> Literal {
        let lexical = match self {
            Self::Integer | Self::Decimal | Self::Double => {
                s.strip_prefix('+').unwrap_or(s).to_owned()
            },
            Self::Date | Self::Time => s.to_owned(),
            Self::DateTime => date_time_lexical(s),
        };
        Literal::new_typed_literal(lexical, self.datatype())
    }
}

const ALL_KINDS: u8 = (1 << Kind::ALL.len()) - 1;

/// Watches one column for a datatype that every value has.
#[derive(Debug)]
pub struct TypedColumn {
    /// Kinds every value so far conforms to; 0 rejects the column.
    kinds: u8,
    seen:  bool,
    /// Rows and the ends of their trimmed texts in `text`, while kept.
    rows:  Vec<(RowNumber, u32)>,
    text:  String,
    kept:  bool,
}

impl Default for TypedColumn {
    fn default() -> Self {
        Self {
            kinds: ALL_KINDS,
            seen:  false,
            rows:  Vec::new(),
            text:  String::new(),
            kept:  true,
        }
    }
}

/// A column found to have one datatype, with its values' suggestions when
/// they were kept.
#[derive(Debug)]
pub struct TypedSuggestion {
    kind:   Kind,
    rows:   Vec<(RowNumber, u32)>,
    text:   String,
    values: bool,
}

impl TypedSuggestion {
    pub fn datatype(&self) -> NamedNodeRef<'static> { self.kind.datatype() }

    /// The number of values with a suggestion: none when the column's
    /// text exceeded [`MAX_TEXT_BYTES`].
    pub fn len(&self) -> usize { if self.values { self.rows.len() } else { 0 } }

    pub fn is_empty(&self) -> bool { self.len() == 0 }

    /// The `i`th value's row and suggested literal.
    pub fn value(&self, i: usize) -> (RowNumber, Literal) {
        let start = if i == 0 {
            0
        } else {
            self.rows[i - 1].1 as usize
        };
        let (row, end) = self.rows[i];
        (
            row,
            self.kind.literal(&self.text[start..end as usize]),
        )
    }

    /// Every value's row and suggested literal.
    pub fn values(&self) -> impl Iterator<Item = (RowNumber, Literal)> + '_ {
        (0..self.len()).map(|i| self.value(i))
    }
}

impl TypedColumn {
    /// One captured cell of the column.
    pub fn observe(&mut self, row: RowNumber, cell: &CellValue) {
        if self.kinds == 0 {
            return;
        }
        let CellValue::Text(text) = cell else {
            // Typed cells already carry their datatype; nulls are not text.
            self.reject();
            return;
        };
        let s = text.trim();
        self.kinds &= Kind::of(s);
        self.seen = true;
        if self.kinds == 0 {
            self.reject();
            return;
        }
        if self.kept {
            match u32::try_from(self.text.len() + s.len()) {
                Ok(end) if end as usize <= MAX_TEXT_BYTES => {
                    self.text.push_str(s);
                    self.rows.push((row, end));
                },
                _ => {
                    self.kept = false;
                    self.rows = Vec::new();
                    self.text = String::new();
                },
            }
        }
    }

    fn reject(&mut self) {
        self.kinds = 0;
        self.rows = Vec::new();
        self.text = String::new();
    }

    /// The most specific datatype every value has, if any.
    pub fn finish(self) -> Option<TypedSuggestion> {
        if !self.seen {
            return None;
        }
        let kind = Kind::ALL.into_iter().find(|k| self.kinds & k.bit() != 0)?;
        Some(TypedSuggestion {
            kind,
            rows: self.rows,
            text: self.text,
            values: self.kept,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn suggest(texts: &[&str]) -> Option<(String, Vec<String>)> {
        let mut c = TypedColumn::default();
        for (row, t) in texts.iter().enumerate() {
            c.observe(
                RowNumber(row as u64),
                &CellValue::Text((*t).into()),
            );
        }
        let s = c.finish()?;
        let values = s.values().map(|(_, l)| l.value().to_owned()).collect();
        Some((
            s.datatype().as_str().rsplit('#').next().unwrap().to_owned(),
            values,
        ))
    }

    #[test]
    fn the_most_specific_shared_datatype_wins() {
        assert_eq!(
            suggest(&["1", "+2", "-30"]).unwrap(),
            ("integer".into(), vec![
                "1".into(),
                "2".into(),
                "-30".into()
            ])
        );
        assert_eq!(suggest(&["1", "1.5"]).unwrap().0, "decimal");
        assert_eq!(suggest(&["1.5", "2E3"]).unwrap().0, "double");
        assert_eq!(
            suggest(&["2026-12-07", "2027-01-31"]).unwrap().0,
            "date"
        );
        assert_eq!(
            suggest(&["09:30:00", "23:59:59Z"]).unwrap().0,
            "time"
        );
        assert_eq!(
            suggest(&[" 2026-12-07 09:30:00 ", "2026-12-07T10:00:00+01:00"])
                .unwrap(),
            ("dateTime".into(), vec![
                "2026-12-07T09:30:00".into(),
                "2026-12-07T10:00:00+01:00".into()
            ])
        );
    }

    #[test]
    fn anything_ambiguous_or_mixed_gets_no_suggestion() {
        assert!(
            suggest(&["00123", "45"]).is_none(),
            "leading zeros are identifiers"
        );
        assert!(suggest(&["1", "two"]).is_none());
        assert!(suggest(&["2026-12-07", "09:30:00"]).is_none());
        assert!(suggest(&["07/12/2026"]).is_none());
        assert!(suggest(&["INF", "1"]).is_none());
        assert!(suggest(&[]).is_none());
    }

    #[test]
    fn a_typed_cell_rejects_the_column() {
        let mut c = TypedColumn::default();
        c.observe(RowNumber(0), &CellValue::Text("1".into()));
        c.observe(RowNumber(1), &CellValue::Integer(2));
        assert!(c.finish().is_none());
    }
}
