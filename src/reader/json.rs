//! JSON (RFC 8259) and JSON Lines: one view per file.
//!
//! JSON Lines: each non-blank line is one JSON object and one row. JSON: a
//! top-level array of objects is one row per element, read as a stream; a
//! top-level object is one row; any other top-level value (a scalar, or an
//! array whose first element is not an object) is one row of one column,
//! `value`.
//!
//! Columns are the objects' top-level keys in order of first appearance,
//! labelled with the key. A key a row does not have is no value. Values keep
//! JSON's own types: strings are text, integers `xsd:integer` (beyond 64
//! bits `xsd:decimal`), other numbers keep their lexical form as
//! `xsd:decimal`, or `xsd:double` with an exponent; `null` is a
//! `raw:NullValue`; arrays and objects are `raw:ListValue` and
//! `raw:StructValue` composites. JSON must be UTF-8: anything else, a
//! duplicate key or trailing content fails the source, naming the byte
//! offset (and line, for JSON Lines).

use {
    super::TableBuilder,
    crate::{
        emit::{CellValue, Header, SourceEmitter},
        iri::ViewNumber,
    },
    anyhow::Context as _,
    std::{
        collections::{HashMap, HashSet},
        io::BufRead,
    },
};

/// How deeply arrays and objects may nest before the source fails; the
/// parser recurses once per level.
const MAX_DEPTH: usize = 256;

/// The column of a top-level value that is not an object.
const VALUE_COLUMN: &str = "value";

/// Which of the two layouts a file is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    /// One JSON text (`.json`).
    Document,
    /// One object per line (`.jsonl`, `.ndjson`).
    Lines,
}

impl Layout {
    /// Read `input` as this layout, on a blocking thread.
    pub async fn read<R: BufRead + Send + 'static>(
        self,
        input: R,
        emitter: SourceEmitter,
    ) -> anyhow::Result<SourceEmitter> {
        tokio::task::spawn_blocking(move || self.emit(input, emitter)).await?
    }

    fn emit<R: BufRead>(
        self,
        input: R,
        mut emitter: SourceEmitter,
    ) -> anyhow::Result<SourceEmitter> {
        {
            let mut view = emitter.view(ViewNumber(1), None)?;
            let mut rows =
                Rows::new(TableBuilder::new(&mut view, Header::Absent));
            match self {
                Self::Lines => rows.lines(input)?,
                Self::Document => rows.document(input)?,
            }
            rows.table.finish()?;
            let mut pending = view.take_suggestions();
            while view.emit_suggestions(&mut pending)? {
                view.out().flush_if_full_blocking()?;
            }
        }
        emitter.out().flush_blocking()?;
        Ok(emitter)
    }
}

/// A parsed JSON value. Numbers keep their lexical form and objects their
/// keys in source order.
#[derive(Debug, Clone, PartialEq)]
enum JsonValue {
    Null,
    Boolean(bool),
    Number(JsonNumber),
    String(String),
    Array(Vec<JsonValue>),
    Object(JsonObject),
}

impl JsonValue {
    fn into_cell(self) -> anyhow::Result<CellValue> {
        Ok(match self {
            Self::Null => CellValue::Null { source_text: None },
            Self::Boolean(b) => CellValue::Boolean(b),
            Self::Number(n) => n.into_cell()?,
            Self::String(s) => CellValue::Text(s),
            Self::Array(items) => {
                CellValue::List(
                    items
                        .into_iter()
                        .map(Self::into_cell)
                        .collect::<anyhow::Result<_>>()?,
                )
            },
            Self::Object(object) => {
                CellValue::Struct(
                    object
                        .0
                        .into_iter()
                        .map(|(k, v)| Ok((k, v.into_cell()?)))
                        .collect::<anyhow::Result<_>>()?,
                )
            },
        })
    }
}

/// An object's members in source order; keys are unique.
#[derive(Debug, Clone, PartialEq, Default)]
struct JsonObject(Vec<(String, JsonValue)>);

/// A number exactly as written, valid per RFC 8259's grammar.
#[derive(Debug, Clone, PartialEq, Eq)]
struct JsonNumber(String);

impl JsonNumber {
    fn has_exponent(&self) -> bool { self.0.contains(['e', 'E']) }

    fn is_integer(&self) -> bool { !self.0.contains(['.', 'e', 'E']) }

