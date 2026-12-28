use {
    super::GroupedError,
    crate::{
        emit::{ObjectRef, TripleRef},
        iri::UrnText,
        term::{Datatype, LiteralRef, NodeRef},
    },
    iri_rfc3987::Iri,
};

/// How many parsed IRIs [`CheckedIris`] remembers; a power of two.
const RECENT_IRIS: usize = 64;

/// Recently parsed IRIs. An IRI that another one replaced is parsed again.
pub(super) struct CheckedIris {
    recent: [String; RECENT_IRIS],
}

impl CheckedIris {
    pub(super) fn new() -> Self {
        Self { recent: std::array::from_fn(|_| String::new()) }
    }

    fn slot(text: &str) -> usize {
        // IRIs differ at their end. Fibonacci hashing: the top bits depend
        // on all of the last eight bytes.
        let end = text.as_bytes().last_chunk::<8>();
        let end = end.map_or(text.len() as u64, |b| u64::from_le_bytes(*b));
        let hash = end.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        (hash >> (u64::BITS - RECENT_IRIS.ilog2())) as usize
    }

    pub(super) fn iri<'a>(
        &mut self,
        node: NodeRef<'a>,
    ) -> Result<CheckedIri<'a>, GroupedError> {
        let text = node.as_str();
        if UrnText::is(text) {
            return Ok(CheckedIri(text));
        }
        let recent = &mut self.recent[Self::slot(text)];
        // The empty string is not an IRI, so an unused entry matches none.
        if !text.is_empty() && recent == text {
            return Ok(CheckedIri(text));
        }
        Iri::parse(text).map_err(|source| {
            GroupedError::Iri { iri: text.to_owned(), source }
        })?;
        recent.clear();
        recent.push_str(text);
        Ok(CheckedIri(text))
    }

    fn literal<'a>(
        &mut self,
        literal: LiteralRef<'a>,
    ) -> Result<CheckedLiteral<'a>, GroupedError> {
        let lexical = literal.lexical();
        Ok(match literal.datatype() {
            Datatype::String => CheckedLiteral::String(lexical),
            other => {
                CheckedLiteral::Typed {
                    lexical,
                    datatype: self.iri(other.iri())?,
                }
            },
        })
    }

    pub(super) fn triple<'a>(
        &mut self,
        t: TripleRef<'a>,
    ) -> Result<CheckedTriple<'a>, GroupedError> {
        Ok(CheckedTriple {
            subject:   self.iri(t.subject)?,
            predicate: self.iri(t.predicate)?,
            object:    match t.object {
                ObjectRef::Iri(n) => CheckedObject::Iri(self.iri(n)?),
                ObjectRef::Literal(l) => {
                    CheckedObject::Literal(self.literal(l)?)
                },
            },
        })
    }
}

/// The text of a valid IRI.
#[derive(Debug, Clone, Copy)]
pub(super) struct CheckedIri<'a>(&'a str);

impl<'a> CheckedIri<'a> {
    pub(super) fn as_str(self) -> &'a str { self.0 }
}

#[derive(Debug, Clone, Copy)]
pub(super) enum CheckedLiteral<'a> {
    String(&'a str),
    Typed { lexical: &'a str, datatype: CheckedIri<'a> },
}

#[derive(Debug, Clone, Copy)]
pub(super) enum CheckedObject<'a> {
    Iri(CheckedIri<'a>),
    Literal(CheckedLiteral<'a>),
}

/// A triple whose IRIs are valid. Each codec has views of its own, made of
/// this one.
#[derive(Debug, Clone, Copy)]
pub(super) struct CheckedTriple<'a> {
    pub(super) subject:   CheckedIri<'a>,
    pub(super) predicate: CheckedIri<'a>,
    pub(super) object:    CheckedObject<'a>,
}
