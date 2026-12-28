use {
    super::{
        GroupedError,
        iris::{CheckedIri, CheckedLiteral, CheckedObject, CheckedTriple},
        prefixes::scope,
    },
    rdf_jsonld_codec::{
        GraphView,
        IriView,
        JsonLdEncoder,
        LiteralView,
        ObjectView,
        QuadView,
        SubjectView,
        TripleView,
        WriteOptions,
    },
};

/// The items of an expanded JSON-LD document: one JSON array.
pub(super) struct JsonLd(JsonLdEncoder);

impl JsonLd {
    pub(super) const CLOSING: &'static [u8] = JsonLdEncoder::CLOSING.as_bytes();
    pub(super) const OPENING: &'static [u8] = JsonLdEncoder::OPENING.as_bytes();
    pub(super) const SEPARATOR: &'static [u8] =
        JsonLdEncoder::SEPARATOR.as_bytes();

    /// Cells have no maximum size, so neither do the items that hold them.
    /// Literals keep their text: a JSON number would lose it.
    pub(super) fn new() -> Result<Self, GroupedError> {
        let options = WriteOptions {
            scope:            scope()?,
            max_item_bytes:   usize::MAX,
            use_rdf_type:     false,
            use_native_types: false,
            rdf_direction:    None,
        };
        Ok(Self(
            JsonLdEncoder::new(options).grouping_subjects(),
        ))
    }

    #[inline]
    pub(super) fn push(
        &mut self,
        graph: Option<CheckedIri<'_>>,
        triple: CheckedTriple<'_>,
        text: &mut Vec<u8>,
    ) -> Result<(), GroupedError> {
        let graph = graph.map_or(GraphView::Default, |graph| {
            GraphView::Iri(IriView::new_unchecked(graph.as_str()))
        });
        let quad = QuadView::new(Self::triple(triple)?, graph);
        Ok(self.0.encode_quad(quad, text)?)
    }

    pub(super) fn finish(&mut self, text: &mut Vec<u8>) { self.0.finish(text); }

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
