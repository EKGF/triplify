use {
    super::{
        GroupedError,
        GroupedSyntax,
        encoder::GroupEncoder,
        iris::CheckedIris,
    },
    crate::{emit::TripleRef, term::NodeRef},
};

/// Complete groups of statements that follow the prologue of their syntax.
pub(crate) struct Groups {
    syntax:  GroupedSyntax,
    iris:    CheckedIris,
    /// Made for the first quad: many files have no mapped graph.
    encoder: Option<GroupEncoder>,
    text:    Vec<u8>,
}

impl Groups {
    pub(crate) fn new(syntax: GroupedSyntax) -> Self {
        Self {
            syntax,
            iris: CheckedIris::new(),
            encoder: None,
            text: Vec::new(),
        }
    }

    /// The quads as text of their own, with full IRIs where the syntax
    /// allows it.
    pub(crate) fn text_of<'a>(
        syntax: GroupedSyntax,
        graph: NodeRef<'a>,
        triples: impl IntoIterator<Item = TripleRef<'a>>,
    ) -> Result<Vec<u8>, GroupedError> {
        let mut groups = Self {
            encoder: Some(GroupEncoder::without_prefixes(syntax)?),
            ..Self::new(syntax)
        };
        for triple in triples {
            groups.push(graph, triple)?;
        }
        groups.take()
    }

    pub(crate) fn syntax(&self) -> GroupedSyntax { self.syntax }

    /// Write the next groups into this memory.
    pub(crate) fn reuse(&mut self, mut memory: Vec<u8>) {
        memory.clear();
        self.text = memory;
    }

    /// The memory that no groups were written into.
    pub(crate) fn unused(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.text)
    }

    pub(crate) fn len(&self) -> usize { self.text.len() }

    pub(crate) fn push(
        &mut self,
        graph: NodeRef<'_>,
        triple: TripleRef<'_>,
    ) -> Result<(), GroupedError> {
        let encoder = match &mut self.encoder {
            Some(encoder) => encoder,
            none => none.insert(GroupEncoder::new(self.syntax)?),
        };
        let graph = if self.syntax.names_graphs() {
            Some(self.iris.iri(graph)?)
        } else {
            None
        };
        let triple = self.iris.triple(triple)?;
        encoder.push(graph, triple, &mut self.text)
    }

    /// The text of the groups since the last call, the last one closed.
    pub(crate) fn take(&mut self) -> Result<Vec<u8>, GroupedError> {
        if let Some(encoder) = &mut self.encoder {
            encoder.finish(&mut self.text)?;
        }
        Ok(std::mem::take(&mut self.text))
    }
}
