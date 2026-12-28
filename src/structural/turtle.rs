use {
    super::{
        GroupedError,
        iris::{CheckedIri, CheckedLiteral, CheckedObject, CheckedTriple},
        prefixes::{PREFIXES, prefixes, scope},
    },
    iri_namespace::{PrefixLabel, PrefixSyntax},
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
        WriterLimits,
    },
    std::num::NonZeroUsize,
};

/// TriG graph blocks, or for N3 the statements without their graph.
pub(super) struct Turtle(TurtleEncoder);

impl Turtle {
    /// An RDF 1.1 encoder of text without prefixes. Cells have no maximum
    /// size, so neither do the statements that hold them.
    pub(super) fn without_prefixes() -> Result<Self, GroupedError> {
        Ok(Self(TurtleEncoder::new(
            scope()?,
            RdfVersion::V11,
            WriterLimits {
                item_bytes: NonZeroUsize::MAX,
                prefixes:   PREFIXES.len(),
            },
        )))
    }

    /// An encoder of text that uses the prefixes of the prologue.
    pub(super) fn with_prefixes() -> Result<Self, GroupedError> {
        let Self(encoder) = Self::without_prefixes()?;
        Ok(Self(encoder.with_declared_prefixes(&prefixes()?)))
    }

    pub(super) fn trig_prologue() -> Result<Vec<u8>, GroupedError> {
        let mut text = Vec::new();
        let Self(mut encoder) = Self::without_prefixes()?;
        for (label, namespace) in PREFIXES {
            let label = PrefixLabel::try_new(*label)?;
            let namespace = GroupedError::iri(namespace)?;
            encoder.encode_prefix(&label, &namespace, &mut text)?;
        }
        Ok(text)
    }

    /// Not every N3 reader knows `PREFIX`, so N3 gets `@prefix`.
    pub(super) fn n3_prologue() -> Vec<u8> {
        let mut text = Vec::new();
        for (label, namespace) in PREFIXES {
            let line =
                PrefixSyntax::Turtle.format_declaration(label, namespace);
            text.extend_from_slice(line.as_bytes());
            text.push(b'\n');
        }
        text
    }

    #[inline]
    pub(super) fn push(
        &mut self,
        graph: Option<CheckedIri<'_>>,
        triple: CheckedTriple<'_>,
        text: &mut Vec<u8>,
    ) -> Result<(), GroupedError> {
        let triple = Self::triple(triple)?;
        match graph {
            Some(graph) => {
                let graph =
                    GraphView::Iri(IriView::new_unchecked(graph.as_str()));
                let quad = QuadView::new(triple, graph);
                self.0.encode_dataset_item(quad, text)?;
            },
            None => self.0.encode_triple(triple, text)?,
        }
        Ok(())
    }

    pub(super) fn finish(
        &mut self,
        text: &mut Vec<u8>,
    ) -> Result<(), GroupedError> {
        Ok(self.0.finish(text)?)
    }

    #[inline]
    fn triple(t: CheckedTriple<'_>) -> Result<TripleView<'_>, GroupedError> {
        fn iri(iri: CheckedIri<'_>) -> IriView<'_> {
            IriView::new_unchecked(iri.as_str())
        }
        Ok(TripleView::new(
            SubjectView::Iri(iri(t.subject)),
            iri(t.predicate),
            match t.object {
                CheckedObject::Iri(object) => ObjectView::Iri(iri(object)),
                CheckedObject::Literal(CheckedLiteral::String(lexical)) => {
                    ObjectView::Literal(LiteralView::string(lexical))
                },
                CheckedObject::Literal(CheckedLiteral::Typed {
                    lexical,
                    datatype,
                }) => {
                    ObjectView::Literal(LiteralView::typed(
                        lexical,
                        iri(datatype),
                    )?)
                },
            },
        ))
    }
}
