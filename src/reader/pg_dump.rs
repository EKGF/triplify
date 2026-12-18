//! PostgreSQL plain SQL dumps (`pg_dump`): one view per `COPY` block.
//!
//! A dump holds a whole database. Each `COPY schema.table (cols) FROM stdin;`
//! block becomes one view, labelled with its table name, whose columns are
//! the `COPY` column list. `CREATE TABLE` declares the source's own column
//! types: values keep the literal datatype their type defines, and a value
//! the type cannot represent (`infinity`, a BC date) stays text. `\N` is the
//! format's own null, so it is a `raw:NullValue`. Each column records its
//! declared type verbatim as `raw:sourceType`.

use {
    super::TableBuilder,
    crate::{
        emit::{CellValue, Header, SourceEmitter},
        iri::{ColumnNumber, ViewNumber},
        lexical::decimal_lexical,
    },
    chrono::{NaiveDate, NaiveDateTime, NaiveTime},
    std::collections::HashMap,
    tokio::io::{AsyncBufReadExt, AsyncRead, BufReader},
};

/// The comment `pg_dump` writes near the top of every plain dump.
const SIGNATURE: &str = "-- PostgreSQL database dump";

/// How many leading lines may come before [`SIGNATURE`].
const SIGNATURE_LINES: usize = 32;

/// Whether the first bytes of a file are those of a plain `pg_dump` file.
pub fn has_signature(head: &[u8]) -> bool {
    String::from_utf8_lossy(head)
        .lines()
        .take(SIGNATURE_LINES)
        .any(|l| l.trim_end() == SIGNATURE)
}

/// A column type as `CREATE TABLE` declares it.
#[derive(Debug, Clone)]
struct ColumnType {
    declared: String,
    kind:     PgKind,
}

/// The declared types whose values have an XSD datatype.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PgKind {
    Integer,
    Numeric,
    Float,
    Boolean,
    Date,
    Timestamp,
    TimestampTz,
    Time,
    Bytea,
    Text,
}

impl PgKind {
    fn of(declared: &str) -> Self {
        let t = declared.to_ascii_lowercase();
        if t.ends_with("[]") {
            return Self::Text;
        }
        let zoned = t.contains("with time zone") && !t.contains("without");
        // The type name without a precision such as `(3)` or `(10,2)`.
        let base: String = t.split('(').next().unwrap_or(&t).trim().to_owned();
        if t.starts_with("timestamptz") || (t.starts_with("timestamp") && zoned)
        {
            return Self::TimestampTz;
        }
        if t.starts_with("timestamp") {
            return Self::Timestamp;
        }
        if t.starts_with("timetz") || (t.starts_with("time") && zoned) {
            return Self::Text;
        }
        if t.starts_with("time") {
            return Self::Time;
        }
        match base.as_str() {
            "smallint" | "integer" | "bigint" | "int" | "int2" | "int4" |
            "int8" | "smallserial" | "serial" | "bigserial" => Self::Integer,
            "numeric" | "decimal" => Self::Numeric,
            "real" | "double precision" | "float4" | "float8" | "float" => {
                Self::Float
            },
            "boolean" | "bool" => Self::Boolean,
            "date" => Self::Date,
            "bytea" => Self::Bytea,
            _ => Self::Text,
        }
    }

