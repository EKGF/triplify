//! Column profiling, on by default (`--no-profile` turns it off).
//!
//! Every measure is exact or absent. The expensive ones (distinct values,
//! the most frequent value, quartiles) keep values in memory, within one
//! [`ProfileBudget`] for the whole run; when it is spent, the columns whose
//! values hold the most drop those measures, and their profiles say so
//! ([`Omitted`]). The other measures take a fixed amount of memory.
//! The inferred datatype is column-level evidence only; captured values keep
//! their source literals.
//!
//! Capture policy:
//! - candidates, most specific first: `xsd:boolean`, `xsd:integer`,
//!   `xsd:decimal`, `xsd:double`, `xsd:date`, `xsd:dateTime`;
//! - the first candidate to which at least [`THRESHOLD_PERCENT`] of the
//!   non-null values conform is the inferred datatype;
//! - text conforms by strict XSD lexical form (surrounding whitespace ignored),
//!   except that integers with leading zeros (`00123`, an identifier pattern)
//!   do not conform to numeric types and only `true`/`false` are booleans;
//!   `INF`/`NaN` are not numbers here;
//! - spreadsheet cells conform by their stored type; a date-time at midnight
//!   conforms to `xsd:date` as well as `xsd:dateTime`.

mod budget;
#[cfg_attr(
    not(target_os = "linux"),
    allow(
        dead_code,
        reason = "only Linux has control groups; tested everywhere"
    )
)]
mod cgroup;
mod columns;
mod distinct;
mod feed;
mod memory;
mod omission;
mod personal;
mod reading;
mod samples;
mod stats;
mod system;
#[cfg(test)]
mod tests;
mod worker;

use {
    crate::{emit::CellValue, temporal::XsdLexical, vocab::xsd},
    distinct::DistinctValues,
    jiff::civil::{Date, DateTime},
    oxrdf::{Literal, LiteralRef, NamedNodeRef},
    personal::PersonalTally,
    reading::{Candidate, Reading},
    samples::{NumericKind, Sample, Samples},
    stats::{DecimalExtremes, Extremes, Moments},
};
pub use {
    budget::ProfileBudget,
    columns::{FinishedProfiles, SourceProfiling, ViewProfiles},
    memory::{
        InvalidProfileMemory,
        ProfileMemory,
        Profiling,
        UndetectedMemory,
    },
    omission::{Measure, OmissionReason, Omitted},
    personal::{
        Basis,
        EmailAddress,
        PersonalDataCheck,
        PersonalFinding,
        PersonalKind,
        Suspect,
        Suspects,
    },
    system::SystemMemory,
};

pub const THRESHOLD_PERCENT: u64 = 95;

/// The profile of one column, fed one cell at a time.
#[derive(Debug)]
pub struct ColumnProfiler {
    count:      u64,
    null_count: u64,
    distinct:   DistinctValues,
    conforming: [u64; 6],
    moments:    [Moments; 3],
    boolean:    Extremes<bool>,
    integer:    Extremes<i128>,
    decimal:    DecimalExtremes,
    double:     Extremes<f64>,
    date:       Extremes<Date>,
    date_time:  Extremes<DateTime>,
    samples:    Samples,
    personal:   Option<PersonalTally>,
}

/// The finished measures of a column, ready to be emitted.
#[derive(Debug, Clone, PartialEq)]
pub struct ColumnProfile {
    pub count:       u64,
    pub null_count:  u64,
    pub unique:      Option<u64>,
    pub top:         Option<(Literal, u64)>,
    pub datatype:    Option<(NamedNodeRef<'static>, u64)>,
    pub extremes:    Option<(Literal, Literal)>,
    pub mean:        Option<f64>,
    pub std:         Option<f64>,
    pub percentiles: Option<[f64; 3]>,
    /// The measures left out because the budget was spent.
    pub omitted:     Omitted,
    /// The kinds of personal data the values look like.
    // bounded: one per kind.
    pub personal: Vec<PersonalFinding>,
}

impl ColumnProfiler {
    /// A profiler whose expensive measures take memory from `budget`.
    pub fn new(budget: &ProfileBudget) -> Self {
        Self {
            count:      0,
            null_count: 0,
            distinct:   DistinctValues::new(budget),
            conforming: [0; 6],
            moments:    Default::default(),
            boolean:    Extremes::default(),
            integer:    Extremes::default(),
            decimal:    DecimalExtremes::default(),
            double:     Extremes::default(),
            date:       Extremes::default(),
            date_time:  Extremes::default(),
            samples:    Samples::new(budget),
            personal:   Some(PersonalTally::default()),
        }
    }