    /// An integer is `xsd:integer` (as `xsd:decimal` beyond 64 bits); a
    /// fraction keeps its lexical form as `xsd:decimal`; an exponent, which
    /// `xsd:decimal` cannot write, makes it an `xsd:double`.
    fn into_cell(self) -> anyhow::Result<CellValue> {
        if self.is_integer() {
            return Ok(match self.0.parse::<i64>() {
                Ok(i) => CellValue::Integer(i),
                Err(_) => CellValue::Decimal(self.0),
            });
        }
        if self.has_exponent() {
            let d: f64 = self.0.parse()?;
            anyhow::ensure!(
                d.is_finite(),
                "number {} is beyond the range of xsd:double",
                self.0
            );
            return Ok(CellValue::Double(d));
        }
        Ok(CellValue::Decimal(self.0))
    }
}

/// A pull parser over a byte stream that tracks its byte offset.
struct Parser<R> {
    input:  R,
    /// Bytes consumed before the parser started (a line's offset).
    offset: u64,
}

impl<R: BufRead> Parser<R> {
    fn new(input: R, offset: u64) -> Self { Self { input, offset } }

    fn peek(&mut self) -> anyhow::Result<Option<u8>> {
        Ok(self.input.fill_buf()?.first().copied())
    }

    fn bump(&mut self) {
        self.input.consume(1);
        self.offset += 1;
    }

    fn next(&mut self) -> anyhow::Result<Option<u8>> {
        let b = self.peek()?;
        if b.is_some() {
            self.bump();
        }
        Ok(b)
    }

    fn skip_whitespace(&mut self) -> anyhow::Result<()> {
        while let Some(b' ' | b'\t' | b'\n' | b'\r') = self.peek()? {
            self.bump();
        }
        Ok(())
    }

    /// Skip a UTF-8 byte order mark, which RFC 8259 lets parsers ignore.
    fn skip_bom(&mut self) -> anyhow::Result<()> {
        if self.input.fill_buf()?.starts_with(b"\xEF\xBB\xBF") {
            self.input.consume(3);
            self.offset += 3;
        }
        Ok(())
    }

    fn error(&self, what: impl std::fmt::Display) -> anyhow::Error {
        anyhow::anyhow!("byte {}: {what}", self.offset)
    }

    fn expect(&mut self, want: u8) -> anyhow::Result<()> {
        match self.next()? {
            Some(b) if b == want => Ok(()),
            Some(b) => {
                Err(self.error(format!(
                    "expected '{}', found {}",
                    want as char,
                    Found(b)
                )))
            },
            None => {
                Err(self.error(format!(
                    "expected '{}', found the end",
                    want as char
                )))
            },
        }
    }

    /// Fail unless only whitespace is left.
    fn expect_end(&mut self) -> anyhow::Result<()> {
        self.skip_whitespace()?;
        match self.peek()? {
            None => Ok(()),
            Some(b) => {
                Err(self.error(format!(
                    "unexpected {} after the JSON value",
                    Found(b)
                )))
            },
        }
    }

    fn value(&mut self, depth: usize) -> anyhow::Result<JsonValue> {
        self.skip_whitespace()?;
        match self.peek()? {
            None => Err(self.error("expected a JSON value, found the end")),
            Some(b'{') => Ok(JsonValue::Object(self.object(depth + 1)?)),
            Some(b'[') => self.array(depth + 1),
            Some(b'"') => Ok(JsonValue::String(self.string()?)),
            Some(b'-' | b'0'..=b'9') => Ok(JsonValue::Number(self.number()?)),
            Some(b't') => self.literal(b"true", JsonValue::Boolean(true)),
            Some(b'f') => self.literal(b"false", JsonValue::Boolean(false)),
            Some(b'n') => self.literal(b"null", JsonValue::Null),
            Some(b) => {
                Err(self.error(format!(
                    "expected a JSON value, found {}",
                    Found(b)
                )))
            },
        }
    }

    fn literal(
        &mut self,
        word: &[u8],
        value: JsonValue,
    ) -> anyhow::Result<JsonValue> {
        for &b in word {
            self.expect(b)?;
        }
        Ok(value)
    }

    fn nest(&self, depth: usize) -> anyhow::Result<()> {
        if depth > MAX_DEPTH {
            return Err(self.error(format!(
                "arrays and objects nest deeper than {MAX_DEPTH} levels"
            )));
        }
        Ok(())
    }

    fn array(&mut self, depth: usize) -> anyhow::Result<JsonValue> {
        self.nest(depth)?;
        self.expect(b'[')?;
        let mut items = Vec::new();
        self.skip_whitespace()?;
        if self.peek()? == Some(b']') {
            self.bump();
            return Ok(JsonValue::Array(items));
        }
        loop {
            items.push(self.value(depth)?);
            if !self.more(b']')? {
                return Ok(JsonValue::Array(items));
            }
        }
    }

