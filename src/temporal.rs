//! Dates and times: the `jiff` types of the cell model, their XSD lexical
//! forms, and the reading of dates and times from source text.
//!
//! The lexical forms and the accepted text are those Triplify has always
//! had, so the emitted RDF does not depend on the date library:
//!
//! - a fraction of a second is written with 3, 6 or 9 digits, whichever is the
//!   shortest that is exact, and not at all when it is zero;
//! - a year is written with at least four digits, a negative year with a
//!   leading `-`;
//! - numbers in text may be shorter than their full width (`2026-1-2`) and may
//!   follow whitespace.
//!
//! Years outside `-9999..=9999` and the leap second `:60` have no `jiff`
//! value: such text is not a date or time.

#[cfg(feature = "standalone")]
use jiff::Span;
use jiff::{
    SignedDuration,
    Timestamp,
    civil::{Date, DateTime, Time},
    tz::Offset,
};

/// An instant as its wall clock in UTC.
///
/// Unlike [`Timestamp`] this covers every second of the years
/// `-9999..=9999`, including the last day of year 9999 that sources use as
/// "forever".
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UtcDateTime(DateTime);

impl UtcDateTime {
    /// The instant whose wall clock in UTC is `utc`.
    pub const fn new(utc: DateTime) -> Self { Self(utc) }

    /// The instant whose wall clock is `local` in a zone `offset_seconds`
    /// east of UTC; `None` when its UTC year leaves `-9999..=9999`.
    pub fn from_local(local: DateTime, offset_seconds: i32) -> Option<Self> {
        local
            .checked_sub(SignedDuration::from_secs(i64::from(
                offset_seconds,
            )))
            .ok()
            .map(Self)
    }

    /// The wall clock in UTC.
    pub const fn civil(self) -> DateTime { self.0 }
}

impl From<Timestamp> for UtcDateTime {
    fn from(instant: Timestamp) -> Self {
        Self(Offset::UTC.to_datetime(instant))
    }
}

/// The XSD lexical form of a date or time value.
pub trait XsdLexical {
    /// Appends the lexical form to `out`.
    fn write_xsd_lexical(&self, out: &mut String);

    /// The lexical form.
    fn xsd_lexical(&self) -> String {
        let mut out = String::with_capacity(35);
        self.write_xsd_lexical(&mut out);
        out
    }
}

/// `YYYY-MM-DD`.
impl XsdLexical for Date {
    fn write_xsd_lexical(&self, out: &mut String) {
        let year = self.year();
        if year < 0 {
            out.push('-');
        }
        push_padded(out, u32::from(year.unsigned_abs()), 4);
        out.push('-');
        push_padded(out, u32::from(self.month().unsigned_abs()), 2);
        out.push('-');
        push_padded(out, u32::from(self.day().unsigned_abs()), 2);
    }
}

/// `hh:mm:ss[.fff[fff[fff]]]`.
impl XsdLexical for Time {
    fn write_xsd_lexical(&self, out: &mut String) {
        push_padded(out, u32::from(self.hour().unsigned_abs()), 2);
        out.push(':');
        push_padded(out, u32::from(self.minute().unsigned_abs()), 2);
        out.push(':');
        push_padded(out, u32::from(self.second().unsigned_abs()), 2);
        let nanos = self.subsec_nanosecond().unsigned_abs();
        if nanos == 0 {
            return;
        }
        out.push('.');
        if nanos.is_multiple_of(1_000_000) {
            push_padded(out, nanos / 1_000_000, 3);
        } else if nanos.is_multiple_of(1_000) {
            push_padded(out, nanos / 1_000, 6);
        } else {
            push_padded(out, nanos, 9);
        }
    }
}

/// `YYYY-MM-DDThh:mm:ss[.f]`, without a zone.
impl XsdLexical for DateTime {
    fn write_xsd_lexical(&self, out: &mut String) {
        self.date().write_xsd_lexical(out);
        out.push('T');
        self.time().write_xsd_lexical(out);
    }
}

/// `YYYY-MM-DDThh:mm:ss[.f]Z`.
impl XsdLexical for UtcDateTime {
    fn write_xsd_lexical(&self, out: &mut String) {
        self.0.write_xsd_lexical(out);
        out.push('Z');
    }
}

/// `YYYY-MM-DDThh:mm:ss[.f]+00:00`, the form of the provenance instants.
impl XsdLexical for Timestamp {
    fn write_xsd_lexical(&self, out: &mut String) {
        Offset::UTC.to_datetime(*self).write_xsd_lexical(out);
        out.push_str("+00:00");
    }
}