    /// Whether to look for personal data; by default it does.
    pub fn with_personal_data(mut self, check: PersonalDataCheck) -> Self {
        self.personal =
            (check != PersonalDataCheck::Off).then(PersonalTally::default);
        self
    }

    pub fn observe(
        &mut self,
        cell: &CellValue,
        literal: Option<LiteralRef<'_>>,
    ) {
        let Some(literal) = literal else {
            self.null_count += 1;
            return;
        };
        self.count += 1;
        self.distinct.observe(literal);
        if let Some(personal) = &mut self.personal {
            personal.observe(cell);
        }
        let r = Reading::of(cell);
        for c in Candidate::ALL {
            if r.conforms(c) {
                self.conforming[c.index()] += 1;
            }
        }
        self.observe_reading(r);
    }

    fn observe_reading(&mut self, r: Reading<'_>) {
        if let Some(b) = r.boolean {
            self.boolean.push(b);
        }
        if let Some(i) = r.integer {
            self.moments[0].push(i as f64);
            self.integer.push(i);
        }
        if let Some((f, lexical)) = r.decimal {
            self.moments[1].push(f);
            self.decimal.push(f, lexical);
        }
        if let Some(f) = r.double {
            self.moments[2].push(f);
            self.double.push(f);
            self.samples.push(Sample {
                value:   f,
                integer: r.integer.is_some(),
                decimal: r.decimal.is_some(),
            });
        }
        if let Some(d) = r.date {
            self.date.push(d);
        }
        if let Some(dt) = r.date_time {
            self.date_time.push(dt);
        }
    }

    fn inferred(&self) -> Option<Candidate> {
        if self.count == 0 {
            return None;
        }
        Candidate::ALL.into_iter().find(|c| {
            let n = self.conforming[c.index()];
            n > 0 && n * 100 >= self.count * THRESHOLD_PERCENT
        })
    }

    pub fn finish(self) -> ColumnProfile {
        let inferred = self.inferred();
        let datatype =
            inferred.map(|c| (c.datatype(), self.conforming[c.index()]));
        let extremes = inferred.and_then(|c| {
            match c {
                Candidate::Boolean => self.boolean.literals(Literal::from),
                Candidate::Integer => {
                    self.integer.literals(|i| {
                        Literal::new_typed_literal(i.to_string(), xsd::INTEGER)
                    })
                },
                Candidate::Decimal => self.decimal.literals(),
                Candidate::Double => self.double.literals(Literal::from),
                Candidate::Date => {
                    self.date.literals(|d| {
                        Literal::new_typed_literal(d.xsd_lexical(), xsd::DATE)
                    })
                },
                Candidate::DateTime => {
                    self.date_time.literals(|dt| {
                        Literal::new_typed_literal(
                            dt.xsd_lexical(),
                            xsd::DATE_TIME,
                        )
                    })
                },
            }
        });
        let numeric = match inferred {
            Some(Candidate::Integer) => Some((0, NumericKind::Integer)),
            Some(Candidate::Decimal) => Some((1, NumericKind::Decimal)),
            Some(Candidate::Double) => Some((2, NumericKind::Double)),
            _ => None,
        };
        let moments = numeric.map(|(i, _)| &self.moments[i]);
        let quartiles_dropped = numeric.is_some() && self.samples.is_dropped();
        // Nothing to count when the column has no values.
        let distinct_dropped = self.count > 0 && self.distinct.is_dropped();
        let (unique, top) = match self.distinct.finish() {
            Some((unique, top)) => (Some(unique), top),
            None => (None, None),
        };
        let percentiles =
            numeric.and_then(|(_, kind)| self.samples.quartiles(kind));
        ColumnProfile {
            count: self.count,
            null_count: self.null_count,
            unique,
            top,
            datatype,
            extremes,
            mean: moments.filter(|m| m.n > 0).map(|m| m.mean),
            std: moments.and_then(Moments::std),
            percentiles,
            omitted: Omitted::new(distinct_dropped, quartiles_dropped),
            personal: self
                .personal
                .map(|p| p.findings(self.count))
                .unwrap_or_default(),
        }
    }
}
