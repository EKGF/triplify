//! MySQL and MariaDB SQL dumps (`mysqldump`, `mariadb-dump`): one view per
//! table.
//!
//! A dump holds a whole database. The `INSERT INTO `t` VALUES (…),(…);`
//! statements of one table become one view, labelled with its table name,
//! whose columns are the `INSERT` column list (`--complete-insert`) or else
//! the `CREATE TABLE` columns in order. `CREATE TABLE` declares the source's
//! own column types: values keep the literal datatype their type defines, and
//! a value the type cannot represent (a `0000-00-00` date, a `-838:59:59`
//! time) stays text. SQL `NULL` is a `raw:NullValue`. Each column records its
//! declared type verbatim as `raw:sourceType`.
//!
//! `TIMESTAMP` values are UTC when the dump sets `TIME_ZONE='+00:00'`, as
//! `mysqldump` does unless `--skip-tz-utc` is given; otherwise they carry no
//! zone. Statements are parsed byte by byte as they stream in, so an extended
//! insert never has to fit in memory whole.

use {
    super::TableBuilder,
    crate::{
        emit::{CellValue, Header, SourceEmitter},
        iri::{ColumnNumber, ViewNumber},
        lexical::decimal_lexical,
    },
    chrono::{NaiveDate, NaiveDateTime, NaiveTime},
    std::collections::{HashMap, HashSet},
    tokio::io::{AsyncBufReadExt, AsyncRead, BufReader},
};

/// The comments `mysqldump` and `mariadb-dump` write near the top of a dump.
const SIGNATURES: [&str; 2] = ["-- MySQL dump ", "-- MariaDB dump "];

/// How many leading lines may come before a signature.
const SIGNATURE_LINES: usize = 32;

/// The statement `mysqldump` writes unless `--skip-tz-utc` is given.
const UTC: &str = "SET TIME_ZONE='+00:00'";

/// Whether the first bytes of a file are those of a MySQL or MariaDB dump.
pub fn has_signature(head: &[u8]) -> bool {
    String::from_utf8_lossy(head)
        .lines()
        .take(SIGNATURE_LINES)
        .any(is_signature)
}

fn is_signature(line: &str) -> bool {
    SIGNATURES.iter().any(|s| line.starts_with(s))
}

/// A column type as `CREATE TABLE` declares it.
#[derive(Debug, Clone)]
struct ColumnType {
    declared: String,
    kind:     MyKind,
}

/// The declared types whose values have an XSD datatype.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MyKind {
    Integer,
    Decimal,
    Float,
    Date,
    DateTime,
    Timestamp,
    Time,
    Year,
    Binary,
    Text,
}

impl MyKind {
    fn of(declared: &str) -> Self {
        let t = declared.to_ascii_lowercase();
        let base = t.split(['(', ' ']).next().unwrap_or(&t);
        match base {
            "tinyint" | "smallint" | "mediumint" | "int" | "integer" |
            "bigint" | "bool" | "boolean" => Self::Integer,
            "decimal" | "numeric" | "dec" | "fixed" => Self::Decimal,
            "float" | "double" | "real" => Self::Float,
            "date" => Self::Date,
            "datetime" => Self::DateTime,
            "timestamp" => Self::Timestamp,
            "time" => Self::Time,
            "year" => Self::Year,
            "binary" | "varbinary" | "tinyblob" | "blob" | "mediumblob" |
            "longblob" | "bit" => Self::Binary,
            _ => Self::Text,
        }
    }

