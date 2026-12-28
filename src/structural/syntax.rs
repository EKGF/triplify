use {
    super::{
        GroupedError,
        Groups,
        json_ld::JsonLd,
        rdf_xml::RdfXml,
        turtle::Turtle,
    },
    crate::{
        emit::{ObjectRef, TripleRef},
        term::NodeRef,
    },
};

/// A syntax that groups statements about one subject.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GroupedSyntax {
    TriG,
    /// The union of all graphs.
    N3,
    /// The union of all graphs.
    RdfXml,
    JsonLd,
}

impl GroupedSyntax {
    /// Whether statements are in the graph they belong to, by its name.
    pub(super) fn names_graphs(self) -> bool {
        match self {
            Self::TriG | Self::JsonLd => true,
            Self::N3 | Self::RdfXml => false,
        }
    }

    /// Whether statements with this predicate can be written.
    pub(crate) fn check_predicate(
        self,
        predicate: NodeRef<'_>,
    ) -> Result<(), GroupedError> {
        let statement = TripleRef {
            subject: predicate,
            predicate,
            object: ObjectRef::Iri(predicate),
        };
        Groups::text_of(self, predicate, [statement]).map(drop)
    }

    /// What the output starts with.
    pub(crate) fn prologue(self) -> Result<Vec<u8>, GroupedError> {
        match self {
            Self::TriG => Turtle::trig_prologue(),
            Self::N3 => Ok(Turtle::n3_prologue()),
            Self::RdfXml => RdfXml::prologue(),
            Self::JsonLd => Ok(JsonLd::OPENING.to_vec()),
        }
    }

    /// What stands between two pieces of text.
    pub(crate) fn separator(self) -> &'static [u8] {
        match self {
            Self::TriG | Self::N3 | Self::RdfXml => b"",
            Self::JsonLd => JsonLd::SEPARATOR,
        }
    }

    /// What the output ends with, also when it holds no statement.
    pub(crate) fn epilogue(self) -> Result<Vec<u8>, GroupedError> {
        match self {
            Self::TriG | Self::N3 => Ok(Vec::new()),
            Self::RdfXml => RdfXml::epilogue(),
            Self::JsonLd => Ok(JsonLd::CLOSING.to_vec()),
        }
    }
}
