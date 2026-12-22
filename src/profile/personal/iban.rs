//! International bank account numbers (ISO 13616).

/// Text that is one IBAN: `NL91ABNA0417164300`, or in groups of four.
#[derive(Debug, Clone, Copy)]
pub(super) struct BankAccountNumber;

impl BankAccountNumber {
    /// Norway's 15 characters, up to 34 in groups of four.
    const LENGTH: std::ops::RangeInclusive<usize> = 15..=42;

    /// Whether `text` starts like an IBAN: a country code and two check
    /// digits. Cheap, and true for hardly anything else.
    pub(super) fn may_be(text: &str) -> bool {
        Self::LENGTH.contains(&text.len()) &&
            matches!(
                text.as_bytes(),
                [a, b, c, d, ..] if a.is_ascii_uppercase()
                    && b.is_ascii_uppercase()
                    && c.is_ascii_digit()
                    && d.is_ascii_digit()
            )
    }

    /// Whether the check digits are right (mod 97) and the rest has the
    /// length and structure its country registered.
    pub(super) fn is(text: &str) -> bool {
        Self::may_be(text) && text.parse::<iban::Iban>().is_ok()
    }
}