    /// The cell for one value; `utc` says whether `TIMESTAMP`s are UTC.
    fn cell(self, value: SqlValue, utc: bool) -> CellValue {
        let text = match value {
            SqlValue::Null => return CellValue::Null { source_text: None },
            SqlValue::Binary(bytes) => return CellValue::Binary(bytes),
            // A blob dumped as a plain string is still its bytes.
            SqlValue::Text(bytes) if self == Self::Binary => {
                return CellValue::Binary(bytes);
            },
            SqlValue::Text(bytes) => {
                String::from_utf8(bytes).unwrap_or_else(|e| {
                    String::from_utf8_lossy(e.as_bytes()).into_owned()
                })
            },
            SqlValue::Bare(text) => text,
        };
        let stamp = |s: &str| {
            NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S%.f").ok()
        };
        let typed = match self {
            Self::Integer | Self::Year => {
                text.parse().ok().map(CellValue::Integer)
            },
            Self::Decimal => {
                decimal_lexical(&text).map(|_| CellValue::Decimal(text.clone()))
            },
            Self::Float => {
                text.parse::<f64>()
                    .ok()
                    .filter(|f| f.is_finite())
                    .map(CellValue::Double)
            },
            Self::Date => {
                NaiveDate::parse_from_str(&text, "%Y-%m-%d")
                    .ok()
                    .map(CellValue::Date)
            },
            Self::DateTime => stamp(&text).map(CellValue::DateTime),
            Self::Timestamp if utc => {
                stamp(&text).map(|d| CellValue::DateTimeUtc(d.and_utc()))
            },
            Self::Timestamp => stamp(&text).map(CellValue::DateTime),
            Self::Time => {
                NaiveTime::parse_from_str(&text, "%H:%M:%S%.f")
                    .ok()
                    .map(CellValue::Time)
            },
            Self::Binary | Self::Text => None,
        };
        typed.unwrap_or(CellValue::Text(text))
    }
}

/// One value of an `INSERT` tuple, as the dump writes it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum SqlValue {
    Null,
    /// A quoted string, unescaped.
    Text(Vec<u8>),
    /// A `_binary '…'` string or a `0x…` hex literal.
    Binary(Vec<u8>),
    /// An unquoted literal such as a number.
    Bare(String),
}

/// One table's declared columns, in order.
#[derive(Debug, Default, Clone)]
struct TableSchema(Vec<(String, ColumnType)>);

impl TableSchema {
    fn names(&self) -> Vec<String> {
        self.0.iter().map(|(n, _)| n.clone()).collect()
    }

    fn type_of(&self, column: &str) -> Option<ColumnType> {
        self.0
            .iter()
            .find(|(n, _)| n == column)
            .map(|(_, t)| t.clone())
    }
}

/// The head of an `INSERT` statement, up to and including `VALUES`.
#[derive(Debug, PartialEq, Eq)]
struct InsertHead {
    table:   String,
    columns: Option<Vec<String>>,
}

impl InsertHead {
    /// `INSERT [IGNORE] INTO `t` [(`a`, `b`)] VALUES` or `REPLACE INTO …`.
    fn parse(head: &[u8]) -> anyhow::Result<Self> {
        let text = String::from_utf8_lossy(head);
        let rest = ["INSERT INTO ", "INSERT IGNORE INTO ", "REPLACE INTO "]
            .iter()
            .find_map(|p| text.strip_prefix(p))
            .ok_or_else(|| anyhow::anyhow!("unsupported statement: {text}"))?;
        let (table, rest) = backticked(rest.trim_start())
            .ok_or_else(|| anyhow::anyhow!("no table name in: {text}"))?;
        let rest = rest.trim_start();
        let columns = match rest.strip_prefix('(') {
            Some(mut list) => {
                let mut names = Vec::new();
                loop {
                    let (name, after) = backticked(list.trim_start())
                        .ok_or_else(|| {
                            anyhow::anyhow!("bad column list in: {text}")
                        })?;
                    names.push(name);
                    let after = after.trim_start();
                    if let Some(after) = after.strip_prefix(',') {
                        list = after;
                    } else if after.starts_with(')') {
                        break;
                    } else {
                        anyhow::bail!("bad column list in: {text}");
                    }
                }
                Some(names)
            },
            None => None,
        };
        Ok(Self { table, columns })
    }
}

/// A backtick-quoted identifier at the start of `s`, unquoted, and what
/// follows it. A bare identifier is accepted too.
fn backticked(s: &str) -> Option<(String, &str)> {
    let Some(quoted) = s.strip_prefix('`') else {
        let end = s
            .find(|c: char| c.is_whitespace() || matches!(c, ',' | '(' | ')'))
            .unwrap_or(s.len());
        return (end > 0).then(|| (s[..end].to_owned(), &s[end..]));
    };
    let mut name = String::new();
    let mut chars = quoted.char_indices();
    while let Some((i, c)) = chars.next() {
        if c == '`' {
            if quoted[i + 1..].starts_with('`') {
                name.push('`');
                chars.next();
            } else {
                return Some((name, &quoted[i + 1..]));
            }
        } else {
            name.push(c);
        }
    }
    None
}

