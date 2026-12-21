//! `raw:rowDigest`: the SHA-256 of a row's captured content in a canonical
//! form, independent of the source's byte layout.
//!
//! Canonical form, version 1: the UTF-8 encoding of one line per value of
//! the row, in ascending column number,
//!
//! ```text
//! <column-number> TAB <literal-or-null> LF
//! ```
//!
//! where `<column-number>` is decimal without leading zeros and
//! `<literal-or-null>` is the value's `raw:literalValue` in canonical
//! N-Triples literal syntax (`"lexical"^^<datatype>` or `"lexical"@lang`,
//! `xsd:string` written explicitly; `\b \t \n \f \r \" \\` escaped as such,
//! other U+0000..U+001F and U+007F as `\uXXXX` with uppercase hex), or
//! `null` for a `raw:NullValue`. Cells that are absent (empty text, null
//! markers) contribute nothing; the header row is not data.

use {
    crate::{emit::CellValue, iri::ColumnNumber},
    oxrdf::LiteralRef,
    sha2::{Digest as _, Sha256},
    std::fmt,
};

/// The SHA-256 of one row's canonical form.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RowDigest([u8; 32]);

impl RowDigest {
    /// Lowercase hexadecimal, as `raw:rowDigest` states it.
    pub fn hex(&self) -> String { hex::encode(self.0) }

    /// The `raw:rowDigest` literal, its text in `hex`.
    pub fn literal<'a>(&self, hex: &'a mut [u8; 64]) -> LiteralRef<'a> {
        hex::encode_to_slice(self.0, hex).expect("two digits for each byte");
        let text = std::str::from_utf8(hex).expect("digits are ASCII");
        LiteralRef::new_simple_literal(text)
    }
}

impl fmt::Display for RowDigest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.hex())
    }
}

/// Computes [`RowDigest`]s, reusing its buffers from row to row.
#[derive(Debug, Default)]
pub struct RowDigester {
    line:  CanonicalLine,
    order: Vec<usize>,
}

impl RowDigester {
    /// The digest of a row whose values are `cells`, in any column order.
    pub fn digest(
        &mut self,
        cells: &[(ColumnNumber, &CellValue)],
    ) -> RowDigest {
        let mut sha = Sha256::new();
        if cells.is_sorted_by_key(|(c, _)| c.0) {
            for (column, cell) in cells {
                sha.update(self.line.of(*column, cell));
            }
        } else {
            self.order.clear();
            self.order.extend(0..cells.len());
            self.order.sort_by_key(|&i| cells[i].0.0);
            for &i in &self.order {
                let (column, cell) = cells[i];
                sha.update(self.line.of(column, cell));
            }
        }
        RowDigest(sha.finalize().into())
    }
}

/// A reusable buffer for the canonical line of one value.
#[derive(Debug, Default)]
struct CanonicalLine {
    line:    Vec<u8>,
    literal: String,
}

impl CanonicalLine {
    /// The canonical line of `cell` in `column`.
    fn of(&mut self, column: ColumnNumber, cell: &CellValue) -> &[u8] {
        let out = &mut self.line;
        out.clear();
        out.extend_from_slice(itoa::Buffer::new().format(column.0).as_bytes());
        out.push(b'\t');
        match cell {
            // Version 1 writes a composite as its class IRI; its members are
            // not part of the digest. It is never written as `null`, which
            // would make a list indistinguishable from a null.
            composite if composite.is_composite() => {
                out.push(b'<');
                out.extend_from_slice(composite.class().as_str().as_bytes());
                out.push(b'>');
            },
            other => {
                match other.literal_in(&mut self.literal) {
                    Some(literal) => write_literal(out, literal),
                    None => out.extend_from_slice(b"null"),
                }
            },
        }
        out.push(b'\n');
        out
    }
}

fn write_literal(out: &mut Vec<u8>, literal: LiteralRef<'_>) {
    write_quoted(out, literal.value());
    match literal.language() {
        Some(lang) => {
            out.push(b'@');
            out.extend_from_slice(lang.as_bytes());
        },
        None => write_datatype(out, literal.datatype().as_str()),
    }
}

fn write_datatype(out: &mut Vec<u8>, iri: &str) {
    out.extend_from_slice(b"^^<");
    out.extend_from_slice(iri.as_bytes());
    out.push(b'>');
}