    /// After an element: `true` at a `,`, `false` at `close`.
    fn more(&mut self, close: u8) -> anyhow::Result<bool> {
        self.skip_whitespace()?;
        match self.next()? {
            Some(b',') => Ok(true),
            Some(b) if b == close => Ok(false),
            Some(b) => {
                Err(self.error(format!(
                    "expected ',' or '{}', found {}",
                    close as char,
                    Found(b)
                )))
            },
            None => {
                Err(self.error(format!(
                    "expected ',' or '{}', found the end",
                    close as char
                )))
            },
        }
    }

    fn object(&mut self, depth: usize) -> anyhow::Result<JsonObject> {
        self.nest(depth)?;
        self.expect(b'{')?;
        let mut object = JsonObject::default();
        let mut keys = HashSet::new();
        self.skip_whitespace()?;
        if self.peek()? == Some(b'}') {
            self.bump();
            return Ok(object);
        }
        loop {
            self.skip_whitespace()?;
            let at = self.offset;
            let key = self.string()?;
            if !keys.insert(key.clone()) {
                anyhow::bail!("byte {at}: duplicate key {key:?} in an object");
            }
            self.skip_whitespace()?;
            self.expect(b':')?;
            let value = self.value(depth)?;
            object.0.push((key, value));
            if !self.more(b'}')? {
                return Ok(object);
            }
        }
    }

    fn string(&mut self) -> anyhow::Result<String> {
        self.expect(b'"')?;
        let mut out = String::new();
        loop {
            let at = self.offset;
            match self.next()? {
                None => return Err(self.error("unterminated string")),
                Some(b'"') => return Ok(out),
                Some(b'\\') => self.escape(&mut out)?,
                Some(b) if b < 0x20 => {
                    anyhow::bail!(
                        "byte {at}: control character {} in a string",
                        Found(b)
                    )
                },
                Some(b) if b < 0x80 => out.push(b as char),
                Some(lead) => self.utf8(lead, at, &mut out)?,
            }
        }
    }

    /// One multi-byte UTF-8 sequence starting with `lead` at offset `at`.
    fn utf8(
        &mut self,
        lead: u8,
        at: u64,
        out: &mut String,
    ) -> anyhow::Result<()> {
        let len = match lead {
            0xC2..=0xDF => 2,
            0xE0..=0xEF => 3,
            0xF0..=0xF4 => 4,
            _ => anyhow::bail!("byte {at}: invalid UTF-8 (JSON must be UTF-8)"),
        };
        let mut seq = [lead, 0, 0, 0];
        for slot in seq.iter_mut().take(len).skip(1) {
            match self.peek()? {
                Some(b) if b & 0xC0 == 0x80 => {
                    *slot = b;
                    self.bump();
                },
                _ => {
                    anyhow::bail!(
                        "byte {at}: invalid UTF-8 (JSON must be UTF-8)"
                    )
                },
            }
        }
        let s = std::str::from_utf8(&seq[..len]).map_err(|_| {
            anyhow::anyhow!("byte {at}: invalid UTF-8 (JSON must be UTF-8)")
        })?;
        out.push_str(s);
        Ok(())
    }

    fn escape(&mut self, out: &mut String) -> anyhow::Result<()> {
        let at = self.offset - 1;
        let c = match self.next()? {
            Some(b'"') => '"',
            Some(b'\\') => '\\',
            Some(b'/') => '/',
            Some(b'b') => '\u{8}',
            Some(b'f') => '\u{c}',
            Some(b'n') => '\n',
            Some(b'r') => '\r',
            Some(b't') => '\t',
            Some(b'u') => {
                let high = self.hex4()?;
                let code = if (0xD800..0xDC00).contains(&high) {
                    self.expect(b'\\')?;
                    self.expect(b'u')?;
                    let low = self.hex4()?;
                    if !(0xDC00..0xE000).contains(&low) {
                        anyhow::bail!("byte {at}: unpaired surrogate escape");
                    }
                    0x10000 + ((high - 0xD800) << 10) + (low - 0xDC00)
                } else {
                    high
                };
                char::from_u32(code).ok_or_else(|| {
                    anyhow::anyhow!("byte {at}: unpaired surrogate escape")
                })?
            },
            _ => anyhow::bail!("byte {at}: invalid escape in a string"),
        };
        out.push(c);
        Ok(())
    }

    fn hex4(&mut self) -> anyhow::Result<u32> {
        let mut code = 0;
        for _ in 0..4 {
            let digit = self
                .next()?
                .and_then(|b| (b as char).to_digit(16))
                .ok_or_else(|| self.error("invalid \\u escape"))?;
            code = code * 16 + digit;
        }
        Ok(code)
    }