/// `CREATE TABLE [IF NOT EXISTS] `t` (`: the unquoted table name.
fn create_table(line: &str) -> Option<String> {
    let rest = line.strip_prefix("CREATE TABLE ")?;
    let rest = rest.strip_prefix("IF NOT EXISTS ").unwrap_or(rest);
    let (name, rest) = backticked(rest)?;
    (rest.trim() == "(").then_some(name)
}

/// One `  `name` type [NOT NULL | DEFAULT … ],` line: the unquoted name and
/// the declared type. Keys and constraints are not columns.
fn column_definition(line: &str) -> Option<(String, String)> {
    let line = line.trim().trim_end_matches(',');
    if !line.starts_with('`') {
        return None;
    }
    let (name, rest) = backticked(line)?;
    let rest = rest.trim_start();
    const ATTRIBUTES: [&str; 20] = [
        "NOT NULL",
        "NULL",
        "DEFAULT ",
        "AUTO_INCREMENT",
        "COMMENT ",
        "COLLATE ",
        "CHARACTER SET ",
        "GENERATED ",
        "AS ",
        "ON UPDATE ",
        "PRIMARY KEY",
        "UNIQUE",
        "CHECK ",
        "REFERENCES ",
        "INVISIBLE",
        "VISIBLE",
        "VIRTUAL",
        "STORED",
        "SRID ",
        "/*",
    ];
    let mut depth = 0u32;
    let mut quoted = false;
    let mut end = rest.len();
    let bytes = rest.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\'' if quoted && bytes.get(i + 1) == Some(&b'\'') => i += 1,
            b'\\' if quoted => i += 1,
            b'\'' => quoted = !quoted,
            b'(' if !quoted => depth += 1,
            b')' if !quoted => depth = depth.saturating_sub(1),
            b' ' if !quoted &&
                depth == 0 &&
                ATTRIBUTES.iter().any(|a| rest[i + 1..].starts_with(a)) =>
            {
                end = i;
                break;
            },
            _ => {},
        }
        i += 1;
    }
    let declared = rest[..end].trim();
    (!declared.is_empty()).then(|| (name, declared.to_owned()))
}

/// What the scanner found at the start of a statement or line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Head {
    /// A whole line, without its newline.
    Line,
    /// An `INSERT` statement's head; its tuples follow.
    Insert,
    Eof,
}

/// Reads a dump byte by byte: lines, and `INSERT` tuples as they stream.
struct Scanner<R> {
    input: BufReader<R>,
}

impl<R: AsyncRead + Unpin> Scanner<R> {
    fn new(input: R) -> Self {
        Self { input: BufReader::with_capacity(1 << 20, input) }
    }

    async fn peek(&mut self) -> std::io::Result<Option<u8>> {
        Ok(self.input.fill_buf().await?.first().copied())
    }

    async fn next(&mut self) -> std::io::Result<Option<u8>> {
        let b = self.peek().await?;
        if b.is_some() {
            self.input.consume(1);
        }
        Ok(b)
    }

    async fn expect_byte(&mut self, what: &str) -> anyhow::Result<u8> {
        self.next()
            .await?
            .ok_or_else(|| anyhow::anyhow!("dump ends inside {what}"))
    }

    /// Read into `buf` up to the end of the line, or up to the `VALUES` of
    /// an `INSERT` statement, whose tuples are then read with [`Self::tuple`].
    async fn head(&mut self, buf: &mut Vec<u8>) -> std::io::Result<Head> {
        buf.clear();
        let mut ticked = false;
        while let Some(b) = self.next().await? {
            if b == b'\n' {
                if buf.last() == Some(&b'\r') {
                    buf.pop();
                }
                return Ok(Head::Line);
            }
            buf.push(b);
            if b == b'`' {
                ticked = !ticked;
            }
            if !ticked &&
                buf.ends_with(b" VALUES") &&
                (buf.starts_with(b"INSERT ") || buf.starts_with(b"REPLACE ")) &&
                self.peek()
                    .await?
                    .is_some_and(|n| n.is_ascii_whitespace() || n == b'(')
            {
                return Ok(Head::Insert);
            }
        }
        Ok(if buf.is_empty() {
            Head::Eof
        } else {
            Head::Line
        })
    }

