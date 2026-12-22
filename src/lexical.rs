//! Strict XSD lexical forms of text, shared by column profiles and
//! suggested values. Only unambiguous forms conform: integers with leading
//! zeros (`00123`, an identifier pattern) are not numbers, `INF`/`NaN` are
//! not doubles, and dates are ISO 8601 only.

use {
    crate::temporal::{Separator, Written},
    jiff::civil::DateTime,
};

pub struct DecimalLexical {
    pub integer_only: bool,
}

/// `[+-]? digits ('.' digits?)? | [+-]? '.' digits`, rejecting leading zeros
/// in the integer part (other than a single `0`).
pub fn decimal_lexical(s: &str) -> Option<DecimalLexical> {
    let body = s.strip_prefix(['+', '-']).unwrap_or(s);
    let (int, frac) = match body.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (body, None),
    };
    let digits = |t: &str| t.bytes().all(|b| b.is_ascii_digit());
    if !digits(int) || !frac.is_none_or(digits) {
        return None;
    }
    if int.is_empty() && frac.is_none_or(str::is_empty) {
        return None;
    }
    if int.len() > 1 && int.starts_with('0') {
        return None;
    }
    Some(DecimalLexical { integer_only: frac.is_none() })
}

/// A decimal mantissa with an exponent, e.g. `1.5E3`.
pub fn double_lexical(s: &str) -> bool {
    match s.split_once(['e', 'E']) {
        Some((mantissa, exp)) => {
            let exp = exp.strip_prefix(['+', '-']).unwrap_or(exp);
            decimal_lexical(mantissa).is_some() &&
                !exp.is_empty() &&
                exp.bytes().all(|b| b.is_ascii_digit())
        },
        None => false,
    }
}

/// `YYYY-MM-DDThh:mm:ss[.f]` with optional `Z`/offset (normalised to UTC);
/// a space separator, as in SQL dumps, is accepted too.
pub fn parse_date_time(s: &str) -> Option<DateTime> {
    if s.len() < 19 {
        return None;
    }
    // Long enough for any date-time; a longer text is copied.
    let mut buffer = [0u8; 64];
    let copied;
    let normalised = if s.as_bytes()[10] != b' ' {
        s
    } else if let Some(buffer) = buffer.get_mut(..s.len()) {
        buffer.copy_from_slice(s.as_bytes());
        buffer[10] = b'T';
        // A space replaced by a `T` keeps the text UTF-8.
        std::str::from_utf8(buffer).ok()?
    } else {
        let mut t = s.to_owned();
        t.replace_range(10..11, "T");
        copied = t;
        &copied
    };
    let written = Written::new(normalised);
    written
        .rfc3339()
        .map(|instant| instant.civil())
        .or_else(|| written.date_time(Separator::T))
}

/// `YYYY-MM-DD`, a valid calendar date.
pub fn is_date(s: &str) -> bool {
    s.len() == 10 && Written::new(s).date().is_some()
}

/// `hh:mm:ss[.f]`, optionally with `Z` or a `±hh:mm` offset.
pub fn is_time(s: &str) -> bool {
    let (clock, zone) = split_zone(s);
    clock.len() >= 8 &&
        clock.as_bytes()[2] == b':' &&
        Written::new(clock).time().is_some() &&
        zone.is_none_or(is_zone)
}

/// The `xsd:dateTime` lexical form of a date-time that [`parse_date_time`]
/// accepts: a space separator becomes `T`; the zone stays as written.
pub fn date_time_lexical(s: &str) -> String {
    if s.len() > 10 && s.as_bytes()[10] == b' ' {
        let mut t = s.to_owned();
        t.replace_range(10..11, "T");
        t
    } else {
        s.to_owned()
    }
}

fn split_zone(s: &str) -> (&str, Option<&str>) {
    if let Some(clock) = s.strip_suffix('Z') {
        return (clock, Some("Z"));
    }
    match s.len().checked_sub(6).filter(|&i| i >= 8) {
        Some(i) if matches!(s.as_bytes()[i], b'+' | b'-') => {
            (&s[..i], Some(&s[i..]))
        },
        _ => (s, None),
    }
}

