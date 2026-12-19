//! The TOML form of a mapping file, and its validation.

use {
    super::{
        ColumnRule,
        KeyRule,
        Mapping,
        TableRule,
        names::{
            ColumnSelector,
            LogicalSourceId,
            Namespace,
            PredicateName,
            Prefix,
            ResourceScope,
            SheetName,
            TableId,
        },
        prefix::PrefixSet,
    },
    crate::iri::MappingIris,
    serde::Deserialize,
    std::{collections::HashSet, sync::Arc},
};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct MappingFile {
    source:    LogicalSourceId,
    namespace: Option<Namespace>,
    #[serde(default)]
    table:     Vec<Table>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Table {
    id:     TableId,
    file:   String,
    sheet:  Option<SheetName>,
    key:    Option<Key>,
    #[serde(default)]
    strip:  Vec<Strip>,
    #[serde(default)]
    column: Vec<Column>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Key {
    column:    ColumnSelector,
    /// Mint from the prefix-stripped key text instead of the captured one.
    #[serde(default)]
    normalize: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Strip {
    column:   ColumnSelector,
    prefixes: Vec<Prefix>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Column {
    column:    ColumnSelector,
    predicate: Option<PredicateName>,
    #[serde(default)]
    resource:  bool,
    scope:     Option<ResourceScope>,
}

impl MappingFile {
    pub(super) fn parse(text: &str) -> anyhow::Result<Self> {
        Ok(toml::from_str(text)?)
    }

    pub(super) fn validate(self) -> anyhow::Result<Mapping> {
        anyhow::ensure!(!self.table.is_empty(), "no [[table]] rules");
        let mut ids = HashSet::new();
        let mut tables = Vec::with_capacity(self.table.len());
        for t in self.table {
            anyhow::ensure!(
                ids.insert(t.id.clone()),
                "table id {} is used twice",
                t.id
            );
            tables.push(Arc::new(t.validate(self.namespace.as_ref())?));
        }
        Ok(Mapping {
            iris:   MappingIris::new(self.source.as_str()),
            tables: tables.into(),
            ns:     self.namespace,
            every:  None,
        })
    }
}

impl Table {
    fn validate(self, ns: Option<&Namespace>) -> anyhow::Result<TableRule> {
        let id = &self.id;
        let file = globset::Glob::new(&self.file)
            .map_err(|e| anyhow::anyhow!("table {id}: file: {e}"))?
            .compile_matcher();
        anyhow::ensure!(
            self.key.is_some() ||
                !self.strip.is_empty() ||
                !self.column.is_empty(),
            "table {id} has no key, strip or column rules"
        );
        anyhow::ensure!(
            self.column.is_empty() || ns.is_some(),
            "table {id} maps columns, so the mapping needs a `namespace`"
        );
        let mut strips = Vec::with_capacity(self.strip.len());
        for s in self.strip {
            anyhow::ensure!(
                !s.prefixes.is_empty(),
                "table {id}: strip rule for {} has no prefixes",
                s.column
            );
            strips.push((s.column, PrefixSet::new(s.prefixes)));
        }
        let mut columns = Vec::with_capacity(self.column.len());
        for c in self.column {
            anyhow::ensure!(
                c.scope.is_none() || c.resource,
                "table {id}: {} has a scope but no `resource = true`",
                c.column
            );
            columns.push(ColumnRule {
                column:    c.column,
                predicate: c.predicate,
                resource:  c.resource.then_some(c.scope),
            });
        }
        Ok(TableRule {
            id: self.id,
            file,
            sheet: self.sheet,
            key: self.key.map(|k| {
                KeyRule { column: k.column, normalize: k.normalize }
            }),
            strips,
            columns,
            ns: ns.cloned(),
        })
    }
}