    async fn skip_whitespace(&mut self) -> std::io::Result<()> {
        while self.peek().await?.is_some_and(|b| b.is_ascii_whitespace()) {
            self.input.consume(1);
        }
        Ok(())
    }

    /// The next tuple of the current `INSERT`, or `None` after its `;`.
    async fn tuple(
        &mut self,
        first: bool,
    ) -> anyhow::Result<Option<Vec<SqlValue>>> {
        self.skip_whitespace().await?;
        if !first {
            match self.expect_byte("an INSERT statement").await? {
                b',' => self.skip_whitespace().await?,
                b';' => return Ok(None),
                other => {
                    anyhow::bail!(
                        "expected ',' or ';' between tuples, found {:?}",
                        char::from(other)
                    )
                },
            }
        }
        let open = self.expect_byte("an INSERT statement").await?;
        anyhow::ensure!(
            open == b'(',
            "expected '(' to start a tuple, found {:?}",
            char::from(open)
        );
        let mut values = Vec::new();
        loop {
            self.skip_whitespace().await?;
            values.push(self.value().await?);
            self.skip_whitespace().await?;
            match self.expect_byte("a tuple").await? {
                b',' => {},
                b')' => return Ok(Some(values)),
                other => {
                    anyhow::bail!(
                        "expected ',' or ')' after a value, found {:?}",
                        char::from(other)
                    )
                },
            }
        }
    }

    async fn value(&mut self) -> anyhow::Result<SqlValue> {
        match self.peek().await? {
            Some(b'\'') => Ok(SqlValue::Text(self.string().await?)),
            Some(b'_') => {
                let mut introducer = Vec::new();
                while let Some(b) = self.peek().await? &&
                    (b.is_ascii_alphanumeric() || b == b'_')
                {
                    introducer.push(b);
                    self.input.consume(1);
                }
                self.skip_whitespace().await?;
                let bytes = self.string().await?;
                Ok(if introducer == b"_binary" {
                    SqlValue::Binary(bytes)
                } else {
                    SqlValue::Text(bytes)
                })
            },
            _ => {
                let mut token = Vec::new();
                while let Some(b) = self.peek().await? &&
                    !matches!(b, b',' | b')') &&
                    !b.is_ascii_whitespace()
                {
                    token.push(b);
                    self.input.consume(1);
                }
                let token = String::from_utf8_lossy(&token).into_owned();
                anyhow::ensure!(!token.is_empty(), "empty value in a tuple");
                if token.eq_ignore_ascii_case("NULL") {
                    return Ok(SqlValue::Null);
                }
                if let Some(hex) = token
                    .strip_prefix("0x")
                    .or_else(|| token.strip_prefix("0X"))
                {
                    return hex::decode(hex).map(SqlValue::Binary).map_err(
                        |e| anyhow::anyhow!("bad hex literal {token}: {e}"),
                    );
                }
                Ok(SqlValue::Bare(token))
            },
        }
    }

    /// A single-quoted string with MySQL's backslash escapes and `''`.
    async fn string(&mut self) -> anyhow::Result<Vec<u8>> {
        let open = self.expect_byte("a string").await?;
        anyhow::ensure!(open == b'\'', "expected a quoted string");
        let mut out = Vec::new();
        loop {
            match self.expect_byte("a string").await? {
                b'\'' => {
                    if self.peek().await? == Some(b'\'') {
                        self.input.consume(1);
                        out.push(b'\'');
                    } else {
                        return Ok(out);
                    }
                },
                b'\\' => {
                    let escaped = self.expect_byte("a string").await?;
                    match escaped {
                        b'0' => out.push(0),
                        b'b' => out.push(0x08),
                        b'n' => out.push(b'\n'),
                        b'r' => out.push(b'\r'),
                        b't' => out.push(b'\t'),
                        b'Z' => out.push(0x1a),
                        // `\%` and `\_` keep their backslash.
                        b'%' | b'_' => out.extend([b'\\', escaped]),
                        other => out.push(other),
                    }
                },
                b => out.push(b),
            }
        }
    }
}

/// What a dump has declared so far.
#[derive(Debug, Default)]
struct Dump {
    tables:   HashMap<String, TableSchema>,
    creating: Option<(String, TableSchema)>,
    /// Whether `TIMESTAMP` values are UTC.
    utc:      bool,
    signed:   bool,
    lines:    usize,
    /// Tables already captured as a view.
    done:     HashSet<String>,
    views:    u32,
}

