//! How one cell conforms to the datatypes a column can be inferred to have.

use {
    crate::{
        emit::CellValue,
        lexical::{decimal_lexical, double_lexical, parse_date_time},
        temporal::Written,
        vocab::xsd,
    },
    jiff::civil::{Date, DateTime, Time},
    oxrdf::NamedNodeRef,
    std::fmt::Write as _,
};

/// Datatypes a column can be inferred to have, most specific first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Candidate {
    Boolean,
    Integer,
    Decimal,
    Double,
    Date,
    DateTime,
}

impl Candidate {
    pub(super) const ALL: [Self; 6] = [
        Self::Boolean,
        Self::Integer,
        Self::Decimal,
        Self::Double,
        Self::Date,
        Self::DateTime,
    ];

    pub(super) fn datatype(self) -> NamedNodeRef<'static> {
        match self {
            Self::Boolean => xsd::BOOLEAN,
            Self::Integer => xsd::INTEGER,
            Self::Decimal => xsd::DECIMAL,
            Self::Double => xsd::DOUBLE,
            Self::Date => xsd::DATE,
            Self::DateTime => xsd::DATE_TIME,
        }
    }

    pub(super) fn index(self) -> usize { self as usize }
}

/// The decimal lexical form of a cell, rendered only when it becomes an
/// extreme.
#[derive(Debug, Clone, Copy)]
pub(super) enum DecimalText<'a> {
    Text(&'a str),
    Integer(i64),
    Double(f64),
}

impl DecimalText<'_> {
    /// Replace `out` with this lexical form, reusing its memory.
    pub(super) fn write_into(self, out: &mut String) {
        out.clear();
        match self {
            Self::Text(s) => out.push_str(s),
            Self::Integer(i) => {
                write!(out, "{i}").expect("writing to a string")
            },
            Self::Double(f) => write!(out, "{f}").expect("writing to a string"),
        }
    }
}

/// How one cell conforms to the candidates.
#[derive(Debug, Default)]
pub(super) struct Reading<'a> {
    pub(super) boolean:   Option<bool>,
    pub(super) integer:   Option<i128>,
    /// Numeric value and decimal lexical form, when decimal-conforming.
    pub(super) decimal:   Option<(f64, DecimalText<'a>)>,
    pub(super) double:    Option<f64>,
    pub(super) date:      Option<Date>,
    pub(super) date_time: Option<DateTime>,
}

impl<'a> Reading<'a> {
    pub(super) fn of(cell: &'a CellValue) -> Self {
        let mut r = Self::default();
        match cell {
            CellValue::Text(s) => r.read_text(s.trim()),
            CellValue::Integer(i) => {
                r.integer = Some(i128::from(*i));
                r.decimal = Some((*i as f64, DecimalText::Integer(*i)));
                r.double = Some(*i as f64);
            },
            CellValue::Double(f) if f.is_finite() => {
                if f.fract() == 0.0 && f.abs() < 9_007_199_254_740_992.0 {
                    r.integer = Some(*f as i128);
                }
                r.decimal = Some((*f, DecimalText::Double(*f)));
                r.double = Some(*f);
            },
            CellValue::Boolean(b) => r.boolean = Some(*b),
            CellValue::DateTime(dt) => {
                r.date_time = Some(*dt);
                if dt.time() == Time::midnight() {
                    r.date = Some(dt.date());
                }
            },
            CellValue::Decimal(s) => r.read_numeric_text(s),
            CellValue::Date(d) => r.date = Some(*d),
            CellValue::DateTimeUtc(dt) => r.date_time = Some(dt.civil()),
            CellValue::Double(_) |
            CellValue::Duration(_) |
            CellValue::Time(_) |
            CellValue::Binary(_) |
            CellValue::Null { .. } |
            CellValue::List(_) |
            CellValue::Struct(_) |
            CellValue::Map(_) => {},
        }
        r
    }

    /// Numeric conformance of a decimal lexical form.
    fn read_numeric_text(&mut self, s: &'a str) {
        if let Some(digits) = decimal_lexical(s) {
            let f: f64 = s.parse().unwrap_or(f64::NAN);
            if f.is_finite() {
                if digits.integer_only {
                    self.integer = s.parse::<i128>().ok();
                }
                self.decimal = Some((f, DecimalText::Text(s)));
                self.double = Some(f);
            }
        }
    }

    fn read_text(&mut self, s: &'a str) {
        match s {
            "true" => self.boolean = Some(true),
            "false" => self.boolean = Some(false),
            _ => {},
        }
        // Every numeric, date and date-time lexical form starts so.
        if !s.as_bytes().first().is_some_and(|b| {
            b.is_ascii_digit() || matches!(b, b'+' | b'-' | b'.')
        }) {
            return;
        }
        if let Some(digits) = decimal_lexical(s) {
            let f: f64 = s.parse().unwrap_or(f64::NAN);
            if f.is_finite() {
                if digits.integer_only {
                    self.integer = s.parse::<i128>().ok();
                }
                self.decimal = Some((f, DecimalText::Text(s)));
                self.double = Some(f);
            }
        } else if double_lexical(s) {
            self.double = s.parse::<f64>().ok().filter(|f| f.is_finite());
        }
        if let Some(d) = Written::new(s).date() &&
            s.len() == 10
        {
            self.date = Some(d);
        }
        self.date_time = parse_date_time(s);
    }

    pub(super) fn conforms(&self, c: Candidate) -> bool {
        match c {
            Candidate::Boolean => self.boolean.is_some(),
            Candidate::Integer => self.integer.is_some(),
            Candidate::Decimal => self.decimal.is_some(),
            Candidate::Double => self.double.is_some(),
            Candidate::Date => self.date.is_some(),
            Candidate::DateTime => self.date_time.is_some(),
        }
    }
}