    /// The cell for one unescaped `COPY` text field.
    fn cell(self, text: String) -> CellValue {
        let typed = match self {
            Self::Integer => text.parse().ok().map(CellValue::Integer),
            Self::Numeric => {
                decimal_lexical(&text).map(|_| CellValue::Decimal(text.clone()))
            },
            Self::Float => {
                text.parse::<f64>()
                    .ok()
                    .filter(|f| f.is_finite())
                    .map(CellValue::Double)
            },
            Self::Boolean => {
                match text.as_str() {
                    "t" => Some(CellValue::Boolean(true)),
                    "f" => Some(CellValue::Boolean(false)),
                    _ => None,
                }
            },
            Self::Date => {
                NaiveDate::parse_from_str(&text, "%Y-%m-%d")
                    .ok()
                    .map(CellValue::Date)
            },
            Self::Timestamp => {
                NaiveDateTime::parse_from_str(&text, "%Y-%m-%d %H:%M:%S%.f")
                    .ok()
                    .map(CellValue::DateTime)
            },
            Self::TimestampTz => {
                timestamp_tz(&text).map(CellValue::DateTimeUtc)
            },
            Self::Time => {
                NaiveTime::parse_from_str(&text, "%H:%M:%S%.f")
                    .ok()
                    .map(CellValue::Time)
            },
            Self::Bytea => {
                text.strip_prefix("\\x")
                    .and_then(|h| hex::decode(h).ok())
                    .map(CellValue::Binary)
            },
            Self::Text => None,
        };
        typed.unwrap_or(CellValue::Text(text))
    }
}

/// `2026-12-07 09:30:00+01`, `…+05:30` or `…+05:30:15`, as `pg_dump` writes
/// a `timestamp with time zone`, normalised to UTC.
fn timestamp_tz(s: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    let at = s.rfind(['+', '-']).filter(|&i| i >= 19)?;
    let (stamp, zone) = s.split_at(at);
    let zone = match zone.len() {
        3 => format!("{zone}:00"),
        6 => zone.to_owned(),
        9 if zone.ends_with(":00") => zone[..6].to_owned(),
        _ => return None,
    };
    chrono::DateTime::parse_from_str(
        &format!("{stamp}{zone}"),
        "%Y-%m-%d %H:%M:%S%.f%:z",
    )
    .ok()
    .map(|d| d.to_utc())
}

/// A `CREATE TABLE` statement's columns, in order, keyed by unquoted name.
#[derive(Debug, Default)]
struct Tables(HashMap<String, HashMap<String, ColumnType>>);

impl Tables {
    fn types(
        &self,
        table: &str,
        columns: &[String],
    ) -> Vec<Option<ColumnType>> {
        let declared = self.0.get(table);
        columns
            .iter()
            .map(|c| declared.and_then(|t| t.get(c)).cloned())
            .collect()
    }
}

