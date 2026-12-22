//! Payment card numbers (ISO/IEC 7812).

/// The digits of a cell that is written like a payment card number.
#[derive(Debug, Clone, Copy)]
pub(super) struct CardNumber {
    digits: [u8; Self::MAX_DIGITS],
    len:    usize,
}

impl CardNumber {
    const MAX_DIGITS: usize = 19;
    const MIN_DIGITS: usize = 14;

    /// Whether `text` is a card number, in one run of digits or in groups
    /// separated by single spaces or hyphens.
    pub(super) fn is(text: &str) -> bool {
        Self::read(text).is_some_and(|n| n.is_issued() && n.passes_luhn())
    }

    /// Whether `number`, from a numeric cell, is a card number.
    pub(super) fn is_integer(number: i64) -> bool {
        // Most numbers are too short, and are not written out.
        number >= 10_i64.pow(Self::MIN_DIGITS as u32 - 1) &&
            Self::is(itoa::Buffer::new().format(number))
    }

    /// Whether `number` is a card number that a double holds exactly.
    pub(super) fn is_double(number: f64) -> bool {
        number.fract() == 0.0 &&
            (0.0..9_007_199_254_740_992.0).contains(&number) &&
            Self::is_integer(number as i64)
    }

    fn read(text: &str) -> Option<Self> {
        // Four separators at most: 4-4-4-4-3.
        if !(Self::MIN_DIGITS..=Self::MAX_DIGITS + 4).contains(&text.len()) {
            return None;
        }
        let mut n = Self { digits: [0; Self::MAX_DIGITS], len: 0 };
        let mut separator = None;
        let mut group = 0;
        for b in text.bytes() {
            match b {
                b'0'..=b'9' => {
                    *n.digits.get_mut(n.len)? = b - b'0';
                    n.len += 1;
                    group += 1;
                },
                // The first group is always four digits, the others are
                // three to six.
                b' ' | b'-'
                    if *separator.get_or_insert(b) == b &&
                        (3..=6).contains(&group) &&
                        (n.len != group || group == 4) =>
                {
                    group = 0;
                },
                _ => return None,
            }
        }
        let grouped = separator.is_none() || (3..=6).contains(&group);
        (grouped && n.len >= Self::MIN_DIGITS).then_some(n)
    }

    /// The first `n` digits as a number.
    fn prefix(&self, n: usize) -> u32 {
        self.digits[..n]
            .iter()
            .fold(0, |sum, d| sum * 10 + u32::from(*d))
    }

    /// Whether a card network issues numbers of this length with this
    /// prefix. Obsolete 13-digit Visa numbers are left out: European
    /// article numbers have the same length and prefixes.
    fn is_issued(&self) -> bool {
        let long = (16..=19).contains(&self.len);
        match self.prefix(4) {
            // Visa.
            4000..=4999 => matches!(self.len, 16 | 19),
            // Mastercard.
            2221..=2720 | 5100..=5599 => self.len == 16,
            // American Express.
            3400..=3499 | 3700..=3799 => self.len == 15,
            // Diners Club.
            3000..=3059 | 3095 | 3600..=3699 | 3800..=3999 => {
                matches!(self.len, 14 | 16)
            },
            // JCB, Discover, UnionPay, Mir and Maestro.
            3528..=3589 |
            6011 |
            6440..=6599 |
            6200..=6299 |
            2200..=2204 |
            5018 |
            5020 |
            5038 |
            5893 |
            6304 |
            6759 |
            6761..=6763 => long,
            _ => false,
        }
    }

    /// The Luhn check: one in ten random numbers passes.
    fn passes_luhn(&self) -> bool {
        let sum: u32 = self.digits[..self.len]
            .iter()
            .rev()
            .enumerate()
            .map(|(i, d)| {
                match (i % 2, u32::from(*d)) {
                    (0, d) => d,
                    (_, d) if d > 4 => 2 * d - 9,
                    (_, d) => 2 * d,
                }
            })
            .sum();
        sum.is_multiple_of(10)
    }
}