impl Dump {
    fn not_a_dump() -> anyhow::Error {
        anyhow::anyhow!(
            "not a MySQL or MariaDB dump (no '-- MySQL dump' or '-- MariaDB \
             dump' header)"
        )
    }

    /// Take note of one line outside `INSERT` data.
    fn line(&mut self, line: &[u8]) -> anyhow::Result<()> {
        let text = String::from_utf8_lossy(line);
        if !self.signed {
            self.lines += 1;
            self.signed = is_signature(&text);
            if !self.signed && self.lines >= SIGNATURE_LINES {
                return Err(Self::not_a_dump());
            }
            return Ok(());
        }
        if let Some((_, schema)) = &mut self.creating {
            if text.starts_with(')') {
                let (name, schema) = self.creating.take().expect("creating");
                self.tables.insert(name, schema);
            } else if let Some((column, declared)) = column_definition(&text) {
                schema.0.push((column, ColumnType {
                    kind: MyKind::of(&declared),
                    declared,
                }));
            }
        } else if let Some(name) = create_table(&text) {
            self.creating = Some((name, TableSchema::default()));
        } else if text.contains(UTC) {
            self.utc = true;
        }
        Ok(())
    }

    /// Capture one table's contiguous `INSERT` statements, starting with the
    /// one whose head is in `buf`, as a view. Returns the head after them.
    async fn view<R: AsyncRead + Unpin>(
        &mut self,
        scanner: &mut Scanner<R>,
        emitter: &mut SourceEmitter,
        buf: &mut Vec<u8>,
    ) -> anyhow::Result<Head> {
        anyhow::ensure!(self.signed, Self::not_a_dump());
        let mut insert = InsertHead::parse(buf)?;
        let table = insert.table.clone();
        anyhow::ensure!(
            self.done.insert(table.clone()),
            "the INSERT statements for {table} are not contiguous"
        );
        let schema = self.tables.get(&table).cloned().unwrap_or_default();
        let columns = match &insert.columns {
            Some(c) => c.clone(),
            None => schema.names(),
        };
        anyhow::ensure!(
            !columns.is_empty(),
            "INSERT INTO {table} has no column list and no CREATE TABLE"
        );
        let types: Vec<_> = columns.iter().map(|c| schema.type_of(c)).collect();
        self.views += 1;
        let mut view = emitter.view(ViewNumber(self.views), Some(&table))?;
        let next = {
            let mut builder = TableBuilder::new(&mut view, Header::FirstRow);
            for (c, name) in columns.iter().enumerate() {
                builder.cell(
                    0,
                    u32::try_from(c)?,
                    CellValue::Text(name.clone()),
                )?;
            }
            let mut row = 1u64;
            let next = loop {
                if let Some(list) = &insert.columns {
                    anyhow::ensure!(
                        *list == columns,
                        "INSERT statements for {table} list different columns"
                    );
                }
                let mut first = true;
                while let Some(tuple) = scanner.tuple(first).await? {
                    first = false;
                    anyhow::ensure!(
                        tuple.len() == columns.len(),
                        "{table} row {row}: {} values for {} columns",
                        tuple.len(),
                        columns.len()
                    );
                    for (c, value) in tuple.into_iter().enumerate() {
                        let cell = match types.get(c).and_then(Option::as_ref) {
                            Some(t) => t.kind.cell(value, self.utc),
                            None => MyKind::Text.cell(value, self.utc),
                        };
                        builder.cell(row, u32::try_from(c)?, cell)?;
                    }
                    row += 1;
                    builder.view().out().flush_if_full().await?;
                }
                let next = loop {
                    match scanner.head(buf).await? {
                        Head::Line => self.line(buf)?,
                        other => break other,
                    }
                };
                match next {
                    Head::Insert => {
                        let following = InsertHead::parse(buf)?;
                        if following.table != table {
                            break Head::Insert;
                        }
                        insert = following;
                    },
                    other => break other,
                }
            };
            builder.finish()?;
            next
        };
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
        Ok(next)
    }
}

