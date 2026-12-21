//! N-Quads / N-Triples encoding.
//!
//! The pipeline of a file encodes every triple into its own buffer as it is
//! emitted. The lines come from `rdf-line-codec`, which reads every term
//! where the emitter holds it. They are canonical N-Quads, so canonical
//! output only has to sort them.

use {
    crate::emit::{ObjectRef, TripleRef},
    oxrdf::{LiteralRef, NamedNodeRef},
    rdf_line_codec::{
        GraphView,
        IriView,
        LanguageView,
        LineEncoder,
        LiteralView,
        ObjectView,
        QuadView,
        RdfVersion,
        SubjectView,
        TripleView,
        WriteError,
    },
    rdf_structural_model::ModelError,
    std::num::NonZeroUsize,
};

/// Encoded lines of ground quads: quads without blank nodes.
///
/// [`Self::push`] is the only way to add one, and it can only encode a
/// `GroundTerm`. Canonical output relies on this: RDFC-1.0 reduces to
/// sorting only when there is no blank node to label.
#[derive(Debug)]
pub struct EncodedLines {
    encoding: Encoding,
    encoder:  LineEncoder,
    bytes:    Vec<u8>,
}

impl EncodedLines {
    pub(crate) fn new(encoding: Encoding) -> Self {
        Self {
            encoding,
            // Canonical lines are RDF 1.2 lines: 1.1 leaves most control
            // characters unescaped. A cell has no maximum size, so neither
            // has a line; nothing nests.
            encoder: LineEncoder::new(RdfVersion::V12, NonZeroUsize::MAX, 0),
            bytes: Vec::new(),
        }
    }

    /// Room for `capacity` bytes of lines.
    pub(crate) fn with_capacity(encoding: Encoding, capacity: usize) -> Self {
        Self {
            bytes: Vec::with_capacity(capacity),
            ..Self::new(encoding)
        }
    }

    pub fn as_bytes(&self) -> &[u8] { &self.bytes }

    pub fn into_bytes(self) -> Vec<u8> { self.bytes }

    /// Forget the lines and keep their memory, up to `capacity` bytes.
    pub(crate) fn clear(&mut self, capacity: usize) {
        self.bytes.clear();
        self.bytes.shrink_to(capacity);
    }

    /// Append one line, or nothing when it cannot be encoded.
    #[inline]
    pub(crate) fn push(
        &mut self,
        graph: NamedNodeRef<'_>,
        triple: TripleRef<'_>,
    ) -> Result<(), EncodeError> {
        let graph = match self.encoding {
            Encoding::NQuads => GraphView::Iri(graph.view()?),
            Encoding::NTriples => GraphView::Default,
        };
        self.encoder.encode_nquad(
            QuadView::new(triple.view()?, graph),
            &mut self.bytes,
        )?;
        Ok(())
    }
}

/// A triple that has no line encoding.
#[derive(Debug, thiserror::Error)]
pub enum EncodeError {
    #[error("invalid literal: {0}")]
    Literal(#[from] ModelError),
    #[error(transparent)]
    Line(#[from] WriteError),
}

/// A term that is not a blank node, viewed where it is. Never implement this
/// for a term that is or can hold a blank node: `--canonical` would write
/// wrong output.
trait GroundTerm<'a> {
    type View;

    fn view(self) -> Result<Self::View, EncodeError>;
}

/// Line-based encodings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    NQuads,
    /// The union of all graphs.
    NTriples,
}

// IRIs and language tags are written as emitted: triplify mints or parses
// each one before it reaches a batch, and N-Quads has never checked again.
impl<'a> GroundTerm<'a> for NamedNodeRef<'a> {
    type View = IriView<'a>;

    #[inline]
    fn view(self) -> Result<IriView<'a>, EncodeError> {
        Ok(IriView::new_unchecked(self.as_str()))
    }
}

impl<'a> GroundTerm<'a> for LiteralRef<'a> {
    type View = LiteralView<'a>;

    #[inline]
    fn view(self) -> Result<LiteralView<'a>, EncodeError> {
        Ok(match self.language() {
            Some(tag) => {
                LiteralView::language_tagged(
                    self.value(),
                    LanguageView::new_unchecked(tag),
                )
            },
            None => LiteralView::typed(self.value(), self.datatype().view()?)?,
        })
    }
}