/// Appends `value` in decimal, zero-padded to `width` digits.
fn push_padded(out: &mut String, value: u32, width: usize) {
    let mut buffer = itoa::Buffer::new();
    let digits = buffer.format(value);
    for _ in digits.len()..width {
        out.push('0');
    }
    out.push_str(digits);
}

/// A count of fixed-size ticks since the Unix epoch on some wall clock, as
/// columnar and spreadsheet formats store dates, times and timestamps.
#[cfg(feature = "standalone")]
#[derive(Debug, Clone, Copy)]
pub(crate) struct SinceEpoch {
    seconds: i64,
    /// `0..1_000_000_000`
    nanos:   i32,
}

#[cfg(feature = "standalone")]
impl SinceEpoch {
    const EPOCH: DateTime = DateTime::constant(1970, 1, 1, 0, 0, 0, 0);

    /// `count` ticks of which `per_second` (a power of ten up to 10⁹) make
    /// a second; a negative count is before the epoch.
    pub(crate) fn ticks(count: i64, per_second: u32) -> Self {
        let per_second = i64::from(per_second);
        let nanos = count.rem_euclid(per_second) * (1_000_000_000 / per_second);
        Self {
            seconds: count.div_euclid(per_second),
            nanos:   i32::try_from(nanos)
                .expect("less than a second of nanoseconds"),
        }
    }

    /// The date `days` after the epoch; `None` outside years `-9999..=9999`.
    pub(crate) fn date(days: i32) -> Option<Date> {
        let span = Span::new().try_days(i64::from(days)).ok()?;
        Self::EPOCH.date().checked_add(span).ok()
    }

    /// The wall clock; `None` outside years `-9999..=9999`.
    pub(crate) fn date_time(self) -> Option<DateTime> {
        Self::EPOCH
            .checked_add(SignedDuration::from_secs(self.seconds))
            .ok()?
            .checked_add(SignedDuration::from_nanos(i64::from(self.nanos)))
            .ok()
    }

    /// The time of day, for a count within the first day after the epoch;
    /// `None` for any other count.
    pub(crate) fn time(self) -> Option<Time> {
        if !(0..86_400).contains(&self.seconds) {
            return None;
        }
        let part = |n: i64| i8::try_from(n).ok();
        Time::new(
            part(self.seconds / 3_600)?,
            part(self.seconds / 60 % 60)?,
            part(self.seconds % 60)?,
            self.nanos,
        )
        .ok()
    }
}

/// What separates the date from the time in a date-time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Separator {
    /// The letter `T`.
    T,
    /// Any whitespace, or none at all.
    #[cfg(feature = "standalone")]
    Whitespace,
}

/// Source text to read as a date or time.
///
/// The accepted text is deliberately that of the `strftime`-style patterns
/// Triplify used to read it with, because what is recognised decides what
/// is emitted:
///
/// - a number may have fewer digits than its width (`2026-1-2 3:4:5`) and may
///   follow whitespace (`2026- 1- 2`);
/// - an unsigned year has at most four digits, a year with a `+` or `-` sign
///   any number;
/// - a fraction is `.` and at least one digit; digits beyond the ninth are
///   dropped;
/// - nothing may follow the value.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Written<'a>(&'a str);

