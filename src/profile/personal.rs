//! Columns whose values look like personal data.
//!
//! Only kinds that can be told reliably from one cell are recognized, by
//! their form and, where they have one, their check digits: e-mail
//! addresses, bank account numbers (IBAN), payment card numbers and US
//! social security numbers. A finding names the kind and how many values
//! match, never a value.
//!
//! Every value is checked, so a finding does not depend on the order of the
//! rows or on the number of threads. A cell that cannot match is dismissed
//! on its length and first characters.

mod card;
mod email;
mod iban;
mod kind;
mod ssn;
mod suspects;
mod tally;
#[cfg(test)]
mod tests;

pub use {
    email::EmailAddress,
    kind::{Basis, PersonalKind},
    suspects::{Suspect, Suspects},
    tally::PersonalFinding,
};
pub(super) use {suspects::ColumnName, tally::PersonalTally};

/// What to do about columns that look like personal data
/// (`--personal-data`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[cfg_attr(feature = "standalone", derive(clap::ValueEnum))]
pub enum PersonalDataCheck {
    // Warn about them. (Plain comments keep `--help` in its compact form.)
    #[default]
    Detect,
    // The data is known to contain personal data: state that, and the kind
    // of each such column, instead of warning.
    Known,
    // Do not check.
    Off,
}