pub async fn read(
    input: impl AsyncRead + Unpin + Send,
    mut emitter: SourceEmitter,
) -> anyhow::Result<SourceEmitter> {
    let mut lines = BufReader::with_capacity(1 << 20, input);
    let mut line = Vec::new();
    let mut tables = Tables::default();
    let mut creating: Option<(String, HashMap<String, ColumnType>)> = None;
    let mut number = 0u32;
    let mut signed = false;
    let mut seen = 0usize;
    loop {
        line.clear();
        if lines.read_until(b'\n', &mut line).await? == 0 {
            break;
        }
        let text = String::from_utf8_lossy(trim_newline(&line)).into_owned();
        seen += 1;
        if !signed {
            signed = text.trim_end() == SIGNATURE;
            anyhow::ensure!(
                signed || seen < SIGNATURE_LINES,
                "not a plain pg_dump file (no '{SIGNATURE}' header); convert \
                 a custom-format dump with `pg_restore -f - dump.pgdump`"
            );
            continue;
        }
        if let Some((_, columns)) = &mut creating {
            if text.starts_with(')') {
                let (name, columns) = creating.take().expect("creating");
                tables.0.insert(name, columns);
            } else if let Some((column, declared)) = column_definition(&text) {
                columns.insert(column, ColumnType {
                    kind: PgKind::of(&declared),
                    declared,
                });
            }
            continue;
        }
        if let Some(name) = create_table(&text) {
            creating = Some((name, HashMap::new()));
            continue;
        }
        let Some((table, columns)) = copy_from_stdin(&text) else {
            continue;
        };
        number += 1;
        let types = tables.types(&table, &columns);
        let label = unquote(&table);
        let mut view = emitter.view(ViewNumber(number), Some(&label))?;
        {
            let mut builder = TableBuilder::new(&mut view, Header::FirstRow);
            for (c, name) in columns.iter().enumerate() {
                builder.cell(
                    0,
                    u32::try_from(c)?,
                    CellValue::Text(name.clone()),
                )?;
            }
            let mut row = 1u64;
            loop {
                line.clear();
                anyhow::ensure!(
                    lines.read_until(b'\n', &mut line).await? > 0,
                    "COPY data for {label} ends without '\\.'"
                );
                let data = trim_newline(&line);
                if data == b"\\." {
                    break;
                }
                for (c, field) in data.split(|&b| b == b'\t').enumerate() {
                    let cell = if field == b"\\N" {
                        CellValue::Null { source_text: None }
                    } else {
                        let text = unescape(field);
                        match types.get(c).and_then(Option::as_ref) {
                            Some(t) => t.kind.cell(text),
                            None => CellValue::Text(text),
                        }
                    };
                    builder.cell(row, u32::try_from(c)?, cell)?;
                }
                row += 1;
                builder.view().out().flush_if_full().await?;
            }
            builder.finish()?;
        }
        for (c, t) in types.iter().enumerate() {
            if let Some(t) = t {
                view.column_source_type(
                    ColumnNumber(u32::try_from(c)? + 1),
                    &t.declared,
                );
            }
        }
        let mut pending = view.take_suggestions();
        while view.emit_suggestions(&mut pending) {
            view.out().flush_if_full().await?;
        }
    }
    anyhow::ensure!(
        signed,
        "not a plain pg_dump file (no '{SIGNATURE}' header)"
    );
    emitter.out().flush().await?;
    Ok(emitter)
}

fn trim_newline(line: &[u8]) -> &[u8] {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    line.strip_suffix(b"\r").unwrap_or(line)
}

/// `CREATE [UNLOGGED] TABLE schema.table (`: the table name as written.
fn create_table(line: &str) -> Option<String> {
    let rest = line
        .strip_prefix("CREATE TABLE ")
        .or_else(|| line.strip_prefix("CREATE UNLOGGED TABLE "))?;
    let name = rest.strip_suffix(" (")?;
    Some(name.to_owned())
}

/// One `    name type [NOT NULL | DEFAULT … ],` line: the unquoted name and
/// the declared type. Table constraints are not columns.
fn column_definition(line: &str) -> Option<(String, String)> {
    let line = line.trim().trim_end_matches(',');
    for keyword in [
        "CONSTRAINT ",
        "PRIMARY KEY",
        "UNIQUE",
        "CHECK ",
        "FOREIGN KEY",
        "EXCLUDE ",
    ] {
        if line.starts_with(keyword) {
            return None;
        }
    }
    let (name, rest) = identifier(line)?;
    let rest = rest.trim_start();
    let end = [
        " NOT NULL",
        " NULL",
        " DEFAULT ",
        " COLLATE ",
        " GENERATED ",
        " CONSTRAINT ",
        " CHECK ",
        " REFERENCES ",
        " PRIMARY KEY",
        " UNIQUE",
    ]
    .iter()
    .filter_map(|k| rest.find(k))
    .min()
    .unwrap_or(rest.len());
    let declared = rest[..end].trim();
    (!declared.is_empty()).then(|| (name, declared.to_owned()))
}

/// `COPY schema.table (a, "B c") FROM stdin;`: the table and its columns.
fn copy_from_stdin(line: &str) -> Option<(String, Vec<String>)> {
    let rest = line.strip_prefix("COPY ")?.strip_suffix(") FROM stdin;")?;
    let (table, columns) = rest.split_once(" (")?;
    let mut names = Vec::new();
    let mut rest = columns.trim();
    while !rest.is_empty() {
        let (name, after) = identifier(rest)?;
        names.push(name);
        rest = after
            .trim_start()
            .strip_prefix(',')
            .unwrap_or(after)
            .trim_start();
    }
    Some((table.to_owned(), names))
}

