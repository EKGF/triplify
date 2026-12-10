use super::*;

const BASE: &str = r#"
source = "crm"
namespace = "https://example.org/crm/"
"#;

fn parse(tables: &str) -> anyhow::Result<Mapping> {
    Mapping::parse(&format!("{BASE}{tables}"))
}

fn headers(hs: &[&str]) -> BTreeMap<ColumnNumber, String> {
    hs.iter()
        .enumerate()
        .map(|(i, h)| (ColumnNumber(i as u32 + 1), (*h).to_owned()))
        .collect()
}

fn view(m: &Mapping, sheet: Option<&str>) -> ViewMapping {
    m.for_source("data.xlsx", "data.xlsx".into())
        .view(ViewNumber(1), sheet)
        .unwrap()
        .expect("a rule applies")
}

#[test]
fn rejects_unknown_fields_and_missing_namespace() {
    let e = Mapping::parse(
        "source = \"x\"\n[[table]]\nid = \"t\"\nfile = \
         \"*\"\n[[table.column]]\ncolumn = \"A\"\n",
    )
    .unwrap_err();
    assert!(format!("{e:#}").contains("namespace"), "{e:#}");
    let e =
        parse("[[table]]\nid = \"t\"\nfile = \"*\"\nkye = { column = 1 }\n")
            .unwrap_err();
    assert!(format!("{e:#}").contains("kye"), "{e:#}");
}

#[test]
fn rejects_duplicate_table_ids() {
    let t = "[[table]]\nid = \"t\"\nfile = \"*\"\nkey = { column = 1 }\n";
    let e = parse(&format!("{t}{t}")).unwrap_err();
    assert!(format!("{e:#}").contains("used twice"), "{e:#}");
}

#[test]
fn an_ambiguous_key_header_fails_naming_its_columns() {
    let m = parse(
        "[[table]]\nid = \"t\"\nfile = \"*.xlsx\"\nkey = { column = \"ID\" }\n",
    )
    .unwrap();
    let mut v = view(&m, Some("S"));
    let e = v.resolve(&headers(&["ID", "Name", "ID"])).unwrap_err();
    let e = format!("{e:#}");
    assert!(
        e.contains("ambiguous") && e.contains("1, 3"),
        "{e}"
    );
    assert!(
        e.contains("data.xlsx") && e.contains("\"S\""),
        "{e}"
    );
    let mut v = view(&m, Some("S"));
    let e = v.resolve(&headers(&["Name"])).unwrap_err();
    assert!(
        format!("{e:#}").contains("no column has header"),
        "{e:#}"
    );
}

#[test]
fn colliding_predicates_fail_naming_both_headers() {
    let m = parse(
        "[[table]]\nid = \"t\"\nfile = \"*\"\n[[table.column]]\ncolumn = \
         \"Customer ID\"\n[[table.column]]\ncolumn = \"customer-id\"\n",
    )
    .unwrap();
    let mut v = view(&m, None);
    let e = v
        .resolve(&headers(&["Customer ID", "customer-id"]))
        .unwrap_err();
    let e = format!("{e:#}");
    assert!(
        e.contains("\"Customer ID\" (column 1)") &&
            e.contains("\"customer-id\" (column 2)") &&
            e.contains("customerId"),
        "{e}"
    );
}

#[test]
fn several_rules_for_one_view_are_ambiguous() {
    let m = parse(
        "[[table]]\nid = \"a\"\nfile = \"*\"\nkey = { column = 1 \
         }\n[[table]]\nid = \"b\"\nfile = \"data.*\"\nsheet = \"S\"\nkey = { \
         column = 1 }\n",
    )
    .unwrap();
    let mut s = m.for_source("data.xlsx", "data.xlsx".into());
    assert!(s.view(ViewNumber(1), Some("S")).is_err());
    assert!(s.view(ViewNumber(2), Some("T")).unwrap().is_some());
}