pub async fn read(
    input: impl AsyncRead + Unpin + Send,
    mut emitter: SourceEmitter,
) -> anyhow::Result<SourceEmitter> {
    let mut scanner = Scanner::new(input);
    let mut dump = Dump::default();
    let mut buf = Vec::new();
    let mut head = scanner.head(&mut buf).await?;
    loop {
        head = match head {
            Head::Eof => break,
            Head::Line => {
                dump.line(&buf)?;
                scanner.head(&mut buf).await?
            },
            Head::Insert => {
                dump.view(&mut scanner, &mut emitter, &mut buf).await?
            },
        };
    }
    anyhow::ensure!(dump.signed, Dump::not_a_dump());
    emitter.out().flush().await?;
    Ok(emitter)
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn tuples(sql: &str) -> (InsertHead, Vec<Vec<SqlValue>>) {
        let mut scanner = Scanner::new(sql.as_bytes());
        let mut buf = Vec::new();
        assert_eq!(
            scanner.head(&mut buf).await.unwrap(),
            Head::Insert
        );
        let head = InsertHead::parse(&buf).unwrap();
        let mut rows = Vec::new();
        while let Some(t) = scanner.tuple(rows.is_empty()).await.unwrap() {
            rows.push(t);
        }
        (head, rows)
    }

    #[tokio::test]
    async fn extended_inserts_and_escapes_parse() {
        let (head, rows) = tuples(
            "INSERT INTO `t` VALUES (1,'O\\'Br''ien \\\\ \
             \\n\\0\\Z\\%',NULL),(-2.5e3,_binary 'a\\0',0x0AFF);\n",
        )
        .await;
        assert_eq!(head, InsertHead {
            table:   "t".into(),
            columns: None,
        });
        assert_eq!(rows, vec![
            vec![
                SqlValue::Bare("1".into()),
                SqlValue::Text(b"O'Br'ien \\ \n\0\x1a\\%".to_vec()),
                SqlValue::Null,
            ],
            vec![
                SqlValue::Bare("-2.5e3".into()),
                SqlValue::Binary(b"a\0".to_vec()),
                SqlValue::Binary(vec![0x0a, 0xff]),
            ],
        ]);
    }

    #[tokio::test]
    async fn column_lists_and_multiline_tuples_parse() {
        let (head, rows) = tuples(
            "INSERT INTO `a``b` (`x`, `VALUES`) VALUES\n('),(',1),\n(';',2);\n",
        )
        .await;
        assert_eq!(head, InsertHead {
            table:   "a`b".into(),
            columns: Some(vec!["x".into(), "VALUES".into()]),
        });
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0][0], SqlValue::Text(b"),(".to_vec()));
    }

    #[test]
    fn column_definitions_parse() {
        assert_eq!(
            column_definition("  `id` int unsigned NOT NULL AUTO_INCREMENT,"),
            Some(("id".into(), "int unsigned".into()))
        );
        assert_eq!(
            column_definition("  `m` enum('a NULL','b') DEFAULT NULL,"),
            Some(("m".into(), "enum('a NULL','b')".into()))
        );
        assert_eq!(
            column_definition(
                "  `n` varchar(10) CHARACTER SET latin1 DEFAULT NULL"
            ),
            Some(("n".into(), "varchar(10)".into()))
        );
        assert_eq!(
            column_definition("  `b` blob,"),
            Some(("b".into(), "blob".into()))
        );
        assert_eq!(column_definition("  PRIMARY KEY (`id`),"), None);
        assert_eq!(
            create_table("CREATE TABLE `Odd Name` ("),
            Some("Odd Name".into())
        );
    }

    #[test]
    fn declared_types_type_values_and_keep_unrepresentable_text() {
        let cell = |t: &str, v: &str| {
            MyKind::of(t).cell(SqlValue::Bare(v.into()), true)
        };
        assert_eq!(cell("tinyint(1)", "1"), CellValue::Integer(1));
        assert_eq!(
            cell("decimal(10,2)", "-0.01"),
            CellValue::Decimal("-0.01".into())
        );
        assert_eq!(
            cell("date", "0000-00-00"),
            CellValue::Text("0000-00-00".into())
        );
        assert_eq!(
            cell("time", "-838:59:59"),
            CellValue::Text("-838:59:59".into())
        );
        assert!(matches!(
            cell("timestamp", "2026-12-07 08:30:00"),
            CellValue::DateTimeUtc(_)
        ));
        assert!(matches!(
            MyKind::of("timestamp").cell(
                SqlValue::Bare("2026-12-07 08:30:00".into()),
                false
            ),
            CellValue::DateTime(_)
        ));
        assert_eq!(
            MyKind::of("blob").cell(SqlValue::Text(vec![0, 0xff]), true),
            CellValue::Binary(vec![0, 0xff])
        );
        assert_eq!(cell("json", "[1]"), CellValue::Text("[1]".into()));
        assert!(has_signature(b"/*M!999999\\- enable the sandbox mode */ \n-- MariaDB dump 10.20\n"));
        assert!(has_signature(
            b"-- MySQL dump 10.13  Distrib 8.4.13\n"
        ));
        assert!(!has_signature(b"-- PostgreSQL database dump\n"));
    }

    /// The literal lexical form of a typed value; `None` when it stays text.
    fn lexical(declared: &str, text: &str, utc: bool) -> Option<String> {
        match MyKind::of(declared).cell(SqlValue::Bare(text.into()), utc) {
            CellValue::Text(_) => None,
            c => Some(c.literal().unwrap().value().to_owned()),
        }
    }

    #[test]
    fn date_and_time_lexical_forms_and_leniency_are_pinned() {
        let cases: &[(&str, bool, &str, Option<&str>)] = &[
            (
                "datetime",
                true,
                "2026-12-07 09:30:00",
                Some("2026-12-07T09:30:00"),
            ),
            (
                "datetime(3)",
                true,
                "2026-12-07 09:30:00.123",
                Some("2026-12-07T09:30:00.123"),
            ),
            (
                "datetime(6)",
                true,
                "2026-12-07 09:30:00.100000",
                Some("2026-12-07T09:30:00.100"),
            ),
            (
                "datetime(6)",
                true,
                "2026-12-07 09:30:00.000100",
                Some("2026-12-07T09:30:00.000100"),
            ),
            (
                "datetime",
                true,
                "2026-1-2 3:4:5",
                Some("2026-01-02T03:04:05"),
            ),
            (
                "datetime",
                true,
                "1000-01-01 00:00:00",
                Some("1000-01-01T00:00:00"),
            ),
            (
                "datetime",
                true,
                "9999-12-31 23:59:59",
                Some("9999-12-31T23:59:59"),
            ),
            ("datetime", true, "0000-00-00 00:00:00", None),
            ("datetime", true, "2026-12-07T09:30:00", None),
            ("datetime", true, "2026-12-07", None),
            (
                "timestamp",
                true,
                "2026-12-07 08:30:00",
                Some("2026-12-07T08:30:00Z"),
            ),
            (
                "timestamp(6)",
                true,
                "2026-12-07 08:30:00.5",
                Some("2026-12-07T08:30:00.500Z"),
            ),
            (
                "timestamp",
                false,
                "2026-12-07 08:30:00",
                Some("2026-12-07T08:30:00"),
            ),
            ("timestamp", true, "0000-00-00 00:00:00", None),
            ("date", true, "2026-12-07", Some("2026-12-07")),
            ("date", true, "2026-1-2", Some("2026-01-02")),
            ("date", true, "0000-00-00", None),
            ("date", true, "2026-12-07 00:00:00", None),
            ("time", true, "09:30:00", Some("09:30:00")),
            (
                "time(3)",
                true,
                "09:30:00.250",
                Some("09:30:00.250"),
            ),
            ("time", true, "838:59:59", None),
            ("time", true, "-01:00:00", None),
            ("time", true, "24:00:00", None),
        ];
        for (declared, utc, text, expected) in cases {
            assert_eq!(
                lexical(declared, text, *utc).as_deref(),
                *expected,
                "{declared}: {text:?}"
            );
        }
    }

    /// Chrono carried leap seconds through to the literal.
    #[test]
    fn leap_seconds() {
        assert_eq!(
            lexical("datetime", "2016-12-31 23:59:60", true).as_deref(),
            Some("2016-12-31T23:59:60")
        );
        assert_eq!(
            lexical("timestamp", "2016-12-31 23:59:60", true).as_deref(),
            Some("2016-12-31T23:59:60Z")
        );
        assert_eq!(
            lexical("time", "23:59:60", true).as_deref(),
            Some("23:59:60")
        );
    }
}
