use super::{
    GroupedError,
    GroupedSyntax,
    iris::{CheckedIri, CheckedTriple},
    json_ld::JsonLd,
    rdf_xml::RdfXml,
    turtle::Turtle,
};

/// The encoder of a [`GroupedSyntax`].
pub(super) enum GroupEncoder {
    Turtle(Box<Turtle>),
    RdfXml(Box<RdfXml>),
    JsonLd(Box<JsonLd>),
}

impl GroupEncoder {
    /// An encoder of text that follows the prologue.
    pub(super) fn new(syntax: GroupedSyntax) -> Result<Self, GroupedError> {
        Ok(match syntax {
            GroupedSyntax::TriG | GroupedSyntax::N3 => {
                Self::Turtle(Box::new(Turtle::with_prefixes()?))
            },
            GroupedSyntax::RdfXml => Self::RdfXml(Box::new(RdfXml::new()?)),
            GroupedSyntax::JsonLd => Self::JsonLd(Box::new(JsonLd::new()?)),
        })
    }

    /// The same, but it uses prefixes only if the syntax gives no choice: an
    /// XML element needs one.
    pub(super) fn without_prefixes(
        syntax: GroupedSyntax,
    ) -> Result<Self, GroupedError> {
        match syntax {
            GroupedSyntax::TriG | GroupedSyntax::N3 => {
                Ok(Self::Turtle(
                    Box::new(Turtle::without_prefixes()?),
                ))
            },
            GroupedSyntax::RdfXml | GroupedSyntax::JsonLd => Self::new(syntax),
        }
    }

    /// Append a statement to `text`; `graph` is there if the syntax names
    /// graphs.
    #[inline]
    pub(super) fn push(
        &mut self,
        graph: Option<CheckedIri<'_>>,
        triple: CheckedTriple<'_>,
        text: &mut Vec<u8>,
    ) -> Result<(), GroupedError> {
        match self {
            Self::Turtle(turtle) => turtle.push(graph, triple, text),
            Self::RdfXml(xml) => xml.push(triple, text),
            Self::JsonLd(json) => json.push(graph, triple, text),
        }
    }

    /// Close what is open.
    pub(super) fn finish(
        &mut self,
        text: &mut Vec<u8>,
    ) -> Result<(), GroupedError> {
        match self {
            Self::Turtle(turtle) => turtle.finish(text),
            Self::RdfXml(xml) => xml.finish(text),
            Self::JsonLd(json) => {
                json.finish(text);
                Ok(())
            },
        }
    }
}