#[test]
fn a_named_sheet_that_is_missing_fails() {
    let m = parse(
        "[[table]]\nid = \"t\"\nfile = \"*\"\nsheet = \"Gone\"\nkey = { \
         column = 1 }\n",
    )
    .unwrap();
    let mut s = m.for_source("data.xlsx", "data.xlsx".into());
    assert!(s.view(ViewNumber(1), Some("Other")).unwrap().is_none());
    assert!(format!("{:#}", s.finish().unwrap_err()).contains("Gone"));
}

#[test]
fn keys_keep_leading_zeros_and_fail_when_blank_or_missing() {
    let m = parse(
        "[[table]]\nid = \"t\"\nfile = \"*\"\nkey = { column = \"Code\" }\n",
    )
    .unwrap();
    let mut v = view(&m, Some("S"));
    v.resolve(&headers(&["Code", "Name"])).unwrap();
    let code = CellValue::Text("00123".into());
    let name = CellValue::Text("x".into());
    let (key, _) = v
        .row_key(RowNumber(0), 2, &[(ColumnNumber(1), &code)])
        .unwrap()
        .unwrap();
    assert_eq!(key.as_str(), "00123");
    let e = v
        .row_key(RowNumber(1), 3, &[(ColumnNumber(2), &name)])
        .unwrap_err();
    let e = format!("{e:#}");
    assert!(
        e.contains("missing") && e.contains("row 3"),
        "{e}"
    );
    let null = CellValue::Null { source_text: Some("#N/A".into()) };
    let e = v
        .row_key(RowNumber(2), 4, &[(ColumnNumber(1), &null)])
        .unwrap_err();
    assert!(format!("{e:#}").contains("blank"), "{e:#}");
    let e = v
        .row_key(RowNumber(3), 5, &[(ColumnNumber(1), &code)])
        .unwrap_err();
    let e = format!("{e:#}");
    assert!(
        e.contains("duplicate key \"00123\"") &&
            e.contains("viewRowNumber 0 and 3"),
        "{e}"
    );
}

#[test]
fn keys_use_the_captured_text_unless_normalization_is_selected() {
    let rules = "[[table.strip]]\ncolumn = 1\nprefixes = [\"ID-\"]\n";
    let m = parse(&format!(
        "[[table]]\nid = \"p\"\nfile = \"plain.csv\"\nkey = {{ column = 1 \
         }}\n{rules}[[table]]\nid = \"n\"\nfile = \"norm.csv\"\nkey = {{ \
         column = 1, normalize = true }}\n{rules}"
    ))
    .unwrap();
    let cell = CellValue::Text("ID-7".into());
    let key = |file: &str| {
        let mut v = m
            .for_source(file, file.into())
            .view(ViewNumber(1), None)
            .unwrap()
            .unwrap();
        v.resolve(&headers(&["k"])).unwrap();
        let (k, _) = v
            .row_key(RowNumber(0), 2, &[(ColumnNumber(1), &cell)])
            .unwrap()
            .unwrap();
        k.as_str().to_owned()
    };
    assert_eq!(key("plain.csv"), "ID-7");
    assert_eq!(key("norm.csv"), "7");
}

#[test]
fn normalizing_a_key_needs_a_strip_rule() {
    let m = parse(
        "[[table]]\nid = \"t\"\nfile = \"*\"\nkey = { column = 1, normalize = \
         true }\n",
    )
    .unwrap();
    let mut v = view(&m, None);
    assert!(v.resolve(&headers(&["k"])).is_err());
}

#[test]
fn typed_cells_are_never_normalized() {
    let m = parse(
        "[[table]]\nid = \"t\"\nfile = \"*\"\n[[table.strip]]\ncolumn = \
         \"Org\"\nprefixes = [\"Company/\", \"Company/Europe/\"]\n",
    )
    .unwrap();
    let mut v = view(&m, None);
    v.resolve(&headers(&["Org"])).unwrap();
    let c = ColumnNumber(1);
    let t = CellValue::Text("Company/Europe/Sales".into());
    assert_eq!(v.normalize(c, &t), Some("Sales"));
    assert_eq!(
        v.normalize(c, &CellValue::Text("Other".into())),
        None
    );
    assert_eq!(v.normalize(c, &CellValue::Integer(7)), None);
    assert_eq!(v.normalize(ColumnNumber(2), &t), None);
}
