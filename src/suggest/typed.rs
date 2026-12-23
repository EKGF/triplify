//! Suggested numbers, dates, times and date-times for text columns.
//!
//! A text column gets a suggested datatype when every one of its values has
//! a strict lexical form of it (see [`crate::lexical`]). The first datatype in
//! [`Kind`] order that all values conform to wins, so `1` and `1.5` together
//! suggest `xsd:decimal`. Each value's suggestion is its trimmed text,
//! without a leading `+`, and with a space before a date-time's time
//! replaced by `T`.

use {
    super::spool::{Spool, ValueLog, ValueReader},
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
        spill::SpillError,
        term::{Datatype, Literal},
    },
};

/// Above this many bytes of text a column still gets its suggested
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

    fn datatype(self) -> Datatype {
        match self {
            Self::Integer => Datatype::Integer,
            Self::Decimal => Datatype::Decimal,
            Self::Double => Datatype::Double,
            Self::Date => Datatype::Date,
            Self::Time => Datatype::Time,
            Self::DateTime => Datatype::DateTime,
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
        Literal::typed(lexical, self.datatype())
    }
}

const ALL_KINDS: u8 = (1 << Kind::ALL.len()) - 1;

/// Watches one column for a datatype that every value has.
#[derive(Debug)]
pub struct TypedColumn {
    /// Kinds every value so far conforms to; 0 rejects the column.
    kinds:  u8,
    /// The trimmed texts; `None` once they exceeded [`MAX_TEXT_BYTES`] or
    /// the column was rejected.
    values: Option<ValueLog>,
    seen:   bool,
}

impl Default for TypedColumn {
    fn default() -> Self {
        Self {
            kinds:  ALL_KINDS,
            values: Some(ValueLog::default()),
            seen:   false,
        }
    }
}

/// A column found to have one datatype, with its values' suggestions when
/// they were kept.
#[derive(Debug)]
pub struct TypedSuggestion {
    kind:   Kind,
    values: Option<ValueReader>,
}

impl TypedSuggestion {
    pub fn datatype(&self) -> Datatype { self.kind.datatype() }

    /// The values: none when the column's text exceeded [`MAX_TEXT_BYTES`].
    pub(super) fn values(&self) -> Option<&ValueReader> { self.values.as_ref() }

    pub(super) fn values_mut(&mut self) -> Option<&mut ValueReader> {
        self.values.as_mut()
    }

    /// The next value's row and suggested literal.
    pub(super) fn next_value(
        &mut self,
    ) -> Result<Option<(RowNumber, Literal)>, SpillError> {
        let Some(values) = &mut self.values else {
            return Ok(None)
        };
        let value = values.next_value()?;
        Ok(value.map(|(row, text)| (row, self.kind.literal(text))))
    }
}

impl TypedColumn {
    /// One captured cell of the column.
    pub fn observe(
        &mut self,
        row: RowNumber,
        cell: &CellValue,
        spool: &mut Spool,
    ) {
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
        if let Some(values) = &mut self.values {
            if values.text_bytes() + s.len() > MAX_TEXT_BYTES {
                self.values = None;
            } else {
                values.push(row, s, spool);
            }
        }
    }

    fn reject(&mut self) {
        self.kinds = 0;
        self.values = None;
    }

    /// The most specific datatype every value has, if any.
    pub fn finish(self) -> Option<TypedSuggestion> {
        if !self.seen {
            return None;
        }
        let kind = Kind::ALL.into_iter().find(|k| self.kinds & k.bit() != 0)?;
        Some(TypedSuggestion {
            kind,
            values: self.values.map(ValueLog::into_reader),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn suggest(texts: &[&str]) -> Option<(String, Vec<String>)> {
        let mut c = TypedColumn::default();
        let mut spool = Spool::default();
        for (row, t) in texts.iter().enumerate() {
            c.observe(
                RowNumber(row as u64),
                &CellValue::Text((*t).into()),
                &mut spool,
            );
        }
        let mut s = c.finish()?;
        let mut values = Vec::new();
        loop {
            if let Some(v) = s.values_mut() &&
                v.must_load()
            {
                v.load(&mut spool).await.unwrap();
            }
            let Some((row, literal)) = s.next_value().unwrap() else {
                break;
            };
            assert_eq!(row.0, values.len() as u64);
            values.push(literal.lexical().to_owned());
        }
        Some((
            s.datatype()
                .iri()
                .as_str()
                .rsplit('#')
                .next()
                .unwrap()
                .to_owned(),
            values,
        ))
    }

    #[tokio::test]
    async fn the_most_specific_shared_datatype_wins() {
        assert_eq!(
            suggest(&["1", "+2", "-30"]).await.unwrap(),
            ("integer".into(), vec![
                "1".into(),
                "2".into(),
                "-30".into()
            ])
        );
        assert_eq!(suggest(&["1", "1.5"]).await.unwrap().0, "decimal");
        assert_eq!(
            suggest(&["1.5", "2E3"]).await.unwrap().0,
            "double"
        );
        assert_eq!(
            suggest(&["2026-12-07", "2027-01-31"]).await.unwrap().0,
            "date"
        );
        assert_eq!(
            suggest(&["09:30:00", "23:59:59Z"]).await.unwrap().0,
            "time"
        );
        assert_eq!(
            suggest(&[" 2026-12-07 09:30:00 ", "2026-12-07T10:00:00+01:00"])
                .await
                .unwrap(),
            ("dateTime".into(), vec![
                "2026-12-07T09:30:00".into(),
                "2026-12-07T10:00:00+01:00".into()
            ])
        );
    }

    #[tokio::test]
    async fn anything_ambiguous_or_mixed_gets_no_suggestion() {
        assert!(
            suggest(&["00123", "45"]).await.is_none(),
            "leading zeros are identifiers"
        );
        assert!(suggest(&["1", "two"]).await.is_none());
        assert!(suggest(&["2026-12-07", "09:30:00"]).await.is_none());
        assert!(suggest(&["07/12/2026"]).await.is_none());
        assert!(suggest(&["INF", "1"]).await.is_none());
        assert!(suggest(&[]).await.is_none());
    }

    #[test]
    fn a_typed_cell_rejects_the_column() {
        let mut c = TypedColumn::default();
        let mut spool = Spool::default();
        c.observe(
            RowNumber(0),
            &CellValue::Text("1".into()),
            &mut spool,
        );
        c.observe(RowNumber(1), &CellValue::Integer(2), &mut spool);
        assert!(c.finish().is_none());
    }

    #[tokio::test]
    async fn beyond_the_text_limit_only_the_datatype_is_suggested() {
        let text = format!("0.{}", "5".repeat(MAX_TEXT_BYTES / 4 - 2));
        let texts = [text.as_str(); 5];
        assert_eq!(suggest(&texts[..4]).await.unwrap().1.len(), 4);
        assert_eq!(
            suggest(&texts).await,
            Some(("decimal".into(), vec![]))
        );
    }
}
