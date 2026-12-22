//! Only published test and example numbers, and generated ones.

use {
    super::*,
    crate::{
        emit::CellValue,
        profile::{ColumnProfiler, ProfileBudget, ProfileMemory},
    },
    std::num::NonZeroU64,
};

/// Every text is of `kind`, or of none.
fn assert_kinds(texts: &[&str], kind: Option<PersonalKind>) {
    for text in texts {
        assert_eq!(PersonalKind::of_text(text), kind, "{text:?}");
    }
}

fn findings(
    cells: impl IntoIterator<Item = CellValue>,
) -> Vec<PersonalFinding> {
    let budget = ProfileBudget::new(ProfileMemory::from_mib(
        NonZeroU64::new(16).unwrap(),
    ));
    let mut p = ColumnProfiler::new(&budget);
    let mut text = String::new();
    for cell in cells {
        p.observe(&cell, cell.literal_in(&mut text));
    }
    p.finish().personal
}

fn texts<S: Into<String>>(
    texts: impl IntoIterator<Item = S>,
) -> Vec<PersonalFinding> {
    findings(texts.into_iter().map(|t| CellValue::Text(t.into())))
}

fn kinds(found: &[PersonalFinding]) -> Vec<PersonalKind> {
    found.iter().map(|f| f.kind).collect()
}

#[test]
fn e_mail_addresses() {
    assert_kinds(
        &[
            "ada@example.org",
            " ada.lovelace+x@mail.example.co.uk ",
            "4711@example.org",
            "GB29@example.org",
            "o'brien@example.org",
            "jörg@bücher.example",
            "ada@xn--bcher-kva.example",
            "Ada L. <ada@example.org>",
        ],
        Some(PersonalKind::EmailAddress),
    );
    assert_kinds(
        &[
            "ada",
            "@example",
            "@example.org",
            "ada@",
            "ada@localhost",
            "ada@example.1",
            "ada@example.c",
            "ada@.org",
            "ada@example..org",
            "ada@-example.org",
            "ada..l@example.org",
            ".ada@example.org",
            "ada@b@example.org",
            "ada l@example.org",
            "mail ada@example.org today",
            "git@example.org:o/r.git",
            "https://ada@example.org/",
            "left-pad@1.3.0",
            "icon@2x.png",
            "<4711.42@example.org>",
        ],
        None,
    );
    let long = format!("{}@example.org", "a".repeat(65));
    assert_kinds(&[&long], None);
}

/// The examples of the IBAN registry.
#[test]
fn bank_account_numbers() {
    assert_kinds(
        &[
            "NL91ABNA0417164300",
            "NL91 ABNA 0417 1643 00",
            "GB29NWBK60161331926819",
            "DE89370400440532013000",
            "NO9386011117947",
            "MT84MALT011000012345MTLCAST001S",
            "FR14 2004 1010 0505 0001 3M02 606",
        ],
        Some(PersonalKind::BankAccountNumber),
    );
    assert_kinds(
        &[
            // Two digits swapped, and one changed.
            "NL91ABNA0417163400",
            "NL92ABNA0417164300",
            // Too short, too long, an unknown country, misplaced spaces.
            "NL91ABNA041716430",
            "NL91ABNA04171643000",
            "XX91ABNA0417164300",
            "NL91 ABNA04 17164300",
            "nl91abna0417164300",
            "NL91",
            "AB12-3456",
            "NL91ABNA0417164300 (Ada)",
        ],
        None,
    );
}

/// The test numbers that card networks and payment providers publish.
#[test]
fn payment_card_numbers() {
    assert_kinds(
        &[
            "4111111111111111",
            "4111 1111 1111 1111",
            "4111-1111-1111-1111",
            "5555555555554444",
            "2223003122003222",
            "378282246310005",
            "3782 822463 10005",
            "6011111111111117",
            "3530111333300000",
            "30569309025904",
            "3056 930902 5904",
        ],
        Some(PersonalKind::PaymentCardNumber),
    );
    assert_kinds(
        &[
            // A wrong check digit.
            "4111111111111112",
            "378282246310006",
            // A valid check digit, but no such prefix or length.
            "1111111111111117",
            "4222222222222",
            "411111111111116",
            "490154203237518",
            // Not written like a card number.
            "4111 1111-1111 1111",
            "4111  1111 1111 1111",
            "41 11 11 11 11 11 11 11",
            "4111 1111 1111 1111 ext",
            "-4111111111111111",
            "4111111111111111.0",
            "41111111111111111111111",
        ],
        None,
    );
}

#[test]
fn payment_card_numbers_in_numeric_cells() {
    let card = Some(PersonalKind::PaymentCardNumber);
    for (cell, kind) in [
        (CellValue::Integer(4_111_111_111_111_111), card),
        (CellValue::Integer(4_111_111_111_111_112), None),
        (CellValue::Integer(-4_111_111_111_111_111), None),
        (CellValue::Integer(219_099_999), None),
        (CellValue::Double(4_111_111_111_111_111.0), card),
        (CellValue::Double(f64::NAN), None),
        (CellValue::Double(1e300), None),
        (
            CellValue::Decimal("4111111111111111".into()),
            card,
        ),
        (
            CellValue::Decimal("4111111111111111.00".into()),
            None,
        ),
        (CellValue::Boolean(true), None),
    ] {
        assert_eq!(PersonalKind::of(&cell), kind, "{cell:?}");
    }
}

