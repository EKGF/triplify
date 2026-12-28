use {
    super::GroupedError,
    iri_namespace::{PrefixLabel, PrefixMap, RedeclarationPolicy},
    iri_rfc3987::Iri,
};

/// The prefixes that TriG, N3 and RDF/XML output declares.
pub(super) const PREFIXES: &[(&str, &str)] = &[
    ("raw", crate::vocab::raw::NS),
    ("rdfs", "http://www.w3.org/2000/01/rdf-schema#"),
    ("xsd", "http://www.w3.org/2001/XMLSchema#"),
    ("prov", "http://www.w3.org/ns/prov#"),
    ("dcat", "http://www.w3.org/ns/dcat#"),
    ("dcterms", "http://purl.org/dc/terms/"),
    ("spdx", "http://spdx.org/rdf/terms#"),
];

pub(super) fn prefixes() -> Result<PrefixMap, GroupedError> {
    let mut prefixes = PrefixMap::new(RedeclarationPolicy::Replace);
    for (label, namespace) in PREFIXES {
        let label = PrefixLabel::try_new((*label).to_owned())?;
        prefixes.declare(label, GroupedError::iri(namespace)?)?;
    }
    Ok(prefixes)
}

/// Triplify mints IRIs only; the scope would name blank nodes.
pub(super) fn scope() -> Result<Iri<String>, GroupedError> {
    GroupedError::iri("urn:triplify:document")
}
