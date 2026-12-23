//! Tests of column profiles.

use {
    super::*,
    crate::{emit::CellValue, term::Datatype},
    jiff::civil::DateTime,
};

fn profile(cells: &[CellValue]) -> ColumnProfile {
    let budget = ProfileBudget::new(ProfileMemory::from_mib(
        std::num::NonZeroU64::new(64).unwrap(),
    ));
    let mut p = ColumnProfiler::new(&budget);
    for c in cells {
        p.observe(c, c.literal().as_ref().map(Literal::as_ref));
    }
    p.finish()
}

fn text(s: &str) -> CellValue { CellValue::Text(s.into()) }

#[test]
fn mostly_dates_infer_xsd_date_with_evidence() {
    let mut cells: Vec<_> =
        (1..=28).map(|d| text(&format!("2026-02-{d:02}"))).collect();
    cells.push(text("unknown"));
    let mut p = profile(&cells);
    assert_eq!(p.datatype, Some((Datatype::Date, 28)));
    let (min, max) = p.extremes.take().unwrap();
    assert_eq!(
        (min.lexical(), max.lexical()),
        ("2026-02-01", "2026-02-28")
    );
    assert_eq!(min.datatype(), Datatype::Date);
    assert_eq!(p.mean, None);
}

#[test]
fn below_threshold_infers_nothing() {
    let p = profile(&[text("1"), text("2"), text("x")]);
    assert_eq!(p.datatype, None);
    assert_eq!(p.extremes, None);
}

#[test]
fn leading_zeros_are_identifiers_not_numbers() {
    let p = profile(&[text("00123"), text("00456")]);
    assert_eq!(p.datatype, None);
}

#[test]
fn integers_get_exact_statistics() {
    let p = profile(&[text("1"), text("2"), text("3"), text("4")]);
    assert_eq!(p.datatype, Some((Datatype::Integer, 4)));
    assert_eq!(p.mean, Some(2.5));
    assert!((p.std.unwrap() - 1.290_994_448_735_805_6).abs() < 1e-12);
    assert_eq!(p.percentiles, Some([1.75, 2.5, 3.25]));
    let (min, max) = p.extremes.unwrap();
    assert_eq!((min.lexical(), max.lexical()), ("1", "4"));
}

#[test]
fn decimals_and_doubles_rank_after_integers() {
    let p = profile(&[text("1.5"), text("2"), text("-0.25")]);
    assert_eq!(p.datatype, Some((Datatype::Decimal, 3)));
    let p = profile(&[text("1e3"), text("2.5E-1")]);
    assert_eq!(p.datatype, Some((Datatype::Double, 2)));
}

#[test]
fn zero_one_columns_are_integers_not_booleans() {
    let p = profile(&[text("0"), text("1"), text("1")]);
    assert_eq!(p.datatype, Some((Datatype::Integer, 3)));
    let p = profile(&[text("true"), text("false")]);
    assert_eq!(p.datatype, Some((Datatype::Boolean, 2)));
}

#[test]
fn sql_style_date_times_conform() {
    let p =
        profile(&[text("2026-11-17 18:46:00"), text("2026-11-18T09:00:00Z")]);
    assert_eq!(p.datatype, Some((Datatype::DateTime, 2)));
}

#[test]
fn nulls_and_distinct_values_are_counted_exactly() {
    let p = profile(
        &[text("a"), text("b"), text("a"), CellValue::Null {
            source_text: Some("#N/A".into()),
        }],
    );
    assert_eq!((p.count, p.null_count, p.unique), (3, 1, Some(2)));
    let (top, freq) = p.top.unwrap();
    assert_eq!((top.lexical(), freq), ("a", 2));
}

#[test]
fn top_ties_break_on_ntriples_order() {
    let p = profile(&[text("b"), text("a")]);
    assert_eq!(p.top.unwrap().0.lexical(), "a");
}

#[test]
fn spreadsheet_midnight_conforms_to_date() {
    let dt = DateTime::constant(2026, 1, 2, 0, 0, 0, 0);
    let p = profile(&[CellValue::DateTime(dt)]);
    assert_eq!(p.datatype, Some((Datatype::Date, 1)));
}

/// The least and greatest literal of a column of text cells.
fn extremes(cells: &[&str]) -> (String, String) {
    let cells: Vec<CellValue> = cells.iter().map(|s| text(s)).collect();
    let (min, max) = profile(&cells).extremes.unwrap();
    (min.lexical().to_owned(), max.lexical().to_owned())
}

#[test]
fn date_time_extremes_are_utc_with_pinned_lexical_forms() {
    let p = profile(&[
        text("2026-12-07T09:30:00+01:00"),
        text("2026-12-07 08:45:00.5"),
    ]);
    assert_eq!(p.datatype, Some((Datatype::DateTime, 2)));
    assert_eq!(
        extremes(&["2026-12-07T09:30:00+01:00", "2026-12-07 08:45:00.5"]),
        (
            "2026-12-07T08:30:00".into(),
            "2026-12-07T08:45:00.500".into()
        )
    );
    assert_eq!(
        extremes(&[
            "2026-12-07T00:15:00.000001+05:30",
            "2026-12-07T00:00:00.123456789Z",
            "0000-01-01T00:00:00+00:01",
        ]),
        (
            "-0001-12-31T23:59:00".into(),
            "2026-12-07T00:00:00.123456789".into()
        )
    );
    assert_eq!(
        extremes(&["-0044-03-15T12:00:00", "2026-1-2T3:4:5.000000"]),
        (
            "-0044-03-15T12:00:00".into(),
            "2026-01-02T03:04:05".into()
        )
    );
}

#[test]
fn date_extremes_have_pinned_lexical_forms() {
    assert_eq!(
        extremes(&["2026-12-07", "+2026-1-01", "-044-03-15"]),
        ("-0044-03-15".into(), "2026-12-07".into())
    );
    let p = profile(&[text("2026-12-07"), text("2026-1-2")]);
    assert_eq!(p.datatype, None);
}

/// A leap second is not on the `xsd:dateTime` clock.
#[test]
fn a_leap_second_is_not_a_date_time() {
    let p = profile(&[text("2016-12-31T23:59:59.5Z")]);
    assert_eq!(p.datatype, Some((Datatype::DateTime, 1)));
    let p = profile(&[text("2016-12-31T23:59:60Z")]);
    assert_eq!(p.datatype, None);
}

#[test]
fn a_spent_budget_omits_quartiles_but_keeps_exact_cheap_measures() {
    let budget = ProfileBudget::new(ProfileMemory::from_bytes(
        std::num::NonZeroU64::new(64 << 10).unwrap(),
    ));
    let mut p = ColumnProfiler::new(&budget);
    for i in 0..100_000_i64 {
        let cell = CellValue::Integer(i);
        p.observe(
            &cell,
            cell.literal().as_ref().map(Literal::as_ref),
        );
    }
    let p = p.finish();
    assert_eq!(p.count, 100_000);
    assert_eq!(p.datatype, Some((Datatype::Integer, 100_000)));
    assert_eq!(p.mean, Some(49_999.5));
    assert_eq!((p.unique, p.percentiles), (None, None));
    assert_eq!(p.omitted.measures().collect::<Vec<_>>(), [
        Measure::Unique,
        Measure::Top,
        Measure::Quartiles
    ]);
    assert_eq!(
        budget.used(),
        0,
        "a finished column gives its memory back"
    );
}
