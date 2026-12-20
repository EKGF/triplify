//! Emitted quads as TriG, through borrowed views of the batch.
//!
//! A view of an IRI is proof that it is valid, so writing cannot emit an
//! invalid one. Parsing is the expensive part and the same few IRIs repeat
//! (the predicates, a row for each of its cells, a cell for each of its
//! quads), so [`CheckedIris`] remembers what it parsed.

use {
    crate::emit::{Object, QuadBatch, Triple},
    iri_rfc3987::IriParseError,
    oxrdf::{LiteralRef, NamedNodeRef},
    rdf_structural_model::ModelError,
    rdf_turtle_codec::{
        GraphView,
        IriView,
        LanguageView,
        LiteralView,
        ObjectView,
        QuadView,
        SubjectView,
        TripleView,
        TurtleWriter,
        WriteError,
    },
    tokio::io::AsyncWrite,
};

/// Why a batch could not be written as TriG.
#[derive(Debug, thiserror::Error)]
pub enum TrigError {
    #[error("{iri:?} is not an IRI: {source}")]
    Iri { iri: String, source: IriParseError },
    #[error("invalid literal: {0}")]
    Literal(#[from] ModelError),
    #[error(transparent)]
    Write(#[from] WriteError),
    #[error("encoded batch sent to a serializing writer")]
    Encoded,
}

/// How many parsed IRIs [`CheckedIris`] remembers; a power of two.
const RECENT_IRIS: usize = 64;

/// Recently parsed IRIs of one batch, found by where their text is.
///
/// The batch is borrowed for `'a`, so text at one address cannot change
/// while this holds it: the same address and length is the same IRI. An
/// entry that another one replaced is parsed again.
struct CheckedIris<'a> {
    recent: [Option<IriView<'a>>; RECENT_IRIS],
}

impl<'a> CheckedIris<'a> {
    fn new() -> Self { Self { recent: [None; RECENT_IRIS] } }

    fn slot(text: &str) -> usize {
        // Fibonacci hashing: the top bits depend on the whole address.
        let hash =
            (text.as_ptr().addr() as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        (hash >> (u64::BITS - RECENT_IRIS.ilog2())) as usize
    }

    #[inline]
    fn iri(
        &mut self,
        node: NamedNodeRef<'a>,
    ) -> Result<IriView<'a>, TrigError> {
        let text = node.as_str();
        let recent = &mut self.recent[Self::slot(text)];
        if let Some(iri) = recent &&
            std::ptr::eq(iri.as_str(), text)
        {
            return Ok(*iri);
        }
        let iri = IriView::parse(text).map_err(|source| {
            TrigError::Iri { iri: text.to_owned(), source }
        })?;
        Ok(*recent.insert(iri))
    }

    fn literal(
        &mut self,
        literal: LiteralRef<'a>,
    ) -> Result<LiteralView<'a>, TrigError> {
        Ok(match literal.language() {
            Some(tag) => {
                LiteralView::language_tagged(
                    literal.value(),
                    LanguageView::parse(tag)?,
                )
            },
            None => {
                LiteralView::typed(
                    literal.value(),
                    self.iri(literal.datatype())?,
                )?
            },
        })
    }

    fn triple(&mut self, t: &'a Triple) -> Result<TripleView<'a>, TrigError> {
        Ok(TripleView::new(
            SubjectView::Iri(self.iri(t.subject.as_ref().as_ref())?),
            self.iri(t.predicate.as_ref())?,
            match &t.object {
                Object::Static(n) => ObjectView::Iri(self.iri(*n)?),
                Object::Node(n) => {
                    ObjectView::Iri(self.iri(n.as_ref().as_ref())?)
                },
                Object::Literal(l) => {
                    ObjectView::Literal(self.literal(l.as_ref())?)
                },
            },
        ))
    }
}

impl QuadBatch {
    /// Write a structured batch as TriG.
    pub(crate) async fn write_trig<W: AsyncWrite + Unpin>(
        &self,
        trig: &mut TurtleWriter<W>,
    ) -> Result<(), TrigError> {
        let Self::Triples { graph, triples } = self else {
            return Err(TrigError::Encoded);
        };
        let mut iris = CheckedIris::new();
        let graph = GraphView::Iri(iris.iri(graph.as_ref().as_ref())?);
        for t in triples {
            let quad = QuadView::new(iris.triple(t)?, graph);
            trig.write_dataset_item(quad).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use {
        super::*,
        crate::{
            emit::Node,
            vocab::{raw, rdf, xsd},
            writer::Syntax,
        },
        oxrdf::{Literal, NamedNode},
        std::sync::Arc,
    };

    fn node(s: &str) -> Node { Arc::new(NamedNode::new_unchecked(s)) }

    fn triple(subject: &Node, object: impl Into<Object>) -> Triple {
        Triple {
            subject:   Arc::clone(subject),
            predicate: raw::LITERAL_VALUE.into(),
            object:    object.into(),
        }
    }

    async fn trig(
        graph: &str,
        triples: Vec<Triple>,
    ) -> Result<String, TrigError> {
        let mut writer = Syntax::trig_writer(Vec::new()).unwrap();
        let batch = QuadBatch::Triples { graph: node(graph), triples };
        batch.write_trig(&mut writer).await?;
        let bytes = writer.finish().await?;
        Ok(String::from_utf8(bytes).unwrap())
    }

    /// Wherever it occurs, also after valid quads that share its terms.
    #[tokio::test]
    async fn an_invalid_iri_is_an_error() {
        const BAD: &str = "http://example.org/a b";
        let (good, bad) = (node("urn:x:s"), node(BAD));
        let predicate = Triple {
            subject:   good.clone(),
            predicate: (&bad).into(),
            object:    raw::ROW.into(),
        };
        let datatype =
            Literal::new_typed_literal("1", NamedNode::new_unchecked(BAD));
        for (graph, last) in [
            (BAD, triple(&good, raw::ROW)),
            ("urn:x:g", triple(&bad, raw::ROW)),
            ("urn:x:g", predicate),
            ("urn:x:g", triple(&good, &bad)),
            ("urn:x:g", triple(&good, datatype)),
        ] {
            let error = trig(graph, vec![triple(&good, raw::ROW), last])
                .await
                .unwrap_err();
            assert!(
                matches!(&error, TrigError::Iri { iri, .. } if iri == BAD),
                "{error}"
            );
        }
    }

    /// More IRIs than are remembered, each at its own address, and equal
    /// addresses again later.
    #[tokio::test]
    async fn every_quad_keeps_its_own_iris() {
        let nodes: Vec<Node> =
            (0..500).map(|i| node(&format!("urn:x:{i}"))).collect();
        let pairs: Vec<(usize, usize)> =
            (0..5_000).map(|i| (i * 7 % 500, i * 13 % 500)).collect();
        let triples = pairs
            .iter()
            .map(|&(s, o)| {
                Triple {
                    subject:   nodes[s].clone(),
                    predicate: rdf::TYPE.into(),
                    object:    (&nodes[o]).into(),
                }
            })
            .collect();
        let text = trig("urn:x:g", triples).await.unwrap();
        let mut read: Vec<oxrdf::Quad> =
            oxrdfio::RdfParser::from_format(oxrdfio::RdfFormat::TriG)
                .for_slice(text.as_bytes())
                .map(Result::unwrap)
                .collect();
        let mut expected: Vec<oxrdf::Quad> = pairs
            .iter()
            .map(|&(s, o)| {
                oxrdf::Quad::new(
                    nodes[s].as_ref().clone(),
                    rdf::TYPE,
                    nodes[o].as_ref().clone(),
                    node("urn:x:g").as_ref().clone(),
                )
            })
            .collect();
        for quads in [&mut read, &mut expected] {
            quads.sort_by_key(ToString::to_string);
        }
        assert_eq!(read, expected);
    }

    #[tokio::test]
    async fn literals_keep_their_text_datatype_and_language() {
        let s = node("urn:x:s");
        let tagged =
            Literal::new_language_tagged_literal("chat", "fr-ca").unwrap();
        let text = trig("urn:x:g", vec![
            triple(
                &s,
                Literal::new_typed_literal("007", xsd::HEX_BINARY),
            ),
            triple(&s, tagged),
            triple(&s, Literal::new_simple_literal("007")),
        ])
        .await
        .unwrap();
        let hex = format!("\"007\"^^<{}>", xsd::HEX_BINARY.as_str());
        for part in [hex.as_str(), "\"chat\"@fr-ca", ", \"007\""] {
            assert!(text.contains(part), "{part} in {text}");
        }
    }
}