impl<'a> Written<'a> {
    pub(crate) const fn new(text: &'a str) -> Self { Self(text) }

    /// `YYYY-MM-DD`.
    pub(crate) fn date(self) -> Option<Date> {
        let mut scan = Scanner(self.0);
        let date = scan.date()?;
        scan.end()?;
        date.value()
    }

    /// `hh:mm:ss[.f]`.
    pub(crate) fn time(self) -> Option<Time> {
        let mut scan = Scanner(self.0);
        let time = scan.time(true)?;
        scan.end()?;
        time.value()
    }

    /// `hh:mm:ss`, without a fraction.
    pub(crate) fn whole_time(self) -> Option<Time> {
        let mut scan = Scanner(self.0);
        let time = scan.time(false)?;
        scan.end()?;
        time.value()
    }

    /// `YYYY-MM-DD`, the separator, `hh:mm:ss[.f]`; no zone.
    pub(crate) fn date_time(self, separator: Separator) -> Option<DateTime> {
        let mut scan = Scanner(self.0);
        let date = scan.date()?;
        match separator {
            Separator::T => scan.literal(b'T')?,
            #[cfg(feature = "standalone")]
            Separator::Whitespace => scan.whitespace(),
        }
        let time = scan.time(true)?;
        scan.end()?;
        Some(DateTime::from_parts(date.value()?, time.value()?))
    }

    /// `YYYY-MM-DDThh:mm:ss[.f]` with optional whitespace around every
    /// part but the fraction; no zone.
    #[cfg(feature = "standalone")]
    pub(crate) fn spaced_date_time(self) -> Option<DateTime> {
        let mut scan = Scanner(self.0);
        let year = scan.year()?;
        scan.whitespace();
        scan.literal(b'-')?;
        let month = scan.number(2)?;
        scan.whitespace();
        scan.literal(b'-')?;
        let day = scan.number(2)?;
        scan.whitespace();
        scan.literal(b'T')?;
        let hour = scan.number(2)?;
        scan.whitespace();
        scan.literal(b':')?;
        let minute = scan.number(2)?;
        scan.whitespace();
        scan.literal(b':')?;
        let second = scan.number(2)?;
        let nanos = scan.fraction()?;
        scan.whitespace();
        scan.end()?;
        Some(DateTime::from_parts(
            DateFields { year, month, day }.value()?,
            TimeFields { hour, minute, second, nanos }.value()?,
        ))
    }

    /// `YYYY-MM-DD hh:mm:ss[.f]±hh:mm`, as SQL dumps write an instant: the
    /// offset may follow whitespace, and its colon may be missing,
    /// repeated or whitespace.
    #[cfg(feature = "standalone")]
    pub(crate) fn offset_date_time(self) -> Option<UtcDateTime> {
        let mut scan = Scanner(self.0);
        let date = scan.date()?;
        scan.whitespace();
        let time = scan.time(true)?;
        scan.whitespace();
        let offset = scan.offset(false, Scanner::colons_or_whitespace)?;
        scan.end()?;
        UtcDateTime::from_local(
            DateTime::from_parts(date.value()?, time.value()?),
            offset,
        )
    }

    /// RFC 3339: every number at full width, `T`, `t` or a space between
    /// date and time, and `Z`, `z` or `±hh:mm` for the zone.
    pub(crate) fn rfc3339(self) -> Option<UtcDateTime> {
        let bytes = self.0.as_bytes();
        let digits = |at: usize, count: usize| {
            bytes.get(at..at + count)?.iter().try_fold(0i64, |n, b| {
                b.is_ascii_digit().then(|| n * 10 + i64::from(b - b'0'))
            })
        };
        let is = |at: usize, expected: &[u8]| {
            bytes.get(at).is_some_and(|b| expected.contains(b))
        };
        let year = digits(0, 4)?;
        let month = digits(5, 2)?;
        let day = digits(8, 2)?;
        let hour = digits(11, 2)?;
        let minute = digits(14, 2)?;
        let second = digits(17, 2)?;
        if !(is(4, b"-") &&
            is(7, b"-") &&
            is(10, b"tT ") &&
            is(13, b":") &&
            is(16, b":"))
        {
            return None;
        }
        // The first 19 bytes are ASCII, so 19 is a character boundary.
        let mut scan = Scanner(&self.0[19..]);
        let nanos = scan.fraction()?;
        let offset = scan.offset(true, Scanner::one_colon)?;
        scan.end()?;
        UtcDateTime::from_local(
            DateTime::from_parts(
                DateFields { year, month, day }.value()?,
                TimeFields { hour, minute, second, nanos }.value()?,
            ),
            offset,
        )
    }
}

/// The numbers of a scanned date, not yet checked against the calendar.
struct DateFields {
    year:  i64,
    month: i64,
    day:   i64,
}

impl DateFields {
    /// The date; `None` when it is not on the calendar or its year is
    /// outside `-9999..=9999`.
    fn value(&self) -> Option<Date> {
        Date::new(
            i16::try_from(self.year).ok()?,
            i8::try_from(self.month).ok()?,
            i8::try_from(self.day).ok()?,
        )
        .ok()
    }
}

/// The numbers of a scanned time of day, not yet checked against the clock.
struct TimeFields {
    hour:   i64,
    minute: i64,
    second: i64,
    nanos:  i32,
}

impl TimeFields {
    /// The time; `None` when it is not on the clock. A leap second (`:60`)
    /// is not on the clock.
    fn value(&self) -> Option<Time> {
        Time::new(
            i8::try_from(self.hour).ok()?,
            i8::try_from(self.minute).ok()?,
            i8::try_from(self.second).ok()?,
            self.nanos,
        )
        .ok()
    }
}

/// The unread rest of a text; every method consumes what it recognises.
struct Scanner<'a>(&'a str);

impl<'a> Scanner<'a> {
    /// Skips any whitespace.
    fn whitespace(&mut self) { self.0 = self.0.trim_start(); }

