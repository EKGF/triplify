use {
    super::{
        GroupedError,
        iris::{CheckedIri, CheckedLiteral, CheckedObject, CheckedTriple},
        prefixes::prefixes,
    },
    rdf_xml_codec::{
        IriView,
        LiteralView,
        ObjectView,
        RdfXmlEncoder,
        SubjectView,
        TripleView,
    },
    std::num::NonZeroUsize,
};

/// RDF/XML node elements, without the tags of the document.
pub(super) struct RdfXml(RdfXmlEncoder);

impl RdfXml {
    /// An RDF 1.1 encoder. Cells have no maximum size, so neither do the
    /// elements that hold them.
    pub(super) fn new() -> Result<Self, GroupedError> {
        Ok(Self(
            RdfXmlEncoder::new(NonZeroUsize::MAX).with_prefixes(&prefixes()?)?,
        ))
    }

    pub(super) fn prologue() -> Result<Vec<u8>, GroupedError> {
        let mut text = Vec::new();
        Self::new()?.0.encode_start(&mut text);
        Ok(text)
    }

    pub(super) fn epilogue() -> Result<Vec<u8>, GroupedError> {
        let mut text = Vec::new();
        Self::new()?.0.encode_end(&mut text)?;
        Ok(text)
    }

    #[inline]
    pub(super) fn push(
        &mut self,
        triple: CheckedTriple<'_>,
        text: &mut Vec<u8>,
    ) -> Result<(), GroupedError> {
        Ok(self.0.encode_triple(Self::triple(triple)?, text)?)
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
