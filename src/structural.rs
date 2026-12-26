//! Emitted quads as TriG text, or as N3.
//!
//! N3 has no names for graphs, so it gets the union of all graphs, as
//! N-Triples does. What triplify writes needs nothing that N3 has and Turtle
//! lacks, so the text is Turtle, which N3 includes.
//!
//! The pipeline of a file writes its own graph blocks. A block is closed
//! whenever its text goes to the output, so that the blocks of several files
//! can follow each other in any order.
//!
//! A view of an IRI is proof that it is valid, so writing cannot emit an
//! invalid one. Parsing is the expensive part and the same few IRIs repeat
//! (predicates, classes and datatypes), so [`CheckedIris`] remembers what it
//! parsed. The IRIs that triplify mints are recognized by their form.

use {
    crate::{
        emit::{ObjectRef, TripleRef},
        iri::UrnText,
        term::{Datatype, LiteralRef, NodeRef},
    },
    iri_namespace::{
        PrefixLabel,
        PrefixMap,
        PrefixSyntax,
        RedeclarationPolicy,
    },
    iri_rfc3987::{Iri, IriParseError},
    rdf_structural_model::ModelError,
    rdf_turtle_codec::{
        GraphView,
        IriView,
        LiteralView,
        ObjectView,
        QuadView,
        RdfVersion,
        SubjectView,
        TripleView,
        TurtleEncoder,
        WriteError,
        WriterLimits,
    },
    std::num::NonZeroUsize,
};

/// The prefixes every TriG and N3 output declares.
const PREFIXES: &[(&str, &str)] = &[
    ("raw", crate::vocab::raw::NS),
    ("rdfs", "http://www.w3.org/2000/01/rdf-schema#"),
    ("xsd", "http://www.w3.org/2001/XMLSchema#"),
    ("prov", "http://www.w3.org/ns/prov#"),
    ("dcat", "http://www.w3.org/ns/dcat#"),
    ("dcterms", "http://purl.org/dc/terms/"),
    ("spdx", "http://spdx.org/rdf/terms#"),
];

/// Why a quad could not be written as TriG or N3.
#[derive(Debug, thiserror::Error)]
pub enum TurtleError {
    #[error("{iri:?} is not an IRI: {source}")]
    Iri { iri: String, source: IriParseError },
    #[error("invalid literal: {0}")]
    Literal(#[from] ModelError),
    #[error(transparent)]
    Write(#[from] WriteError),
    #[error("cannot declare the prefixes: {0}")]
    Prefix(#[from] iri_namespace::PrefixLabelError),
    #[error("cannot declare the prefixes: {0}")]
    Namespace(#[from] iri_namespace::PrefixMapError),
}

impl TurtleError {
    fn iri(iri: &str) -> Result<Iri<String>, Self> {
        let parsed = Iri::parse(iri)
            .map_err(|source| Self::Iri { iri: iri.to_owned(), source })?;
        Ok(parsed.into())
    }
}

/// How many parsed IRIs [`CheckedIris`] remembers; a power of two.
const RECENT_IRIS: usize = 64;

/// Recently parsed IRIs. An IRI that another one replaced is parsed again.
struct CheckedIris {
    recent: [String; RECENT_IRIS],
}

impl CheckedIris {
    fn new() -> Self { Self { recent: std::array::from_fn(|_| String::new()) } }

    fn slot(text: &str) -> usize {
        // IRIs differ at their end. Fibonacci hashing: the top bits depend
        // on all of the last eight bytes.
        let end = text.as_bytes().last_chunk::<8>();
        let end = end.map_or(text.len() as u64, |b| u64::from_le_bytes(*b));
        let hash = end.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        (hash >> (u64::BITS - RECENT_IRIS.ilog2())) as usize
    }

    fn iri<'a>(
        &mut self,
        node: NodeRef<'a>,
    ) -> Result<IriView<'a>, TurtleError> {
        let text = node.as_str();
        if UrnText::is(text) {
            return Ok(IriView::new_unchecked(text));
        }
        let recent = &mut self.recent[Self::slot(text)];
        // The empty string is not an IRI, so an unused entry matches none.
        if !text.is_empty() && recent == text {
            return Ok(IriView::new_unchecked(text));
        }
        let iri = IriView::parse(text).map_err(|source| {
            TurtleError::Iri { iri: text.to_owned(), source }
        })?;
        recent.clear();
        recent.push_str(text);
        Ok(iri)
    }

    fn literal<'a>(
        &mut self,
        literal: LiteralRef<'a>,
    ) -> Result<LiteralView<'a>, TurtleError> {
        Ok(match literal.datatype() {
            Datatype::String => LiteralView::string(literal.lexical()),
            other => {
                LiteralView::typed(literal.lexical(), self.iri(other.iri())?)?
            },
        })
    }