    /// Succeeds when nothing is left.
    fn end(&self) -> Option<()> { self.0.is_empty().then_some(()) }

    /// One ASCII character.
    fn literal(&mut self, expected: u8) -> Option<()> {
        (self.0.as_bytes().first() == Some(&expected)).then(|| {
            self.0 = &self.0[1..];
        })
    }

    /// One to `max` digits; further digits are left unread.
    fn digits(&mut self, max: usize) -> Option<i64> {
        let count = self
            .0
            .bytes()
            .take(max)
            .take_while(u8::is_ascii_digit)
            .count();
        if count == 0 {
            return None;
        }
        let (digits, rest) = self.0.split_at(count);
        self.0 = rest;
        digits.parse().ok()
    }

    /// Optional whitespace, then one to `max` digits.
    fn number(&mut self, max: usize) -> Option<i64> {
        self.whitespace();
        self.digits(max)
    }

    /// Optional whitespace, then a year: up to four digits, or a sign and
    /// any number of digits.
    fn year(&mut self) -> Option<i64> {
        self.whitespace();
        match self.0.as_bytes().first() {
            Some(b'-') => {
                self.0 = &self.0[1..];
                self.digits(usize::MAX).map(|year| -year)
            },
            Some(b'+') => {
                self.0 = &self.0[1..];
                self.digits(usize::MAX)
            },
            _ => self.digits(4),
        }
    }

    /// `Y-M-D`.
    fn date(&mut self) -> Option<DateFields> {
        let year = self.year()?;
        self.literal(b'-')?;
        let month = self.number(2)?;
        self.literal(b'-')?;
        let day = self.number(2)?;
        Some(DateFields { year, month, day })
    }

    /// `h:m:s`, with a fraction when `fraction` allows one.
    fn time(&mut self, fraction: bool) -> Option<TimeFields> {
        let hour = self.number(2)?;
        self.literal(b':')?;
        let minute = self.number(2)?;
        self.literal(b':')?;
        let second = self.number(2)?;
        let nanos = if fraction { self.fraction()? } else { 0 };
        Some(TimeFields { hour, minute, second, nanos })
    }

    /// The nanoseconds of an optional `.` and digits; zero without a `.`.
    /// A `.` without a digit fails; digits beyond the ninth are dropped.
    fn fraction(&mut self) -> Option<i32> {
        if !self.0.starts_with('.') {
            return Some(0);
        }
        self.0 = &self.0[1..];
        let before = self.0.len();
        let value = self.digits(9)?;
        let scale = 10i64.pow(u32::try_from(9 - (before - self.0.len())).ok()?);
        self.0 = self.0.trim_start_matches(|c: char| c.is_ascii_digit());
        i32::try_from(value * scale).ok()
    }

    /// A UTC offset in seconds east: a sign (`+`, `-` or U+2212), two
    /// digits of hours, the `colon`, two digits of minutes up to 59; with
    /// `zulu` also `Z` or `z`. Offsets of a day or more fail.
    fn offset(
        &mut self,
        zulu: bool,
        colon: fn(&mut Self) -> Option<()>,
    ) -> Option<i32> {
        if zulu && matches!(self.0.as_bytes().first(), Some(b'Z' | b'z')) {
            self.0 = &self.0[1..];
            return Some(0);
        }
        let sign = match self.0.chars().next()? {
            '+' => 1,
            '-' | '\u{2212}' => -1,
            _ => return None,
        };
        self.0 = &self.0[self.0.chars().next()?.len_utf8()..];
        let hours = self.two_digits()?;
        colon(self)?;
        let minutes = self.two_digits().filter(|m| *m < 60)?;
        let seconds = hours * 3_600 + minutes * 60;
        (seconds < 86_400).then_some(sign * seconds)
    }

    /// Exactly two digits.
    fn two_digits(&mut self) -> Option<i32> {
        let number = match self.0.as_bytes() {
            [a @ b'0'..=b'9', b @ b'0'..=b'9', ..] => {
                i32::from(a - b'0') * 10 + i32::from(b - b'0')
            },
            _ => return None,
        };
        self.0 = &self.0[2..];
        Some(number)
    }

    /// Exactly one `:`.
    fn one_colon(&mut self) -> Option<()> { self.literal(b':') }