fn is_zone(z: &str) -> bool {
    z == "Z" ||
        (z.len() == 6 &&
            matches!(z.as_bytes()[0], b'+' | b'-') &&
            z.as_bytes()[3] == b':' &&
            Written::new(&format!("{}:00", &z[1..]))
                .whole_time()
                .is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_and_times_are_strict() {
        assert!(
            is_date("2026-12-07") &&
                !is_date("2026-13-01") &&
                !is_date("07/12/2026")
        );
        assert!(
            is_time("09:30:00") &&
                is_time("09:30:00.25Z") &&
                is_time("23:59:59+01:00")
        );
        assert!(
            !is_time("9:30") && !is_time("25:00:00") && !is_time("09:30:00+1")
        );
        assert_eq!(
            date_time_lexical("2026-12-07 09:30:00"),
            "2026-12-07T09:30:00"
        );
        assert!(parse_date_time("2026-12-07 09:30:00").is_some());
    }

    #[test]
    fn date_recognition_is_pinned() {
        for s in [
            "2026-12-07",
            "2024-02-29",
            "0000-01-01",
            "+2026-1-01",
            " 2026-1-01",
            "2026- 1-01",
            "-044-03-15",
            "-0044-3-15",
        ] {
            assert!(is_date(s), "{s:?}");
        }
        for s in [
            "2026-13-01",
            "2026-02-29",
            "2026-00-10",
            "2026-1-2",
            "2026-12-7 ",
            "2026-1-001",
            "2026/12/07",
            "07-12-2026",
            "20261207",
            "2026-12-07T00:00:00",
            "",
        ] {
            assert!(!is_date(s), "{s:?}");
        }
    }

    #[test]
    fn time_recognition_is_pinned() {
        for s in [
            "09:30:00",
            "00:00:00",
            "23:59:59",
            "09:30:00.25",
            "09:30:00.123456789123",
            "09:30:00Z",
            "09:30:00.25Z",
            "23:59:59+01:00",
            "23:59:59-00:00",
            "23:59:59+23:59",
            "09: 3: 5",
            "09:3:5.5",
            "09:30:00+ 1:00",
            "09:30:00+01: 5",
        ] {
            assert!(is_time(s), "{s:?}");
        }
        for s in [
            "9:30",
            "9:30:00",
            "09:30",
            "25:00:00",
            "24:00:00",
            "09:60:00",
            "09:30:61",
            "09:30:00+1",
            "09:30:00z",
            "09:30:00 Z",
            "09:30:00.",
            "09:30:00.Z",
            "09:30:00+24:00",
            "09:30:00+01:60",
            "09:30:00+0100",
            "09:30:00+1 :00",
            "093000",
            "",
        ] {
            assert!(!is_time(s), "{s:?}");
        }
    }

    #[test]
    fn date_time_recognition_is_pinned() {
        for s in [
            "2026-12-07T09:30:00",
            "2026-12-07 09:30:00",
            "2026-12-07T09:30:00.5",
            "2026-12-07 09:30:00.123456789123",
            "2026-12-07T09:30:00Z",
            "2026-12-07T09:30:00z",
            "2026-12-07t09:30:00Z",
            "2026-12-07 09:30:00Z",
            "2026-12-07T09:30:00+05:30",
            "2026-12-07T09:30:00-00:00",
            "2026-12-07T09:30:00.5+01:00",
            "2026-12-07T09:30:00\u{2212}01:00",
            "2026-12-07T09:30:00+23:59",
            "0000-01-01T00:00:00Z",
            "2026-1-2T3:4:5.000000",
            " 2026-12-07T09:30:00",
            "+2026-12-07T09:30:00",
            "-0044-03-15T12:00:00",
        ] {
            assert!(parse_date_time(s).is_some(), "{s:?}");
        }
        for s in [
            "2026-12-07",
            "2026-1-2T3:4:5",
            "2026-12-07t09:30:00",
            "2026-12-07T09:30:00 ",
            "2026-12-07T09:30:00+0530",
            "2026-12-07T09:30:00+05",
            "2026-12-07T09:30:00+24:00",
            "2026-12-07T09:30:00+01:60",
            "2026-12-07 09:30:00 +01:00",
            "2026-12-07T09:30:00.Z",
            "2026-12-07T24:00:00",
            "2026-12-07T09:60:00Z",
            "2026-02-30T09:30:00Z",
            "2026-13-07T09:30:00",
            "2026-12-07T09:30",
            "2026-12-07T09:30:00UTC",
            "07/12/2026 09:30:00",
            "-0044-03-15T12:00:00Z",
        ] {
            assert!(parse_date_time(s).is_none(), "{s:?}");
        }
    }

    /// XSD has no leap second: `:60` is not a time.
    #[test]
    fn leap_seconds_are_not_times() {
        assert!(!is_time("23:59:60"));
        assert!(!is_time("23:59:60Z"));
        assert!(parse_date_time("2016-12-31T23:59:60Z").is_none());
        assert!(parse_date_time("2016-12-31 23:59:60").is_none());
    }
}