/// A bare or double-quoted SQL identifier at the start of `s`, unquoted,
/// and what follows it.
fn identifier(s: &str) -> Option<(String, &str)> {
    if let Some(quoted) = s.strip_prefix('"') {
        let mut name = String::new();
        let mut chars = quoted.char_indices();
        while let Some((i, c)) = chars.next() {
            if c == '"' {
                if quoted[i + 1..].starts_with('"') {
                    name.push('"');
                    chars.next();
                } else {
                    return Some((name, &quoted[i + 1..]));
                }
            } else {
                name.push(c);
            }
        }
        None
    } else {
        let end = s
            .find(|c: char| c.is_whitespace() || matches!(c, ',' | ')' | '.'))
            .unwrap_or(s.len());
        (end > 0).then(|| (s[..end].to_owned(), &s[end..]))
    }
}

/// `public."My Table"` as `public.My Table`.
fn unquote(name: &str) -> String {
    let mut out = String::new();
    let mut rest = name;
    while !rest.is_empty() {
        match identifier(rest) {
            Some((part, after)) => {
                out.push_str(&part);
                rest = after;
            },
            None => return name.to_owned(),
        }
        if let Some(after) = rest.strip_prefix('.') {
            out.push('.');
            rest = after;
        } else if !rest.is_empty() {
            return name.to_owned();
        }
    }
    out
}

