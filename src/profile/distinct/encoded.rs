//! A literal as the bytes a column's distinct values are kept as: a tag,
//! the datatype (as a small number for the column's first datatypes) or the
//! language tag, then the lexical form.

use {
    crate::vocab::xsd,
    oxrdf::{LiteralRef, NamedNode, NamedNodeRef},
};

const SIMPLE: u8 = 0;
const LANGUAGE: u8 = 1;
const NUMBERED: u8 = 2;
const TYPED: u8 = 3;

/// How many datatypes of a column get a number; others are written out.
const NUMBERED_MAX: usize = 255;

/// Encodes and decodes the literals of one column.
#[derive(Debug, Default)]
pub(super) struct Codec {
    // bounded: at most NUMBERED_MAX datatypes.
    datatypes: Vec<NamedNode>,
    scratch:   Vec<u8>,
}

impl Codec {
    /// The bytes of `literal`, valid until the next call.
    pub(super) fn encode(&mut self, literal: LiteralRef<'_>) -> &[u8] {
        let out = &mut self.scratch;
        out.clear();
        if let Some(language) = literal.language() {
            out.push(LANGUAGE);
            Self::write_text(out, language);
        } else if literal.datatype() == xsd::STRING {
            out.push(SIMPLE);
        } else {
            let datatype = literal.datatype();
            let known =
                self.datatypes.iter().position(|d| d.as_ref() == datatype);
            let number = known.or_else(|| {
                (self.datatypes.len() < NUMBERED_MAX).then(|| {
                    self.datatypes.push(datatype.into_owned());
                    self.datatypes.len() - 1
                })
            });
            match number {
                Some(n) => out.extend([NUMBERED, n as u8]),
                None => {
                    out.push(TYPED);
                    Self::write_text(out, datatype.as_str());
                },
            }
        }
        out.extend_from_slice(literal.value().as_bytes());
        out
    }

    fn write_text(out: &mut Vec<u8>, text: &str) {
        let len = u32::try_from(text.len()).expect("a tag is below 4 GiB");
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(text.as_bytes());
    }

    /// Split encoded bytes into what precedes the lexical form (the tag and
    /// datatype or language) and the lexical form itself.
    pub(super) fn split(bytes: &[u8]) -> (&[u8], &[u8]) {
        let header = match bytes[0] {
            SIMPLE => 1,
            NUMBERED => 2,
            _ => {
                let len: [u8; 4] = bytes[1..5].try_into().expect("4 bytes");
                5 + u32::from_le_bytes(len) as usize
            },
        };
        bytes.split_at(header)
    }

    /// The literal `bytes` encode; `bytes` came from [`Self::encode`].
    pub(super) fn decode<'a>(&'a self, bytes: &'a [u8]) -> LiteralRef<'a> {
        let text =
            |b: &'a [u8]| std::str::from_utf8(b).expect("encoded from text");
        let (tag, rest) = bytes.split_first().expect("a tag");
        let split = |rest: &'a [u8]| {
            let (len, rest) = rest.split_at(4);
            let len =
                u32::from_le_bytes(len.try_into().expect("4 bytes")) as usize;
            let (tag, value) = rest.split_at(len);
            (text(tag), text(value))
        };
        match *tag {
            SIMPLE => LiteralRef::new_simple_literal(text(rest)),
            LANGUAGE => {
                let (language, value) = split(rest);
                LiteralRef::new_language_tagged_literal_unchecked(
                    value, language,
                )
            },
            NUMBERED => {
                let (n, value) = rest.split_first().expect("a number");
                LiteralRef::new_typed_literal(
                    text(value),
                    self.datatypes[usize::from(*n)].as_ref(),
                )
            },
            _ => {
                let (datatype, value) = split(rest);
                LiteralRef::new_typed_literal(
                    value,
                    NamedNodeRef::new_unchecked(datatype),
                )
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literals_survive_a_round_trip() {
        let mut c = Codec::default();
        let custom: Vec<String> =
            (0..300).map(|i| format!("urn:t:{i}")).collect();
        let mut literals = vec![
            LiteralRef::new_simple_literal("plain"),
            LiteralRef::new_typed_literal("1", xsd::INTEGER),
            LiteralRef::new_language_tagged_literal_unchecked("chat", "fr"),
        ];
        for iri in &custom {
            literals.push(LiteralRef::new_typed_literal(
                "x",
                NamedNodeRef::new_unchecked(iri),
            ));
        }
        let encoded: Vec<Vec<u8>> =
            literals.iter().map(|l| c.encode(*l).to_vec()).collect();
        for (l, e) in literals.iter().zip(&encoded) {
            assert_eq!(c.decode(e), *l);
        }
        assert_ne!(encoded[0], encoded[1]);
    }
}