    /// `-? (0 | [1-9][0-9]*) (. [0-9]+)? ([eE] [+-]? [0-9]+)?`
    fn number(&mut self) -> anyhow::Result<JsonNumber> {
        let at = self.offset;
        let mut lexical = String::new();
        if self.peek()? == Some(b'-') {
            self.bump();
            lexical.push('-');
        }
        match self.peek()? {
            Some(b'0') => {
                self.bump();
                lexical.push('0');
            },
            Some(b'1'..=b'9') => {
                self.digits(&mut lexical)?;
            },
            _ => anyhow::bail!("byte {at}: invalid number"),
        }
        if self.peek()? == Some(b'.') {
            self.bump();
            lexical.push('.');
            if self.digits(&mut lexical)? == 0 {
                anyhow::bail!("byte {at}: invalid number");
            }
        }
        if let Some(e @ (b'e' | b'E')) = self.peek()? {
            self.bump();
            lexical.push(e as char);
            if let Some(sign @ (b'+' | b'-')) = self.peek()? {
                self.bump();
                lexical.push(sign as char);
            }
            if self.digits(&mut lexical)? == 0 {
                anyhow::bail!("byte {at}: invalid number");
            }
        }
        if let Some(b'0'..=b'9') = self.peek()? {
            anyhow::bail!("byte {at}: invalid number (leading zero)");
        }
        Ok(JsonNumber(lexical))
    }

    fn digits(&mut self, out: &mut String) -> anyhow::Result<usize> {
        let mut n = 0;
        while let Some(b @ b'0'..=b'9') = self.peek()? {
            self.bump();
            out.push(b as char);
            n += 1;
        }
        Ok(n)
    }
}

/// A byte as an error message shows it.
struct Found(u8);

impl std::fmt::Display for Found {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.0 {
            b @ 0x21..=0x7E => write!(f, "'{}'", b as char),
            b => write!(f, "byte 0x{b:02X}"),
        }
    }
}

/// The view's rows, with the columns declared so far by key.
struct Rows<'v, 'e> {
    table:   TableBuilder<'v, 'e>,
    columns: HashMap<String, u32>,
    row:     u64,
}

impl<'v, 'e> Rows<'v, 'e> {
    fn new(table: TableBuilder<'v, 'e>) -> Self {
        Self { table, columns: HashMap::new(), row: 0 }
    }

    /// The physical column of `key`, declared the first time it appears.
    fn column(&mut self, key: &str) -> anyhow::Result<u32> {
        if let Some(&c) = self.columns.get(key) {
            return Ok(c);
        }
        let c = self.table.declare_column(key)?;
        self.columns.insert(key.to_owned(), c);
        Ok(c)
    }

    /// One object as the next row.
    fn record(&mut self, object: JsonObject) -> anyhow::Result<()> {
        let row = self.row;
        for (key, value) in object.0 {
            let column = self.column(&key)?;
            self.table.cell(row, column, value.into_cell()?)?;
        }
        self.end_row()
    }

    /// A value that is not an object as the next row, in column `value`.
    fn single(&mut self, value: JsonValue) -> anyhow::Result<()> {
        let column = self.column(VALUE_COLUMN)?;
        self.table.cell(self.row, column, value.into_cell()?)?;
        self.end_row()
    }

    fn end_row(&mut self) -> anyhow::Result<()> {
        self.row += 1;
        self.table.view().out().flush_if_full_blocking()?;
        Ok(())
    }

    fn lines(&mut self, mut input: impl BufRead) -> anyhow::Result<()> {
        let mut line = Vec::new();
        let mut offset = 0u64;
        let mut number = 0u64;
        loop {
            line.clear();
            let n = input.read_until(b'\n', &mut line)?;
            if n == 0 {
                return Ok(());
            }
            number += 1;
            let start = offset;
            offset += n as u64;
            let mut parser = Parser::new(line.as_slice(), start);
            if number == 1 {
                parser.skip_bom()?;
            }
            parser.skip_whitespace()?;
            if parser.peek()?.is_none() {
                continue;
            }
            let object = match parser.peek()? {
                Some(b'{') => {
                    parser.object(1).and_then(|o| {
                        parser.expect_end()?;
                        Ok(o)
                    })
                },
                _ => {
                    Err(parser.error(
                        "not a JSON object (each JSON Lines line is one \
                         object)",
                    ))
                },
            }
            .with_context(|| format!("line {number}"))?;
            self.record(object)
                .with_context(|| format!("line {number}"))?;
        }
    }