/// Decode `COPY` text-format escapes: `\b \f \n \r \t \v \\`, octal `\ooo`
/// and hex `\xhh`; any other escaped character stands for itself.
fn unescape(field: &[u8]) -> String {
    if !field.contains(&b'\\') {
        return String::from_utf8_lossy(field).into_owned();
    }
    let mut out = Vec::with_capacity(field.len());
    let mut i = 0;
    while i < field.len() {
        let b = field[i];
        if b != b'\\' || i + 1 == field.len() {
            out.push(b);
            i += 1;
            continue;
        }
        let next = field[i + 1];
        i += 2;
        match next {
            b'b' => out.push(0x08),
            b'f' => out.push(0x0c),
            b'n' => out.push(b'\n'),
            b'r' => out.push(b'\r'),
            b't' => out.push(b'\t'),
            b'v' => out.push(0x0b),
            b'0'..=b'7' => {
                let mut v = u32::from(next - b'0');
                for _ in 0..2 {
                    match field.get(i) {
                        Some(d @ b'0'..=b'7') => {
                            v = v * 8 + u32::from(d - b'0');
                            i += 1;
                        },
                        _ => break,
                    }
                }
                out.push(v as u8);
            },
            b'x' => {
                let hex: Vec<u8> = field[i..]
                    .iter()
                    .take(2)
                    .take_while(|d| d.is_ascii_hexdigit())
                    .copied()
                    .collect();
                if hex.is_empty() {
                    out.push(b'x');
                } else {
                    i += hex.len();
                    let s = std::str::from_utf8(&hex).unwrap_or("0");
                    out.push(u8::from_str_radix(s, 16).unwrap_or(0));
                }
            },
            other => out.push(other),
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn column_definitions_and_copy_lines_parse() {
        assert_eq!(
            column_definition("    id integer NOT NULL,"),
            Some(("id".into(), "integer".into()))
        );
        assert_eq!(
            column_definition(
                "    \"Created At\" timestamp(3) with time zone DEFAULT now()"
            ),
            Some((
                "Created At".into(),
                "timestamp(3) with time zone".into()
            ))
        );
        assert_eq!(
            column_definition("    CONSTRAINT t_pkey PRIMARY KEY (id)"),
            None
        );
        assert_eq!(
            copy_from_stdin(
                "COPY public.\"T\" (id, \"a \"\"b\"\"\") FROM stdin;"
            ),
            Some(("public.\"T\"".into(), vec![
                "id".into(),
                "a \"b\"".into()
            ]))
        );
        assert_eq!(unquote("public.\"My Table\""), "public.My Table");
    }

    #[test]
    fn declared_types_type_values_and_keep_unrepresentable_text() {
        let cell = |t: &str, v: &str| PgKind::of(t).cell(v.into());
        assert_eq!(cell("bigint", "42"), CellValue::Integer(42));
        assert_eq!(
            cell("numeric(10,2)", "10.50"),
            CellValue::Decimal("10.50".into())
        );
        assert_eq!(cell("boolean", "t"), CellValue::Boolean(true));
        assert_eq!(
            cell("timestamp without time zone", "infinity"),
            CellValue::Text("infinity".into())
        );
        assert!(
            matches!(cell("timestamp with time zone", "2026-12-07 09:30:00+01"),
            CellValue::DateTimeUtc(d) if d.to_rfc3339() == "2026-12-07T08:30:00+00:00")
        );
        assert!(matches!(
            cell("date", "2026-12-07"),
            CellValue::Date(_)
        ));
        assert_eq!(
            cell("bytea", "\\x0aff"),
            CellValue::Binary(vec![0x0a, 0xff])
        );
        assert_eq!(
            cell("integer[]", "{1,2}"),
            CellValue::Text("{1,2}".into())
        );
        assert_eq!(cell("text", "42"), CellValue::Text("42".into()));
    }

    #[test]
    fn copy_escapes_decode() {
        assert_eq!(unescape(b"a\\tb\\nc\\\\d"), "a\tb\nc\\d");
        assert_eq!(unescape(b"\\101\\x42"), "AB");
        assert!(has_signature(
            b"--\n-- PostgreSQL database dump\n--\n"
        ));
        assert!(!has_signature(b"CREATE TABLE x (id int);\n"));
    }

    /// The literal lexical form of a typed value; `None` when it stays text.
    fn lexical(declared: &str, text: &str) -> Option<String> {
        match PgKind::of(declared).cell(text.into()) {
            CellValue::Text(_) => None,
            c => Some(c.literal().unwrap().value().to_owned()),
        }
    }

    fn check(declared: &str, cases: &[(&str, Option<&str>)]) {
        for (text, expected) in cases {
            assert_eq!(
                lexical(declared, text).as_deref(),
                *expected,
                "{declared}: {text:?}"
            );
        }
    }

    #[test]
    fn timestamp_lexical_forms_and_leniency_are_pinned() {
        check("timestamp", &[
            ("2026-12-07 09:30:00", Some("2026-12-07T09:30:00")),
            (
                "2026-12-07 09:30:00.5",
                Some("2026-12-07T09:30:00.500"),
            ),
            (
                "2026-12-07 09:30:00.125",
                Some("2026-12-07T09:30:00.125"),
            ),
            (
                "2026-12-07 09:30:00.1234",
                Some("2026-12-07T09:30:00.123400"),
            ),
            (
                "2026-12-07 09:30:00.1234567",
                Some("2026-12-07T09:30:00.123456700"),
            ),
            (
                "2026-12-07 09:30:00.123456789123",
                Some("2026-12-07T09:30:00.123456789"),
            ),
            (
                "2026-12-07 09:30:00.000",
                Some("2026-12-07T09:30:00"),
            ),
            ("2026-12-07 09:30:00.", None),
            ("2026-12-07T09:30:00", None),
            ("2026-12-0709:30:00", Some("2026-12-07T09:30:00")),
            (
                "2026-12-07 \t 09:30:00",
                Some("2026-12-07T09:30:00"),
            ),
            (
                " 2026-12-07 09:30:00",
                Some("2026-12-07T09:30:00"),
            ),
            ("2026-12-07 09:30:00 ", None),
            ("2026-1-2 3:4:5", Some("2026-01-02T03:04:05")),
            ("2026- 1- 2 3: 4: 5", Some("2026-01-02T03:04:05")),
            ("2026 -01-02 03:04:05", None),
            ("26-12-07 09:30:00", Some("0026-12-07T09:30:00")),
            ("0000-01-01 00:00:00", Some("0000-01-01T00:00:00")),
            (
                "-0044-03-15 12:00:00",
                Some("-0044-03-15T12:00:00"),
            ),
            ("-44-03-15 12:00:00", Some("-0044-03-15T12:00:00")),
            (
                "+2026-12-07 09:30:00",
                Some("2026-12-07T09:30:00"),
            ),
            (
                "9999-12-31 23:59:59.999999",
                Some("9999-12-31T23:59:59.999999"),
            ),
            ("12026-01-01 00:00:00", None),
            ("2026-02-30 00:00:00", None),
            ("2026-13-01 00:00:00", None),
            ("2026-12-07 24:00:00", None),
            ("2026-12-07 09:60:00", None),
            ("2026-12-07 09:30:61", None),
            ("0000-00-00 00:00:00", None),
            ("2026-12-07 009:30:00", None),
            ("2026-12-07 09:30", None),
            ("2026-12-07 09:30:00+01", None),
            ("2026-12-07 09:30:00 .5", None),
            ("2026-12-07", None),
            ("0044-03-15 12:00:00 BC", None),
            ("infinity", None),
        ]);
    }

    #[test]
    fn date_and_time_lexical_forms_and_leniency_are_pinned() {
        check("date", &[
            ("2026-12-07", Some("2026-12-07")),
            ("2026-1-2", Some("2026-01-02")),
            (" 2026-12-07", Some("2026-12-07")),
            ("2026- 12- 07", Some("2026-12-07")),
            ("26-12-07", Some("0026-12-07")),
            ("-0044-03-15", Some("-0044-03-15")),
            ("+2026-12-07", Some("2026-12-07")),
            ("2024-02-29", Some("2024-02-29")),
            ("2026-02-29", None),
            ("2026-12-07 ", None),
            ("2026-12-007", None),
            ("2026/12/07", None),
            ("0044-03-15 BC", None),
            ("12026-01-01", None),
        ]);
        check("time", &[
            ("09:30:00", Some("09:30:00")),
            ("9:3:5", Some("09:03:05")),
            (" 09: 30: 00", Some("09:30:00")),
            ("09:30:00.25", Some("09:30:00.250")),
            ("09:30:00.000001", Some("09:30:00.000001")),
            ("09:30:00.000000001", Some("09:30:00.000000001")),
            ("09:30:00.0", Some("09:30:00")),
            ("23:59:59.9999999999", Some("23:59:59.999999999")),
            ("24:00:00", None),
            ("09:30", None),
            ("09:30:00 ", None),
            ("-09:30:00", None),
            ("09:30:00+01", None),
        ]);
    }

    #[test]
    fn timestamp_with_time_zone_is_normalised_to_utc() {
        check("timestamp with time zone", &[
            (
                "2026-12-07 09:30:00+01",
                Some("2026-12-07T08:30:00Z"),
            ),
            (
                "2026-12-07 09:30:00-08",
                Some("2026-12-07T17:30:00Z"),
            ),
            (
                "2026-12-07 09:30:00+05:30",
                Some("2026-12-07T04:00:00Z"),
            ),
            (
                "2026-12-07 09:30:00-00:30",
                Some("2026-12-07T10:00:00Z"),
            ),
            (
                "2026-12-07 09:30:00+05:30:00",
                Some("2026-12-07T04:00:00Z"),
            ),
            ("2026-12-07 09:30:00+05:30:15", None),
            (
                "2026-12-07 09:30:00+05 30",
                Some("2026-12-07T04:00:00Z"),
            ),
            ("2026-12-07 09:30:00+0530", None),
            (
                "2026-12-07 09:30:00 +01",
                Some("2026-12-07T08:30:00Z"),
            ),
            (
                "2026-12-07 09:30:00.125+00",
                Some("2026-12-07T09:30:00.125Z"),
            ),
            (
                "2026-12-07 09:30:00.5+00",
                Some("2026-12-07T09:30:00.500Z"),
            ),
            (
                "2026-12-07 00:30:00+01",
                Some("2026-12-06T23:30:00Z"),
            ),
            ("2026-1-2 3:4:5+00", None),
            (
                "2026-01-02 03:04:5.00+00",
                Some("2026-01-02T03:04:05Z"),
            ),
            (
                "0001-01-01 00:00:00+01",
                Some("0000-12-31T23:00:00Z"),
            ),
            (
                "-0044-03-15 12:00:00+00",
                Some("-0044-03-15T12:00:00Z"),
            ),
            ("2026-12-07 09:30:00+24", None),
            (
                "2026-12-07 09:30:00+23:59",
                Some("2026-12-06T09:31:00Z"),
            ),
            ("2026-12-07 09:30:00+01:60", None),
            ("2026-12-07 09:30:00", None),
            ("2026-12-07T09:30:00+01", None),
            ("0044-03-15 12:00:00+00 BC", None),
            ("infinity", None),
        ]);
    }

    /// Chrono carried leap seconds and five-digit years through to the
    /// literal.
    #[test]
    fn leap_seconds_and_years_beyond_four_digits() {
        check("timestamp", &[
            ("2016-12-31 23:59:60", Some("2016-12-31T23:59:60")),
            (
                "2016-12-31 23:59:60.5",
                Some("2016-12-31T23:59:60.500"),
            ),
            (
                "+12026-01-01 00:00:00",
                Some("+12026-01-01T00:00:00"),
            ),
            (
                "-12026-01-01 00:00:00",
                Some("-12026-01-01T00:00:00"),
            ),
        ]);
        check("date", &[
            ("+12026-01-01", Some("+12026-01-01")),
            ("-12026-01-01", Some("-12026-01-01")),
        ]);
        check("time", &[("23:59:60", Some("23:59:60"))]);
        check("timestamp with time zone", &[
            (
                "2016-12-31 23:59:60+00",
                Some("2016-12-31T23:59:60Z"),
            ),
            (
                "9999-12-31 23:59:59-01",
                Some("+10000-01-01T00:59:59Z"),
            ),
        ]);
    }

    /// A typed cell in a header row names its column by this text.
    #[test]
    fn header_text_of_dates_and_times_is_pinned() {
        let header =
            |t: &str, v: &str| PgKind::of(t).cell(v.into()).header_text();
        assert_eq!(header("date", "2026-1-2"), "2026-01-02");
        assert_eq!(header("date", "-0044-03-15"), "-0044-03-15");
        assert_eq!(
            header("timestamp", "2026-12-07 09:30:00"),
            "2026-12-07 09:30:00"
        );
        assert_eq!(
            header("timestamp", "2026-12-07 09:30:00.5"),
            "2026-12-07 09:30:00.500"
        );
        assert_eq!(
            header("timestamp", "-0044-03-15 12:00:00.000001"),
            "-0044-03-15 12:00:00.000001"
        );
        assert_eq!(
            header("timestamptz", "2026-12-07 09:30:00+01"),
            "2026-12-07T08:30:00+00:00"
        );
        assert_eq!(
            header("timestamptz", "2026-12-07 09:30:00.5+01"),
            "2026-12-07T08:30:00.500+00:00"
        );
        assert_eq!(header("time", "9:3:5"), "09:03:05");
        assert_eq!(header("time", "09:30:00.25"), "09:30:00.250");
        assert_eq!(
            header("time", "09:30:00.000000001"),
            "09:30:00.000000001"
        );
    }
}
