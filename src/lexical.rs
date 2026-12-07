//! Strict XSD lexical forms of text, shared by column profiles and
//! suggested values. Only unambiguous forms conform: integers with leading
//! zeros (`00123`, an identifier pattern) are not numbers, `INF`/`NaN` are
//! not doubles, and dates are ISO 8601 only.

use chrono::{NaiveDate, NaiveDateTime, NaiveTime};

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
pub fn parse_date_time(s: &str) -> Option<NaiveDateTime> {
    if s.len() < 19 {
        return None;
    }
    let normalised = if s.as_bytes()[10] == b' ' {
        let mut t = s.to_owned();
        t.replace_range(10..11, "T");
        t
    } else {
        s.to_owned()
    };
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(&normalised) {
        return Some(dt.naive_utc());
    }
    NaiveDateTime::parse_from_str(&normalised, "%Y-%m-%dT%H:%M:%S%.f").ok()
}

/// `YYYY-MM-DD`, a valid calendar date.
pub fn is_date(s: &str) -> bool {
    s.len() == 10 && NaiveDate::parse_from_str(s, "%Y-%m-%d").is_ok()
}

/// `hh:mm:ss[.f]`, optionally with `Z` or a `±hh:mm` offset.
pub fn is_time(s: &str) -> bool {
    let (clock, zone) = split_zone(s);
    clock.len() >= 8 &&
        clock.as_bytes()[2] == b':' &&
        NaiveTime::parse_from_str(clock, "%H:%M:%S%.f").is_ok() &&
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
            NaiveTime::parse_from_str(
                &format!("{}:00", &z[1..]),
                "%H:%M:%S",
            )
            .is_ok())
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
}
