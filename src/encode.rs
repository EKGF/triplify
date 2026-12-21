//! N-Quads / N-Triples encoding, off the producer threads.
//!
//! Producers send structured batches; a pool of encoder threads turns them
//! into lines and forwards bytes to the writer. Line-based RDF is a set, so
//! batches may be encoded and written in any order. The lines come from
//! `rdf-line-codec`, which reads every term where the batch holds it. They
//! are canonical N-Quads, so canonical output only has to sort them.

#[cfg(feature = "standalone")]
use {
    crate::emit::{Object, QuadBatch, Triple},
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
    std::{num::NonZeroUsize, thread::JoinHandle},
};

/// Encoded lines of ground quads: quads without blank nodes.
///
/// `Encoding::encode` is the only way to make one, and it can only encode a
/// `GroundTerm`. Canonical output relies on this: RDFC-1.0 reduces to
/// sorting only when there is no blank node to label.
#[derive(Debug)]
pub struct EncodedLines {
    bytes: Vec<u8>,
    quads: u64,
}

impl EncodedLines {
    pub fn quads(&self) -> u64 { self.quads }

    pub fn as_bytes(&self) -> &[u8] { &self.bytes }

    pub fn into_bytes(self) -> Vec<u8> { self.bytes }
}

/// A batch that has no line encoding.
#[cfg(feature = "standalone")]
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
#[cfg(feature = "standalone")]
trait GroundTerm<'a> {
    type View;

    fn view(self) -> Result<Self::View, EncodeError>;
}

/// Line-based encodings.
#[cfg(feature = "standalone")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    NQuads,
    /// The union of all graphs.
    NTriples,
}

#[cfg(feature = "standalone")]
impl Encoding {
    /// Bytes to reserve per line: about a fifth more than the lines of a
    /// table take, so that a batch rarely has to grow its buffer.
    fn typical_line(self) -> usize {
        match self {
            Self::NQuads => 224,
            Self::NTriples => 160,
        }
    }

    /// Encode a structured batch; encoded batches pass through.
    pub fn encode(self, batch: QuadBatch) -> Result<QuadBatch, EncodeError> {
        let QuadBatch::Triples { graph, triples } = batch else {
            return Ok(batch);
        };
        // Canonical lines are RDF 1.2 lines: 1.1 leaves most control
        // characters unescaped. A cell has no maximum size, so neither has
        // a line; nothing nests.
        let encoder = LineEncoder::new(RdfVersion::V12, NonZeroUsize::MAX, 0);
        let graph = match self {
            Self::NQuads => GraphView::Iri(graph.as_ref().as_ref().view()?),
            Self::NTriples => GraphView::Default,
        };
        let mut bytes = Vec::with_capacity(triples.len() * self.typical_line());
        for t in &triples {
            encoder
                .encode_nquad(QuadView::new(t.view()?, graph), &mut bytes)?;
        }
        Ok(QuadBatch::Encoded(EncodedLines {
            bytes,
            quads: triples.len() as u64,
        }))
    }

    /// Start `threads` encoders between `input` and `output`. They stop when
    /// every producer has dropped its sender. An encoder that fails still
    /// drains its input, so that producers never wait for it, and returns
    /// its first error.
    pub fn spawn_pool(
        self,
        threads: usize,
        input: flume::Receiver<QuadBatch>,
        output: flume::Sender<QuadBatch>,
    ) -> Vec<JoinHandle<Result<(), EncodeError>>> {
        (0..threads.max(1))
            .map(|i| {
                let (input, output) = (input.clone(), output.clone());
                std::thread::Builder::new()
                    .name(format!("encode-{i}"))
                    .spawn(move || {
                        let mut result = Ok(());
                        for batch in input.iter() {
                            match self.encode(batch) {
                                Ok(lines) => {
                                    if output.send(lines).is_err() {
                                        break; // writer gone; it reports why
                                    }
                                },
                                Err(error) => result = result.and(Err(error)),
                            }
                        }
                        result
                    })
                    .expect("spawn encoder thread")
            })
            .collect()
    }
}

// IRIs and language tags are written as emitted: triplify mints or parses
// each one before it reaches a batch, and N-Quads has never checked again.
#[cfg(feature = "standalone")]
impl<'a> GroundTerm<'a> for NamedNodeRef<'a> {
    type View = IriView<'a>;

    #[inline]
    fn view(self) -> Result<IriView<'a>, EncodeError> {
        Ok(IriView::new_unchecked(self.as_str()))
    }
}

#[cfg(feature = "standalone")]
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

#[cfg(feature = "standalone")]
impl<'a> GroundTerm<'a> for &'a Object {
    type View = ObjectView<'a>;

    #[inline]
    fn view(self) -> Result<ObjectView<'a>, EncodeError> {
        Ok(match self {
            Object::Static(n) => ObjectView::Iri(n.view()?),
            Object::Node(n) => ObjectView::Iri(n.as_ref().as_ref().view()?),
            Object::Literal(l) => ObjectView::Literal(l.as_ref().view()?),
        })
    }
}

#[cfg(feature = "standalone")]
impl<'a> GroundTerm<'a> for &'a Triple {
    type View = TripleView<'a>;

    #[inline]
    fn view(self) -> Result<TripleView<'a>, EncodeError> {
        Ok(TripleView::new(
            SubjectView::Iri(self.subject.as_ref().as_ref().view()?),
            self.predicate.as_ref().view()?,
            self.object.view()?,
        ))
    }
}

#[cfg(all(test, feature = "standalone"))]
mod tests {
    use {
        super::*,
        crate::{
            emit::Node,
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
            let t = Triple {
                subject: s.clone(),
                predicate: raw::LITERAL_VALUE.into(),
                object,
            };
            for (encoding, g) in
                [(Encoding::NQuads, Some(&graph)), (Encoding::NTriples, None)]
            {
                let batch = QuadBatch::Triples {
                    graph:   graph.clone(),
                    triples: vec![t.clone()],
                };
                let QuadBatch::Encoded(ours) = encoding.encode(batch).unwrap()
                else {
                    panic!("not encoded")
                };
                let theirs = format!(
                    "{} .\n",
                    QuadRef::new(
                        t.subject.as_ref().as_ref(),
                        t.predicate.as_ref(),
                        match &t.object {
                            Object::Static(n) => oxrdf::TermRef::from(*n),
                            Object::Node(n) =>
                                oxrdf::TermRef::from(n.as_ref().as_ref()),
                            Object::Literal(l) =>
                                oxrdf::TermRef::from(l.as_ref()),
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

    /// An encoder that cannot express a batch reports it, and goes on
    /// taking batches.
    #[test]
    fn the_pool_returns_an_encoding_error() {
        let lang_string = oxrdf::vocab::rdf::LANG_STRING;
        let batch = |object: Literal| {
            QuadBatch::Triples {
                graph:   node("urn:x:g"),
                triples: vec![Triple {
                    subject:   node("urn:x:s"),
                    predicate: raw::LITERAL_VALUE.into(),
                    object:    object.into(),
                }],
            }
        };
        let (to_pool, input) = flume::bounded(1);
        let (output, encoded) = flume::unbounded();
        let mut pool = Encoding::NQuads.spawn_pool(1, input, output);
        let untagged = Literal::new_typed_literal("chat", lang_string);
        to_pool.send(batch(untagged)).unwrap();
        to_pool.send(batch(Literal::from(true))).unwrap();
        drop(to_pool);
        let result = pool.remove(0).join().unwrap();
        assert!(matches!(result, Err(EncodeError::Literal(_))));
        assert_eq!(encoded.iter().count(), 1);
    }
}