    fn triple<'a>(
        &mut self,
        t: TripleRef<'a>,
    ) -> Result<TripleView<'a>, TurtleError> {
        Ok(TripleView::new(
            SubjectView::Iri(self.iri(t.subject)?),
            self.iri(t.predicate)?,
            match t.object {
                ObjectRef::Iri(n) => ObjectView::Iri(self.iri(n)?),
                ObjectRef::Literal(l) => ObjectView::Literal(self.literal(l)?),
            },
        ))
    }
}

/// Whether the statements are in blocks with the name of their graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Graphs {
    /// TriG.
    Named,
    /// The union of all graphs: N3.
    Merged,
}

/// Complete graph blocks, or statements if the graphs are merged, that use
/// the prefixes of [`Self::prologue`].
pub(crate) struct TurtleBlocks {
    graphs:  Graphs,
    iris:    CheckedIris,
    /// Made for the first quad: many files have no mapped graph.
    encoder: Option<TurtleEncoder>,
    text:    Vec<u8>,
}

impl TurtleBlocks {
    pub(crate) fn new(graphs: Graphs) -> Self {
        Self {
            graphs,
            iris: CheckedIris::new(),
            encoder: None,
            text: Vec::new(),
        }
    }

    /// What the output starts with: the prefix declarations. Not every N3
    /// reader knows `PREFIX`, so N3 gets `@prefix`.
    pub(crate) fn prologue(graphs: Graphs) -> Result<Vec<u8>, TurtleError> {
        let mut text = Vec::new();
        let mut encoder = Self::encoder()?;
        for (label, namespace) in PREFIXES {
            match graphs {
                Graphs::Named => {
                    let label = PrefixLabel::try_new(*label)?;
                    let namespace = TurtleError::iri(namespace)?;
                    encoder.encode_prefix(&label, &namespace, &mut text)?;
                },
                Graphs::Merged => {
                    let line = PrefixSyntax::Turtle
                        .format_declaration(label, namespace);
                    text.extend_from_slice(line.as_bytes());
                    text.push(b'\n');
                },
            }
        }
        Ok(text)
    }

    fn prefixes() -> Result<PrefixMap, TurtleError> {
        let mut prefixes = PrefixMap::new(RedeclarationPolicy::Replace);
        for (label, namespace) in PREFIXES {
            let label = PrefixLabel::try_new((*label).to_owned())?;
            prefixes.declare(label, TurtleError::iri(namespace)?)?;
        }
        Ok(prefixes)
    }

    /// An RDF 1.1 encoder. Cells have no maximum size, so neither do the
    /// statements that hold them.
    fn encoder() -> Result<TurtleEncoder, TurtleError> {
        // Triplify mints IRIs only; the scope would name blank nodes.
        let scope = TurtleError::iri("urn:triplify:document")?;
        Ok(TurtleEncoder::new(
            scope,
            RdfVersion::V11,
            WriterLimits {
                item_bytes: NonZeroUsize::MAX,
                prefixes:   PREFIXES.len(),
            },
        ))
    }

    /// The quads as a document of their own, without prefixes.
    pub(crate) fn document<'a>(
        graphs: Graphs,
        graph: NodeRef<'a>,
        triples: impl IntoIterator<Item = TripleRef<'a>>,
    ) -> Result<Vec<u8>, TurtleError> {
        let mut blocks = Self {
            encoder: Some(Self::encoder()?),
            ..Self::new(graphs)
        };
        for triple in triples {
            blocks.push(graph, triple)?;
        }
        blocks.take()
    }

    /// Write the next blocks into this memory.
    pub(crate) fn reuse(&mut self, mut memory: Vec<u8>) {
        memory.clear();
        self.text = memory;
    }

    /// The memory that no blocks were written into.
    pub(crate) fn unused(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.text)
    }

    pub(crate) fn len(&self) -> usize { self.text.len() }

    pub(crate) fn push(
        &mut self,
        graph: NodeRef<'_>,
        triple: TripleRef<'_>,
    ) -> Result<(), TurtleError> {
        let encoder = match &mut self.encoder {
            Some(encoder) => encoder,
            none => {
                let prefixes = Self::prefixes()?;
                none.insert(Self::encoder()?.with_declared_prefixes(&prefixes))
            },
        };
        let text = &mut self.text;
        match self.graphs {
            Graphs::Named => {
                let graph = GraphView::Iri(self.iris.iri(graph)?);
                let quad = QuadView::new(self.iris.triple(triple)?, graph);
                encoder.encode_dataset_item(quad, text)?;
            },
            Graphs::Merged => {
                encoder.encode_triple(self.iris.triple(triple)?, text)?;
            },
        }
        Ok(())
    }

    /// The text of the blocks since the last call, the last one closed.
    pub(crate) fn take(&mut self) -> Result<Vec<u8>, TurtleError> {
        if let Some(encoder) = &mut self.encoder {
            encoder.finish(&mut self.text)?;
        }
        Ok(std::mem::take(&mut self.text))
    }
}

#[cfg(test)]
mod tests {
    use {
        super::*,
        crate::{
            emit::{Object, Triple},
            term::{Literal, Node},
            vocab::{raw, rdf},
        },
    };