/// The lexical form between quotes, escaped as canonical N-Triples does.
/// Every escaped character is ASCII, so copying runs of other bytes keeps
/// UTF-8 intact.
fn write_quoted(out: &mut Vec<u8>, text: &str) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    out.push(b'"');
    let bytes = text.as_bytes();
    let mut start = 0;
    for (i, &b) in bytes.iter().enumerate() {
        let escaped: &[u8] = match b {
            0x08 => b"\\b",
            b'\t' => b"\\t",
            b'\n' => b"\\n",
            0x0C => b"\\f",
            b'\r' => b"\\r",
            b'"' => b"\\\"",
            b'\\' => b"\\\\",
            0x00..=0x1F | 0x7F => {
                out.extend_from_slice(&bytes[start..i]);
                out.extend_from_slice(b"\\u00");
                out.push(HEX[usize::from(b >> 4)]);
                out.push(HEX[usize::from(b & 0xF)]);
                start = i + 1;
                continue;
            },
            _ => continue,
        };
        out.extend_from_slice(&bytes[start..i]);
        out.extend_from_slice(escaped);
        start = i + 1;
    }
    out.extend_from_slice(&bytes[start..]);
    out.push(b'"');
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(s: &str) -> CellValue { CellValue::Text(s.to_owned()) }

    #[test]
    fn a_composite_is_its_class_not_null() {
        let null = CellValue::Null { source_text: None };
        let list = CellValue::List(vec![text("a")]);
        let empty = CellValue::List(Vec::new());
        let strukt = CellValue::Struct(vec![("a".into(), text("a"))]);
        assert_ne!(digest(&[(1, &list)]), digest(&[(1, &null)]));
        assert_ne!(digest(&[(1, &list)]), digest(&[(1, &strukt)]));
        // Members are not part of version 1.
        assert_eq!(digest(&[(1, &list)]), digest(&[(1, &empty)]));
    }

    fn digest(cells: &[(u32, &CellValue)]) -> RowDigest {
        let cells: Vec<_> =
            cells.iter().map(|(c, v)| (ColumnNumber(*c), *v)).collect();
        RowDigester::default().digest(&cells)
    }

    fn sha(bytes: &str) -> String {
        hex::encode(Sha256::digest(bytes.as_bytes()))
    }

    #[test]
    fn documented_example() {
        // docs/raw-data.md in ekg-ontologies.
        let d = digest(&[
            (1, &text("Ada")),
            (3, &CellValue::Null {
                source_text: Some("#N/A".into()),
            }),
        ]);
        assert_eq!(
            d.hex(),
            "907bc0dfa2eca8072e675dadfb74f1bd208ae410d564dba2c5230678af793d77"
        );
    }

    #[test]
    fn canonical_form_of_typed_values() {
        let d = digest(&[
            (2, &CellValue::Integer(7)),
            (10, &CellValue::Boolean(true)),
        ]);
        assert_eq!(
            d.hex(),
            sha("2\t\"7\"^^<http://www.w3.org/2001/XMLSchema#integer>\n10\t\"true\"^^<http://www.w3.org/2001/XMLSchema#boolean>\n")
        );
    }

    #[test]
    fn escapes_like_canonical_n_triples() {
        let d = digest(&[(1, &text("a\"b\\c\nd\re\tf\u{8}\u{c}\u{1}\u{7f}é"))]);
        assert_eq!(
            d.hex(),
            sha("1\t\"a\\\"b\\\\c\\nd\\re\\tf\\b\\f\\u0001\\u007Fé\"^^<http://www.w3.org/2001/XMLSchema#string>\n")
        );
    }

    #[test]
    fn column_number_orders_values_not_the_order_they_arrive_in() {
        let (a, b) = (text("x"), text("y"));
        assert_eq!(
            digest(&[(1, &a), (2, &b)]),
            digest(&[(2, &b), (1, &a)])
        );
        // Swapping values between columns is a change.
        assert_ne!(
            digest(&[(1, &a), (2, &b)]),
            digest(&[(1, &b), (2, &a)])
        );
        // So is moving a value to another column.
        assert_ne!(digest(&[(1, &a)]), digest(&[(2, &a)]));
    }

    #[test]
    fn a_changed_value_changes_the_digest() {
        assert_ne!(
            digest(&[(1, &text("x"))]),
            digest(&[(1, &text("x "))])
        );
        assert_ne!(
            digest(&[(1, &text("7"))]),
            digest(&[(1, &CellValue::Integer(7))])
        );
        assert_ne!(
            digest(&[(1, &text(""))]),
            digest(&[(1, &CellValue::Null { source_text: None })])
        );
    }

    #[test]
    fn values_cannot_run_into_each_other() {
        assert_ne!(
            digest(&[(1, &text("a\t2")), (3, &text("b"))]),
            digest(&[(1, &text("a")), (2, &text("b"))])
        );
    }
}