/// `219-09-9999` and `078-05-1120` are void: both were printed in
/// publications.
#[test]
fn social_security_numbers() {
    assert_kinds(
        &["219-09-9999", " 078-05-1120 "],
        Some(PersonalKind::SocialSecurityNumber),
    );
    assert_kinds(
        &[
            "219099999",
            "219 09 9999",
            "000-12-3456",
            "666-12-3456",
            "900-12-3456",
            "987-65-4320",
            "219-00-9999",
            "219-09-0000",
            "219-09-999",
            "219-099-999",
            "2190-9-9999",
            "21a-09-9999",
        ],
        None,
    );
}

/// The Luhn check digit for `digits`.
fn luhn(digits: u64) -> u64 {
    let sum: u64 = digits
        .to_string()
        .bytes()
        .rev()
        .map(|b| u64::from(b - b'0'))
        .enumerate()
        .map(|(i, d)| {
            if i % 2 == 0 {
                d * 2 / 10 + d * 2 % 10
            } else {
                d
            }
        })
        .sum();
    (10 - sum % 10) % 10
}

/// A generated card number.
fn card(n: u64) -> String {
    let digits = 400_000_000_000_000 + n * 7_919;
    format!("{digits}{}", luhn(digits))
}

#[test]
fn numbers_that_match_by_chance_are_no_finding() {
    let sequence =
        |start: u64, n: u64| texts((start..start + n).map(|i| i.to_string()));
    // Every tenth of these is a valid card number.
    for n in [1, 2, 3, 5, 20, 1000] {
        assert_eq!(sequence(4_111_111_111_111_111, n), []);
    }
    assert_eq!(sequence(100_000_000, 1000), []);
    // Every 97th of these is a valid IBAN.
    let ibans =
        (0..5000).map(|i| format!("NO{:013}", 9_386_011_117_947_u64 + i));
    assert_eq!(texts(ibans), []);
    // Codes of the form ddd-dd-dddd that ignore what is never issued.
    let codes = (0..1000_u64)
        .map(|i| format!("{:03}-{:02}-{:04}", i * 37 % 1000, i * 7 % 100, i));
    assert_eq!(texts(codes), []);
}

#[test]
fn the_share_that_must_match() {
    let mix = |matching: u64, other: u64| {
        let cards = (0..matching).map(card);
        texts(cards.chain((0..other).map(|i| format!("order {i}"))))
    };
    assert_eq!(mix(80, 20), [PersonalFinding {
        kind:    PersonalKind::PaymentCardNumber,
        matches: 80,
        values:  100,
    }]);
    assert_eq!(mix(79, 21), []);
    let emails = |matching: u64| {
        texts((0..100).map(|i| {
            if i < matching {
                format!("user{i}@example.org")
            } else {
                "by phone".to_owned()
            }
        }))
    };
    assert_eq!(kinds(&emails(10)), [PersonalKind::EmailAddress]);
    assert_eq!(emails(9), []);
}

#[test]
fn one_repeated_number_is_no_finding() {
    assert_eq!(texts(vec!["4111111111111111"; 100]), []);
    assert_eq!(texts(vec!["NL91ABNA0417164300"; 100]), []);
    assert_eq!(texts(vec!["219-09-9999"; 100]), []);
    assert_eq!(kinds(&texts(vec!["ada@example.org"; 100])), [
        PersonalKind::EmailAddress
    ]);
}

#[test]
fn a_column_can_mix_kinds_and_nulls_do_not_count() {
    let mut cells = vec![CellValue::Null { source_text: None }; 100];
    for text in ["ada@example.org", "NL91ABNA0417164300", "4711"] {
        cells.push(CellValue::Text(text.into()));
    }
    cells.push(CellValue::Text("GB29NWBK60161331926819".into()));
    let found = findings(cells);
    assert_eq!(kinds(&found), [
        PersonalKind::EmailAddress,
        PersonalKind::BankAccountNumber
    ]);
    assert!(found.iter().all(|f| f.values == 4));
}

#[test]
fn an_empty_column_has_no_finding() {
    assert_eq!(findings([]), []);
}

#[test]
fn off_finds_nothing() {
    let budget = ProfileBudget::new(ProfileMemory::from_mib(
        NonZeroU64::new(16).unwrap(),
    ));
    let mut p =
        ColumnProfiler::new(&budget).with_personal_data(PersonalDataCheck::Off);
    let cell = CellValue::Text("ada@example.org".into());
    p.observe(&cell, cell.literal_in(&mut String::new()));
    assert_eq!(p.finish().personal, []);
}

#[test]
fn a_finding_says_what_it_rests_on() {
    let found = texts(["ada@example.org", "by phone"]);
    assert_eq!(
        found[0].to_string(),
        "looks like it holds e-mail addresses: 1 of 2 values match, by their \
         form alone, without a check digit"
    );
}