    fn node(s: &str) -> Node { NodeRef::new_unchecked(s).into() }

    fn triple(subject: &Node, object: impl Into<Object>) -> Triple {
        Triple {
            subject:   subject.clone(),
            predicate: raw::LITERAL_VALUE.into(),
            object:    object.into(),
        }
    }

    fn trig(graph: &str, triples: &[Triple]) -> Result<String, TurtleError> {
        let graph = node(graph);
        let text = TurtleBlocks::document(
            Graphs::Named,
            graph.as_ref(),
            triples.iter().map(Triple::as_ref),
        )?;
        Ok(String::from_utf8(text).unwrap())
    }

    /// Wherever it occurs, also after valid quads that share its terms.
    #[test]
    fn an_invalid_iri_is_an_error() {
        const BAD: &str = "http://example.org/a b";
        let (good, bad) = (node("urn:x:s"), node(BAD));
        let predicate = Triple {
            subject:   good.clone(),
            predicate: (&bad).into(),
            object:    raw::ROW.into(),
        };
        for (graph, last) in [
            (BAD, triple(&good, raw::ROW)),
            ("urn:x:g", triple(&bad, raw::ROW)),
            ("urn:x:g", predicate),
            ("urn:x:g", triple(&good, &bad)),
        ] {
            let error =
                trig(graph, &[triple(&good, raw::ROW), last]).unwrap_err();
            assert!(
                matches!(&error, TurtleError::Iri { iri, .. } if iri == BAD),
                "{error}"
            );
        }
    }

    /// More IRIs than are remembered, and each again later.
    #[test]
    fn every_quad_keeps_its_own_iris() {
        let nodes: Vec<Node> =
            (0..500).map(|i| node(&format!("urn:x:{i}"))).collect();
        let pairs: Vec<(usize, usize)> =
            (0..5_000).map(|i| (i * 7 % 500, i * 13 % 500)).collect();
        let triples: Vec<Triple> = pairs
            .iter()
            .map(|&(s, o)| {
                Triple {
                    subject:   nodes[s].clone(),
                    predicate: rdf::TYPE.into(),
                    object:    (&nodes[o]).into(),
                }
            })
            .collect();
        let text = trig("urn:x:g", &triples).unwrap();
        let mut read: Vec<oxrdf::Quad> =
            oxrdfio::RdfParser::from_format(oxrdfio::RdfFormat::TriG)
                .for_slice(text.as_bytes())
                .map(Result::unwrap)
                .collect();
        let mut expected: Vec<oxrdf::Quad> = pairs
            .iter()
            .map(|&(s, o)| {
                oxrdf::Quad::new(
                    oxrdf::NamedNodeRef::from(nodes[s].as_ref()),
                    oxrdf::NamedNodeRef::from(rdf::TYPE),
                    oxrdf::NamedNodeRef::from(nodes[o].as_ref()),
                    oxrdf::NamedNodeRef::from(node("urn:x:g").as_ref()),
                )
            })
            .collect();
        for quads in [&mut read, &mut expected] {
            quads.sort_by_key(ToString::to_string);
        }
        assert_eq!(read, expected);
    }

    #[test]
    fn literals_keep_their_text_and_datatype() {
        let s = node("urn:x:s");
        let text = trig("urn:x:g", &[
            triple(&s, Literal::typed("007", Datatype::HexBinary)),
            triple(&s, Literal::string("007")),
        ])
        .unwrap();
        let hex = format!("\"007\"^^{}", Datatype::HexBinary.iri());
        for part in [hex.as_str(), ", \"007\""] {
            assert!(text.contains(part), "{part} in {text}");
        }
    }

    /// Text taken at any point is whole graph blocks, so the blocks of
    /// several files can follow each other in any order.
    #[test]
    fn blocks_are_whole_wherever_they_are_taken() {
        let graphs = [node("urn:x:g1"), node("urn:x:g2")];
        let mut blocks = [Graphs::Named; 2].map(TurtleBlocks::new);
        let mut text = TurtleBlocks::prologue(Graphs::Named).unwrap();
        for i in 0..20 {
            let t = triple(&node(&format!("urn:x:{}", i / 6)), raw::ROW);
            for (graph, blocks) in graphs.iter().zip(&mut blocks) {
                blocks.push(graph.as_ref(), t.as_ref()).unwrap();
                let t = triple(&node("urn:x:s"), Literal::from(i64::from(i)));
                blocks.push(graph.as_ref(), t.as_ref()).unwrap();
                assert!(blocks.len() > 0);
                if i % 3 == 0 {
                    text.extend(blocks.take().unwrap());
                    assert_eq!(blocks.len(), 0);
                }
            }
        }
        for blocks in &mut blocks {
            text.extend(blocks.take().unwrap());
        }
        let read = oxrdfio::RdfParser::from_format(oxrdfio::RdfFormat::TriG)
            .for_slice(&text)
            .collect::<Result<oxrdf::Dataset, _>>()
            .unwrap();
        assert_eq!(read.len(), 2 * (20 + 4));
    }
}