    fn document(&mut self, input: impl BufRead) -> anyhow::Result<()> {
        let mut parser = Parser::new(input, 0);
        parser.skip_bom()?;
        parser.skip_whitespace()?;
        match parser.peek()? {
            Some(b'[') => self.array(&mut parser)?,
            Some(b'{') => {
                let object = parser.object(1)?;
                self.record(object)?;
            },
            _ => {
                let value = parser.value(0)?;
                self.single(value)?;
            },
        }
        parser.expect_end()
    }

    /// A top-level array: rows streamed from its objects, or, when its first
    /// element is not an object, one row holding the whole array.
    fn array<R: BufRead>(
        &mut self,
        parser: &mut Parser<R>,
    ) -> anyhow::Result<()> {
        parser.expect(b'[')?;
        parser.skip_whitespace()?;
        if parser.peek()? == Some(b']') {
            parser.bump();
            return Ok(());
        }
        let first = parser.value(1)?;
        let JsonValue::Object(object) = first else {
            let mut items = vec![first];
            while parser.more(b']')? {
                items.push(parser.value(1)?);
            }
            return self.single(JsonValue::Array(items));
        };
        self.record(object)?;
        let mut element = 1u64;
        while parser.more(b']')? {
            parser.skip_whitespace()?;
            if parser.peek()? != Some(b'{') {
                return Err(parser.error(format!(
                    "element {element} of the top-level array is not an \
                     object, but element 0 is (an array of objects is one row \
                     per element)"
                )));
            }
            let object = parser.object(2)?;
            self.record(object)?;
            element += 1;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(s: &[u8]) -> anyhow::Result<JsonValue> {
        let mut p = Parser::new(s, 0);
        let v = p.value(0)?;
        p.expect_end()?;
        Ok(v)
    }

    #[test]
    fn numbers_keep_their_lexical_form() {
        let cell = |s: &str| {
            match parse(s.as_bytes()).unwrap() {
                JsonValue::Number(n) => n.into_cell().unwrap(),
                other => panic!("{other:?}"),
            }
        };
        assert!(matches!(cell("42"), CellValue::Integer(42)));
        assert!(matches!(cell("-0"), CellValue::Integer(0)));
        assert!(
            matches!(cell("12345678901234567890"), CellValue::Decimal(s) if s == "12345678901234567890")
        );
        assert!(matches!(cell("1.50"), CellValue::Decimal(s) if s == "1.50"));
        assert!(matches!(cell("1.5e3"), CellValue::Double(d) if d == 1500.0));
        assert!(parse(b"1e999").is_ok_and(|v| {
            matches!(v, JsonValue::Number(ref n) if n.clone().into_cell().is_err())
        }));
        for bad in ["01", "1.", ".5", "-", "1e", "+1"] {
            assert!(parse(bad.as_bytes()).is_err(), "{bad}");
        }
    }

    #[test]
    fn strings_decode_escapes_and_reject_invalid_utf8() {
        assert_eq!(
            parse(br#""a\"\u00e9\ud83d\ude00\n""#).unwrap(),
            JsonValue::String("a\"\u{e9}\u{1F600}\n".to_owned())
        );
        assert_eq!(
            parse("\"caf\u{e9}\"".as_bytes()).unwrap(),
            JsonValue::String("caf\u{e9}".to_owned())
        );
        let err = parse(b"\"ab\xFFc\"").unwrap_err().to_string();
        assert!(
            err.contains("byte 3") && err.contains("UTF-8"),
            "{err}"
        );
        assert!(parse(br#""\ud83d""#).is_err());
        assert!(parse(b"\"a\nb\"").is_err());
    }

    #[test]
    fn objects_keep_key_order_and_reject_duplicates() {
        let JsonValue::Object(o) =
            parse(br#"{"b":1,"a":[true,null]}"#).unwrap()
        else {
            panic!()
        };
        let keys: Vec<_> = o.0.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, ["b", "a"]);
        let err = parse(br#"{"a":1,"a":2}"#).unwrap_err().to_string();
        assert!(err.contains("duplicate key \"a\""), "{err}");
        assert!(parse(b"{} x").is_err());
        assert!(parse(b"[1,]").is_err());
    }

    #[test]
    fn nesting_is_bounded() {
        let deep = "[".repeat(MAX_DEPTH + 1) + &"]".repeat(MAX_DEPTH + 1);
        assert!(parse(deep.as_bytes()).is_err());
        let ok = "[".repeat(MAX_DEPTH) + &"]".repeat(MAX_DEPTH);
        assert!(parse(ok.as_bytes()).is_ok());
    }
}
