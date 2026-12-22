//! The kinds of personal data a column can look like.

use {
    super::{
        card::CardNumber,
        email::EmailAddress,
        iban::BankAccountNumber,
        ssn::SocialSecurityNumber,
    },
    crate::{emit::CellValue, vocab::dpv_pd},
    oxrdf::NamedNodeRef,
    std::fmt,
};

/// A kind of personal data that one cell can be recognized as.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum PersonalKind {
    EmailAddress,
    BankAccountNumber,
    PaymentCardNumber,
    SocialSecurityNumber,
}

/// What recognizing a value rests on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Basis {
    /// Its form and its check digits.
    CheckDigit,
    /// Its form alone.
    Format,
}

impl fmt::Display for Basis {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::CheckDigit => "their form and a valid check digit",
            Self::Format => "their form alone, without a check digit",
        })
    }
}

impl PersonalKind {
    pub const ALL: [Self; 4] = [
        Self::EmailAddress,
        Self::BankAccountNumber,
        Self::PaymentCardNumber,
        Self::SocialSecurityNumber,
    ];

    /// The kind a cell looks like. No text is of two kinds.
    pub(super) fn of(cell: &CellValue) -> Option<Self> {
        let card = |is: bool| is.then_some(Self::PaymentCardNumber);
        match cell {
            CellValue::Text(text) => Self::of_text(text),
            CellValue::Integer(i) => card(CardNumber::is_integer(*i)),
            CellValue::Decimal(text) => card(CardNumber::is(text)),
            // Spreadsheets keep every number as a double.
            CellValue::Double(d) => card(CardNumber::is_double(*d)),
            _ => None,
        }
    }

    /// The kind `text` looks like, ignoring surrounding whitespace.
    pub fn of_text(text: &str) -> Option<Self> {
        let text = text.trim();
        let first = *text.as_bytes().first()?;
        if first.is_ascii_digit() {
            if SocialSecurityNumber::is(text) {
                return Some(Self::SocialSecurityNumber);
            }
            if CardNumber::is(text) {
                return Some(Self::PaymentCardNumber);
            }
        } else if first.is_ascii_uppercase() && BankAccountNumber::is(text) {
            return Some(Self::BankAccountNumber);
        }
        EmailAddress::is_cell(text).then_some(Self::EmailAddress)
    }

    pub fn basis(self) -> Basis {
        match self {
            Self::BankAccountNumber | Self::PaymentCardNumber => {
                Basis::CheckDigit
            },
            Self::EmailAddress | Self::SocialSecurityNumber => Basis::Format,
        }
    }

    /// The Data Privacy Vocabulary's category for this kind.
    pub fn category(self) -> NamedNodeRef<'static> {
        match self {
            Self::EmailAddress => dpv_pd::EMAIL_ADDRESS,
            Self::BankAccountNumber => dpv_pd::FINANCIAL_ACCOUNT_NUMBER,
            Self::PaymentCardNumber => dpv_pd::PAYMENT_CARD_NUMBER,
            Self::SocialSecurityNumber => dpv_pd::OFFICIAL_ID,
        }
    }

    /// How many percent of a column's values must match.
    ///
    /// Hardly any other data has the form of an e-mail address, so a few
    /// suffice. Of other text in the form of an IBAN, 1 in 97 passes; of
    /// other numbers with a card's length and prefix, 1 in 10. Of random
    /// `ddd-dd-dddd` codes, 89 in 100 could be social security numbers.
    pub(super) fn share_percent(self) -> u64 {
        match self {
            Self::EmailAddress => 10,
            Self::BankAccountNumber => 20,
            Self::PaymentCardNumber => 80,
            Self::SocialSecurityNumber => 95,
        }
    }

    /// How many different values must match, so that one or two that pass
    /// by chance, in a short or repetitive column, are not enough.
    pub(super) fn distinct(self) -> usize {
        match self {
            Self::EmailAddress => 1,
            Self::BankAccountNumber => 2,
            Self::PaymentCardNumber | Self::SocialSecurityNumber => 3,
        }
    }
}

/// The kind in the plural, as a message says it.
impl fmt::Display for PersonalKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::EmailAddress => "e-mail addresses",
            Self::BankAccountNumber => "bank account numbers (IBAN)",
            Self::PaymentCardNumber => "payment card numbers",
            Self::SocialSecurityNumber => "US social security numbers",
        })
    }
}
