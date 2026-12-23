//! A literal as the bytes a column's distinct values are kept as: a tag, the
//! datatype unless it is `xsd:string`, then the lexical form.

use crate::term::{Datatype, LiteralRef};

const STRING: u8 = 0;
const TYPED: u8 = 1;

/// Encodes the literals of one column, one after the other.
#[derive(Debug, Default)]
pub(super) struct Codec {
    scratch: Vec<u8>,
}

impl Codec {
    /// The bytes of `literal`, valid until the next call.
    pub(super) fn encode(&mut self, literal: LiteralRef<'_>) -> &[u8] {
        let out = &mut self.scratch;
        out.clear();
        match literal.datatype() {
            Datatype::String => out.push(STRING),
            other => out.extend([TYPED, other as u8]),
        }
        out.extend_from_slice(literal.lexical().as_bytes());
        out
    }

    /// Split encoded bytes into what precedes the lexical form (the tag and
    /// datatype) and the lexical form itself.
    pub(super) fn split(bytes: &[u8]) -> (&[u8], &[u8]) {
        bytes.split_at(if bytes[0] == STRING { 1 } else { 2 })
    }

    /// The literal `bytes` encode; `bytes` came from [`Self::encode`].
    pub(super) fn decode(bytes: &[u8]) -> LiteralRef<'_> {
        let (head, text) = Self::split(bytes);
        let datatype = match head {
            [_, datatype] => Datatype::ALL[usize::from(*datatype)],
            _ => Datatype::String,
        };
        let text = std::str::from_utf8(text).expect("encoded from text");
        LiteralRef::typed(text, datatype)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literals_survive_a_round_trip() {
        let mut c = Codec::default();
        let literals: Vec<LiteralRef<'_>> = Datatype::ALL
            .iter()
            .flat_map(|d| ["", "1"].map(|text| LiteralRef::typed(text, *d)))
            .collect();
        let encoded: Vec<Vec<u8>> =
            literals.iter().map(|l| c.encode(*l).to_vec()).collect();
        for (at, (literal, bytes)) in literals.iter().zip(&encoded).enumerate()
        {
            assert_eq!(Codec::decode(bytes), *literal);
            assert!(!encoded[..at].contains(bytes), "{literal}");
        }
    }
}
