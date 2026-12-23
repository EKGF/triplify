//! N-Quads / N-Triples encoding.
//!
//! The pipeline of a file encodes every triple into its own buffer as it is
//! emitted. The lines come from `rdf-line-codec`, which reads every term
//! where the emitter holds it. They are canonical N-Quads, so canonical
//! output only has to sort them.

use {
    crate::{
        emit::{ObjectRef, TripleRef},
        term::{Datatype, LiteralRef, NodeRef},
    },
    rdf_line_codec::{
        GraphView,
        IriView,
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
        graph: NodeRef<'_>,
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

// An IRI is written as it is: a `NodeRef` is only made of a valid one.
impl<'a> GroundTerm<'a> for NodeRef<'a> {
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
        Ok(match self.datatype() {
            Datatype::String => LiteralView::string(self.lexical()),
            other => LiteralView::typed(self.lexical(), other.iri().view()?)?,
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
            emit::Object,
            term::{Literal, Node},
            vocab::raw,
        },
    };

    /// Every literal shape and every escaped character encodes exactly as
    /// oxrdf's `Display`.
    #[test]
    fn matches_oxrdf_display() {
        let tricky = "plain é ü 中文 \u{8}\t\n\u{C}\r\"\\ \
                      \0\u{1}\u{1F}\u{7F}\u{FFFE}\u{FFFF}\u{FFFD} end";
        let literals = [
            Literal::string("00123"),
            Literal::string(tricky),
            Literal::string(""),
            Literal::typed("12.50", Datatype::Decimal),
            Literal::from(1.5_f64),
            Literal::from(true),
        ];
        let node = |s| Node::parse(s).unwrap();
        let graph = node("urn:uuid:00000000-0000-8000-8000-000000000000");
        let s = node("urn:uuid:11111111-1111-8111-8111-111111111111");
        let objects = literals
            .into_iter()
            .map(Object::Literal)
            .chain([Object::Static(raw::VALUE), Object::Node(node("urn:x:y"))]);
        for object in objects {
            let t = TripleRef {
                subject:   s.as_ref(),
                predicate: raw::LITERAL_VALUE,
                object:    object.as_ref(),
            };
            let oxrdf = oxrdf::TripleRef::from(t);
            for (encoding, g) in [
                (Encoding::NQuads, graph.as_ref().into()),
                (
                    Encoding::NTriples,
                    oxrdf::GraphNameRef::DefaultGraph,
                ),
            ] {
                let mut ours = EncodedLines::new(encoding);
                ours.push(graph.as_ref(), t).unwrap();
                assert_eq!(
                    String::from_utf8(ours.into_bytes()).unwrap(),
                    format!("{} .\n", oxrdf.in_graph(g))
                );
            }
        }
    }
}