impl<'a> GroundTerm<'a> for ObjectRef<'a> {
    type View = ObjectView<'a>;

    #[inline]
    fn view(self) -> Result<ObjectView<'a>, EncodeError> {
        Ok(match self {
            Self::Iri(n) => ObjectView::Iri(n.view()?),
            Self::Literal(l) => ObjectView::Literal(l.view()?),
        })
    }
}

impl<'a> GroundTerm<'a> for TripleRef<'a> {
    type View = TripleView<'a>;

    #[inline]
    fn view(self) -> Result<TripleView<'a>, EncodeError> {
        Ok(TripleView::new(
            SubjectView::Iri(self.subject.view()?),
            self.predicate.view()?,
            self.object.view()?,
        ))
    }
}

#[cfg(test)]
mod tests {
    use {
        super::*,
        crate::{
            emit::{Node, Object},
            vocab::{raw, xsd},
        },
        oxrdf::{Literal, NamedNode, QuadRef},
        std::sync::Arc,
    };

    fn node(s: &str) -> Node { Arc::new(NamedNode::new_unchecked(s)) }

    /// Every literal shape and every escaped character encodes exactly as
    /// oxrdf's `Display`.
    #[test]
    fn matches_oxrdf_display() {
        let tricky = "plain é ü 中文 \u{8}\t\n\u{C}\r\"\\ \
                      \0\u{1}\u{1F}\u{7F}\u{FFFE}\u{FFFF}\u{FFFD} end";
        let literals = [
            Literal::new_simple_literal("00123"),
            Literal::new_simple_literal(tricky),
            Literal::new_simple_literal(""),
            Literal::new_language_tagged_literal_unchecked(tricky, "fr"),
            Literal::new_typed_literal("12.50", xsd::DECIMAL),
            Literal::from(1.5_f64),
            Literal::from(true),
        ];
        let graph = node("urn:uuid:00000000-0000-8000-8000-000000000000");
        let s = node("urn:uuid:11111111-1111-8111-8111-111111111111");
        let objects = literals
            .into_iter()
            .map(Object::Literal)
            .chain([Object::Static(raw::VALUE), Object::Node(node("urn:x:y"))]);
        for object in objects {
            let t = TripleRef {
                subject:   s.as_ref().as_ref(),
                predicate: raw::LITERAL_VALUE,
                object:    object.as_ref(),
            };
            for (encoding, g) in
                [(Encoding::NQuads, Some(&graph)), (Encoding::NTriples, None)]
            {
                let mut ours = EncodedLines::new(encoding);
                ours.push(graph.as_ref().as_ref(), t).unwrap();
                let theirs = format!(
                    "{} .\n",
                    QuadRef::new(
                        t.subject,
                        t.predicate,
                        match t.object {
                            ObjectRef::Iri(n) => oxrdf::TermRef::from(n),
                            ObjectRef::Literal(l) => oxrdf::TermRef::from(l),
                        },
                        g.map_or(oxrdf::GraphNameRef::DefaultGraph, |g| {
                            g.as_ref().as_ref().into()
                        }),
                    )
                );
                assert_eq!(
                    String::from_utf8(ours.into_bytes()).unwrap(),
                    theirs
                );
            }
        }
    }

    /// A triple that cannot be expressed is reported and leaves no part of
    /// a line behind.
    #[test]
    fn an_invalid_literal_is_an_error() {
        let (s, g) = (node("urn:x:s"), node("urn:x:g"));
        let mut lines = EncodedLines::new(Encoding::NQuads);
        let mut push = |object: Literal| {
            let object = Object::from(object);
            lines.push(g.as_ref().as_ref(), TripleRef {
                subject:   s.as_ref().as_ref(),
                predicate: raw::LITERAL_VALUE,
                object:    object.as_ref(),
            })
        };
        push(Literal::from(true)).unwrap();
        let untagged =
            Literal::new_typed_literal("chat", oxrdf::vocab::rdf::LANG_STRING);
        assert!(matches!(
            push(untagged),
            Err(EncodeError::Literal(_))
        ));
        let bytes = lines.into_bytes();
        assert_eq!(bytes.iter().filter(|b| **b == b'\n').count(), 1);
        assert!(bytes.ends_with(b" .\n"));
    }
}