    /// Any run of `:` and whitespace, or nothing.
    #[cfg(feature = "standalone")]
    #[expect(
        clippy::unnecessary_wraps,
        reason = "the signature of an offset colon scanner"
    )]
    fn colons_or_whitespace(&mut self) -> Option<()> {
        self.0 = self
            .0
            .trim_start_matches(|c: char| c == ':' || c.is_whitespace());
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(year: i16, month: i8, day: i8) -> Date {
        Date::new(year, month, day).unwrap()
    }

    fn time(hour: i8, minute: i8, second: i8, nanos: i32) -> Time {
        Time::new(hour, minute, second, nanos).unwrap()
    }

    #[test]
    fn years_have_at_least_four_digits_and_a_sign_only_when_negative() {
        assert_eq!(date(2026, 12, 7).xsd_lexical(), "2026-12-07");
        assert_eq!(date(26, 1, 2).xsd_lexical(), "0026-01-02");
        assert_eq!(date(0, 1, 1).xsd_lexical(), "0000-01-01");
        assert_eq!(date(-1, 12, 31).xsd_lexical(), "-0001-12-31");
        assert_eq!(Date::MIN.xsd_lexical(), "-9999-01-01");
        assert_eq!(Date::MAX.xsd_lexical(), "9999-12-31");
    }

    #[test]
    fn fractions_have_three_six_or_nine_digits() {
        assert_eq!(time(9, 30, 0, 0).xsd_lexical(), "09:30:00");
        assert_eq!(
            time(9, 30, 0, 500_000_000).xsd_lexical(),
            "09:30:00.500"
        );
        assert_eq!(
            time(9, 30, 0, 1_000_000).xsd_lexical(),
            "09:30:00.001"
        );
        assert_eq!(
            time(9, 30, 0, 120_000).xsd_lexical(),
            "09:30:00.000120"
        );
        assert_eq!(
            time(9, 30, 0, 1).xsd_lexical(),
            "09:30:00.000000001"
        );
        assert_eq!(Time::MAX.xsd_lexical(), "23:59:59.999999999");
    }

    #[test]
    fn instants_end_in_their_own_utc_designator() {
        let civil = DateTime::from_parts(
            date(2026, 12, 7),
            time(9, 30, 0, 250_000_000),
        );
        assert_eq!(civil.xsd_lexical(), "2026-12-07T09:30:00.250");
        assert_eq!(
            UtcDateTime::new(civil).xsd_lexical(),
            "2026-12-07T09:30:00.250Z"
        );
        assert_eq!(
            UtcDateTime::new(DateTime::MAX).xsd_lexical(),
            "9999-12-31T23:59:59.999999999Z"
        );
        let instant = Timestamp::new(1_796_635_800, 250_000_000).unwrap();
        assert_eq!(
            instant.xsd_lexical(),
            "2026-12-07T09:30:00.250+00:00"
        );
        assert_eq!(
            UtcDateTime::from(instant),
            UtcDateTime::new(civil)
        );
    }

    #[test]
    fn a_local_wall_clock_moves_to_utc_by_its_offset() {
        let local = DateTime::from_parts(date(2026, 12, 7), time(0, 30, 0, 0));
        assert_eq!(
            UtcDateTime::from_local(local, 3_600).unwrap().xsd_lexical(),
            "2026-12-06T23:30:00Z"
        );
        assert_eq!(
            UtcDateTime::from_local(local, -19_800)
                .unwrap()
                .xsd_lexical(),
            "2026-12-07T06:00:00Z"
        );
        assert_eq!(UtcDateTime::from_local(DateTime::MAX, -1), None);
        assert_eq!(UtcDateTime::from_local(DateTime::MIN, 1), None);
    }

    #[test]
    fn written_numbers_may_be_short_and_follow_whitespace() {
        assert_eq!(
            Written::new(" 2026- 1- 2").date(),
            Some(date(2026, 1, 2))
        );
        assert_eq!(
            Written::new("-44-3-15").date(),
            Some(date(-44, 3, 15))
        );
        assert_eq!(Written::new("12026-01-01").date(), None);
        assert_eq!(Written::new("2026-01-01 ").date(), None);
        assert_eq!(
            Written::new("9:3:5.5").time(),
            Some(time(9, 3, 5, 500_000_000))
        );
        assert_eq!(Written::new("09:30:00.5").whole_time(), None);
        assert_eq!(Written::new("09:30:00.").time(), None);
    }

    #[test]
    fn years_beyond_four_digits_and_leap_seconds_are_not_values() {
        assert_eq!(Written::new("+10000-01-01").date(), None);
        assert_eq!(Written::new("-10000-01-01").date(), None);
        assert_eq!(Written::new("23:59:60").time(), None);
        assert_eq!(
            Written::new("2016-12-31T23:59:60Z").rfc3339(),
            None
        );
        assert_eq!(
            Written::new("2016-12-31T23:59:60").date_time(Separator::T),
            None
        );
    }
}
