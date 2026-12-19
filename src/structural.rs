//! Emitted quads as values of the shared RDF structural model, which the
//! TriG and N-Quads/N-Triples codecs write.

use {
    crate::{
        emit::{Object, QuadBatch, Triple},
        writer::Syntax,
    },
    iri_rfc3987::{Iri, IriParseError},
    oxrdf::NamedNodeRef,
    rdf_structural_model::{
        GraphName,
        LanguageTag,
        Literal,
        ModelError,
        Quad,
        Subject,
        Term,
        Triple as StructuralTriple,
    },
};

/// An emitted term that is not valid RDF, so it cannot be written.
#[derive(Debug, thiserror::Error)]
pub enum InvalidTerm {
    #[error("{iri:?} is not an IRI: {source}")]
    Iri { iri: String, source: IriParseError },
    #[error("invalid literal: {0}")]
    Literal(#[from] ModelError),
}

/// A term with a counterpart in the structural model.
trait Structural {
    type Value;

    fn structural(self) -> Result<Self::Value, InvalidTerm>;
}

impl Structural for NamedNodeRef<'_> {
    type Value = Iri<String>;

    fn structural(self) -> Result<Iri<String>, InvalidTerm> {
        Iri::parse_owned(self.as_str().to_owned())
            .map_err(|(source, iri)| InvalidTerm::Iri { iri, source })
    }
}

impl Structural for oxrdf::Literal {
    type Value = Literal;

    fn structural(self) -> Result<Literal, InvalidTerm> {
        Ok(match self.destruct() {
            (text, _, Some(tag)) => {
                Literal::language_tagged(text, LanguageTag::try_new(tag)?)
            },
            (text, Some(datatype), None) => {
                Literal::typed(text, datatype.as_ref().structural()?)?
            },
            (text, None, None) => Literal::string(text),
        })
    }
}

impl Structural for Object {
    type Value = Term;

    fn structural(self) -> Result<Term, InvalidTerm> {
        Ok(match self {
            Self::Static(n) => Term::Iri(n.structural()?),
            Self::Node(n) => Term::Iri(n.as_ref().as_ref().structural()?),
            Self::Literal(l) => Term::Literal(l.structural()?),
        })
    }
}

impl Structural for Triple {
    type Value = StructuralTriple;

    fn structural(self) -> Result<StructuralTriple, InvalidTerm> {
        Ok(StructuralTriple::new(
            Subject::Iri(self.subject.as_ref().as_ref().structural()?),
            self.predicate.as_ref().structural()?,
            self.object.structural()?,
        ))
    }
}

impl QuadBatch {
    /// The quads of a structured batch, one at a time (none for an encoded
    /// batch), in the graph `syntax` can express.
    pub(crate) fn into_structural(
        self,
        syntax: Syntax,
    ) -> Result<impl Iterator<Item = Result<Quad, InvalidTerm>>, InvalidTerm>
    {
        let (graph, triples) = match self {
            Self::Triples { graph, triples } if syntax.keeps_graphs() => {
                let graph = graph.as_ref().as_ref().structural()?;
                (GraphName::Iri(graph), triples)
            },
            Self::Triples { triples, .. } => (GraphName::Default, triples),
            Self::Encoded { .. } => (GraphName::Default, Vec::new()),
        };
        Ok(triples
            .into_iter()
            .map(move |t| Ok(Quad::new(t.structural()?, graph.clone()))))
    }
}

#[cfg(test)]
mod tests {
    use {super::*, oxrdf::NamedNode, std::sync::Arc};

    #[test]
    fn an_invalid_iri_is_an_error() {
        let bad = NamedNodeRef::new_unchecked("http://example.org/a b");
        let error = bad.structural().unwrap_err();
        assert!(matches!(&error, InvalidTerm::Iri { iri, .. }
            if iri == "http://example.org/a b"));
    }

    #[test]
    fn literals_keep_their_text_datatype_and_language() {
        let typed = oxrdf::Literal::new_typed_literal(
            "007",
            crate::vocab::xsd::INTEGER,
        )
        .structural()
        .unwrap();
        assert_eq!(typed.lexical(), "007");
        assert_eq!(
            typed.metadata().datatype().as_str(),
            crate::vocab::xsd::INTEGER.as_str()
        );
        let tagged =
            oxrdf::Literal::new_language_tagged_literal("chat", "fr-CA")
                .unwrap()
                .structural()
                .unwrap();
        assert_eq!(
            tagged,
            Literal::language_tagged(
                "chat",
                LanguageTag::try_new("fr-CA".to_owned()).unwrap()
            )
        );
    }

    #[test]
    fn only_graph_syntaxes_keep_the_graph() {
        let node = |s: &str| Arc::new(NamedNode::new_unchecked(s));
        let quad = |syntax| {
            QuadBatch::Triples {
                graph:   node("urn:x:g"),
                triples: vec![Triple {
                    subject:   node("urn:x:s"),
                    predicate: crate::vocab::rdf::TYPE.into(),
                    object:    crate::vocab::raw::ROW.into(),
                }],
            }
            .into_structural(syntax)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
        };
        assert!(
            matches!(quad(Syntax::TriG).graph(), GraphName::Iri(g)
            if g.as_str() == "urn:x:g")
        );
        assert_eq!(
            quad(Syntax::NTriples).graph(),
            &GraphName::Default
        );
    }
}
