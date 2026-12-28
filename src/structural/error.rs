use {
    iri_rfc3987::{Iri, IriParseError},
    rdf_structural_model::ModelError,
};

/// Why a quad could not be written in a syntax that groups statements.
#[derive(Debug, thiserror::Error)]
pub enum GroupedError {
    #[error("{iri:?} is not an IRI: {source}")]
    Iri { iri: String, source: IriParseError },
    #[error("invalid literal: {0}")]
    Literal(#[from] ModelError),
    #[error(transparent)]
    Turtle(#[from] rdf_turtle_codec::WriteError),
    /// XML 1.0 has no way to write most control characters, and a predicate
    /// has to end in an XML name.
    #[error(
        "{0}; not everything can be written as RDF/XML: use another output \
         format, such as .nq, .trig or .jsonld"
    )]
    RdfXml(#[from] rdf_xml_codec::WriteError),
    #[error(transparent)]
    JsonLd(#[from] rdf_jsonld_codec::EncodeError),
    #[error("cannot declare the prefixes: {0}")]
    Prefix(#[from] iri_namespace::PrefixLabelError),
    #[error("cannot declare the prefixes: {0}")]
    Namespace(#[from] iri_namespace::PrefixMapError),
}

impl GroupedError {
    pub(super) fn iri(iri: &str) -> Result<Iri<String>, Self> {
        let parsed = Iri::parse(iri)
            .map_err(|source| Self::Iri { iri: iri.to_owned(), source })?;
        Ok(parsed.into())
    }
}
