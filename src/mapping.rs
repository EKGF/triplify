//! Opt-in capture configuration (`--mapping <FILE>`): keyed row IRIs,
//! prefix stripping and a mapped graph of header-derived predicates.
//!
//! Without a mapping file triplify captures exactly as before. A mapping
//! file only ever *adds* to the raw capture: rows get a key-derived IRI
//! (and `raw:rowKey`) instead of a positional one, text values get a
//! `raw:normalizedValue` beside their captured `raw:literalValue`, and a
//! separate named graph receives typed triples about each row.
//!
//! ```toml
//! source = "crm"                         # stable logical source identity
//! namespace = "https://example.org/crm/" # of mapped predicates
//!
//! [[table]]
//! id = "customers"             # stable table identity within the source
//! file = "customers*.xlsx"     # glob on the file name
//! sheet = "Customers"          # optional: one worksheet
//! key = { column = "Customer ID" }
//!
//! [[table.strip]]
//! column = "Region"
//! prefixes = ["Company/", "Company/Europe/"]
//!
//! [[table.column]]
//! column = "Name"              # header text, or a one-based position
//!
//! [[table.column]]
//! column = "Region"
//! resource = true              # also mint a linked resource
//! ```

mod config;
mod ledger;
mod names;
mod prefix;

use {
    crate::{
        emit::CellValue,
        iri::{ColumnNumber, MappingIris, RowNumber, ViewNumber},
        spill::SpillError,
        term::Node,
    },
    std::{
        collections::{BTreeMap, HashMap, HashSet},
        fmt,
        path::Path,
        sync::Arc,
    },
};
pub use {
    ledger::{DuplicateKey, KeyLedger},
    names::{
        ColumnSelector,
        HeaderText,
        LogicalSourceId,
        Namespace,
        PredicateName,
        ResourceScope,
        SheetName,
        TableId,
    },
    prefix::PrefixSet,
};

/// How large a `--mapping` file may be.
const MAX_FILE_BYTES: usize = 16 << 20;

/// A parsed, validated mapping file.
#[derive(Debug, Clone)]
pub struct Mapping {
    iris:   MappingIris,
    tables: Arc<[Arc<TableRule>]>,
    /// The file's own `namespace`.
    ns:     Option<Namespace>,
    /// Map the columns no rule maps too, to predicates in this namespace
    /// (`--all-columns`).
    every:  Option<Namespace>,
}

/// How to treat the views of one file.
#[derive(Debug)]
pub struct TableRule {
    id:      TableId,
    file:    globset::GlobMatcher,
    sheet:   Option<SheetName>,
    key:     Option<KeyRule>,
    strips:  Vec<(ColumnSelector, PrefixSet)>,
    columns: Vec<ColumnRule>,
    ns:      Option<Namespace>,
}

#[derive(Debug, Clone)]
struct KeyRule {
    column:    ColumnSelector,
    normalize: bool,
}

#[derive(Debug, Clone)]
struct ColumnRule {
    column:    ColumnSelector,
    predicate: Option<PredicateName>,
    resource:  Option<Option<ResourceScope>>,
}

impl TableRule {
    /// The rule of a view that no `[[table]]` applies to, when every column
    /// is mapped anyway.
    fn blank() -> Self {
        Self {
            id:      TableId::try_from("all-columns".to_owned())
                .expect("not empty"),
            file:    globset::Glob::new("*")
                .expect("a valid glob")
                .compile_matcher(),
            sheet:   None,
            key:     None,
            strips:  Vec::new(),
            columns: Vec::new(),
            ns:      None,
        }
    }
}

impl Mapping {
    /// Map every column, without a mapping file.
    pub fn all_columns(namespace: Namespace) -> Self {
        Self {
            // Only key and resource rules mint from the source's identity.
            iris:   MappingIris::new("all-columns"),
            tables: Arc::from([]),
            ns:     None,
            every:  Some(namespace),
        }
    }

    /// Map the columns this file has no rule for too, to predicates in
    /// `namespace`, or else in the file's own.
    pub fn with_all_columns(
        mut self,
        namespace: Option<Namespace>,
    ) -> anyhow::Result<Self> {
        let Some(ns) = namespace.or_else(|| self.ns.clone()) else {
            anyhow::bail!(
                "mapping every column needs a namespace for the predicates"
            );
        };
        self.every = Some(ns);
        Ok(self)
    }

    pub async fn from_file(path: &Path) -> anyhow::Result<Self> {
        let text = async_fs_io::read_string_bounded(path, MAX_FILE_BYTES)
            .await
            .map_err(|e| {
                anyhow::anyhow!("cannot read mapping {}: {e}", path.display())
            })?;
        Self::parse(&text)
            .map_err(|e| anyhow::anyhow!("mapping {}: {e:#}", path.display()))
    }

    pub fn parse(text: &str) -> anyhow::Result<Self> {
        config::MappingFile::parse(text)?.validate()
    }

    /// The predicates that the file names itself. Those of other columns
    /// follow from headers.
    pub fn predicates(&self) -> impl Iterator<Item = Node> {
        self.tables.iter().flat_map(|table| {
            let names =
                table.columns.iter().filter_map(|c| c.predicate.as_ref());
            let ns = table.ns.as_ref();
            names.filter_map(move |name| Some(ns?.predicate(name)))
        })
    }

    /// The rules that apply to a source file named `file_name`.
    pub fn for_source(
        &self,
        file_name: &str,
        display: String,
    ) -> SourceMapping {
        let tables = self
            .tables
            .iter()
            .filter(|t| t.file.is_match(file_name))
            .map(|t| (Arc::clone(t), false))
            .collect();
        SourceMapping {
            iris: self.iris.clone(),
            display: Arc::from(display),
            tables,
            every: self.every.clone(),
        }
    }
}

/// The rules of a mapping that match one source.
#[derive(Debug)]
pub struct SourceMapping {
    iris:    MappingIris,
    display: Arc<str>,
    /// Each rule, and whether a view matched it.
    tables:  Vec<(Arc<TableRule>, bool)>,
    /// The namespace of every other column's predicate.
    every:   Option<Namespace>,
}

impl SourceMapping {
    /// Whether nothing applies to this source.
    pub fn is_empty(&self) -> bool {
        self.tables.is_empty() && self.every.is_none()
    }

    /// The rule for a view, if any. Two rules for one view are ambiguous.
    pub fn view(
        &mut self,
        number: ViewNumber,
        label: Option<&str>,
    ) -> anyhow::Result<Option<ViewMapping>> {
        let place = Place {
            source: Arc::clone(&self.display),
            sheet:  label.map(Arc::from),
        };
        let matching: Vec<usize> = self
            .tables
            .iter()
            .enumerate()
            .filter(|(_, (t, _))| {
                match &t.sheet {
                    None => true,
                    Some(s) => label == Some(s.as_str()),
                }
            })
            .map(|(i, _)| i)
            .collect();
        let rule = match matching.as_slice() {
            [] if self.every.is_none() => return Ok(None),
            [] => Arc::new(TableRule::blank()),
            [i] => {
                self.tables[*i].1 = true;
                Arc::clone(&self.tables[*i].0)
            },
            many => {
                let ids: Vec<String> = many
                    .iter()
                    .map(|i| self.tables[*i].0.id.to_string())
                    .collect();
                anyhow::bail!(
                    "{place}: several mapping tables apply: {}",
                    ids.join(", ")
                );
            },
        };
        let scope = match label {
            Some(l) => ViewScope::Sheet(Arc::from(l)),
            None => ViewScope::Number(number),
        };
        Ok(Some(ViewMapping {
            rule,
            place,
            iris: self.iris.clone(),
            scope,
            every: self.every.clone(),
            columns: None,
            ledger: KeyLedger::default(),
            labelled: HashSet::new(),
        }))
    }

    /// Fail if a rule naming a worksheet matched this file but no view.
    pub fn finish(&self) -> anyhow::Result<()> {
        for (t, used) in &self.tables {
            if let (false, Some(sheet)) = (used, &t.sheet) {
                anyhow::bail!(
                    "{}: mapping table {} names sheet {:?}, which it does not \
                     have",
                    self.display,
                    t.id,
                    sheet.as_str()
                );
            }
        }
        Ok(())
    }
}

/// Where in a source something is, for error messages.
#[derive(Debug, Clone)]
pub struct Place {
    source: Arc<str>,
    sheet:  Option<Arc<str>>,
}

impl fmt::Display for Place {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.sheet {
            Some(s) => write!(f, "{}, sheet {s:?}", self.source),
            None => write!(f, "{}", self.source),
        }
    }
}

/// How a view is identified in keyed IRIs: by its sheet name, or by its
/// number when it has none (a CSV body).
#[derive(Debug, Clone)]
enum ViewScope {
    Sheet(Arc<str>),
    Number(ViewNumber),
}

/// A row key: the key cell's text, exactly (leading zeros and all).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowKey(String);

impl RowKey {
    pub fn as_str(&self) -> &str { &self.0 }
}

/// One mapped column of a view, resolved against its header.
#[derive(Debug)]
pub struct MappedColumn {
    pub predicate: Node,
    /// The scope of minted resources, for columns that mint them.
    pub resource:  Option<ResourceScope>,
}

/// Rules resolved against a view's columns.
#[derive(Debug)]
struct Columns {
    key:    Option<(ColumnNumber, bool)>,
    strips: HashMap<ColumnNumber, PrefixSet>,
    mapped: BTreeMap<ColumnNumber, MappedColumn>,
    /// The names of the predicates in `mapped`.
    taken:  HashSet<PredicateName>,
}

/// Above this many distinct resources per view, `rdfs:label`s may be
/// emitted more than once (harmless duplicates) to bound memory.
const LABELLED: usize = 100_000;

/// The mapping rule of one view, resolved once its header is known.
#[derive(Debug)]
pub struct ViewMapping {
    rule:     Arc<TableRule>,
    place:    Place,
    iris:     MappingIris,
    scope:    ViewScope,
    every:    Option<Namespace>,
    columns:  Option<Columns>,
    ledger:   KeyLedger,
    labelled: HashSet<Node>,
}

impl ViewMapping {
    pub fn is_resolved(&self) -> bool { self.columns.is_some() }

    /// Resolve column selectors against the header (empty without one).
    pub fn resolve(
        &mut self,
        headers: &BTreeMap<ColumnNumber, String>,
    ) -> anyhow::Result<()> {
        let place = &self.place;
        let find = |sel: &ColumnSelector| -> anyhow::Result<ColumnNumber> {
            match sel {
                ColumnSelector::Position(p) => Ok(p.column()),
                ColumnSelector::Header(h) => {
                    let hits: Vec<ColumnNumber> = headers
                        .iter()
                        .filter(|(_, text)| text.as_str() == h.as_str())
                        .map(|(c, _)| *c)
                        .collect();
                    match hits.as_slice() {
                        [c] => Ok(*c),
                        [] => {
                            anyhow::bail!(
                                "{place}: no column has header {:?}",
                                h.as_str()
                            )
                        },
                        many => {
                            let at: Vec<String> =
                                many.iter().map(|c| c.0.to_string()).collect();
                            anyhow::bail!(
                                "{place}: header {:?} is ambiguous: columns {}",
                                h.as_str(),
                                at.join(", ")
                            )
                        },
                    }
                },
            }
        };
        let rule = &self.rule;
        let key = match &rule.key {
            Some(k) => Some((find(&k.column)?, k.normalize)),
            None => None,
        };
        let mut strips = HashMap::new();
        for (sel, prefixes) in &rule.strips {
            let c = find(sel)?;
            anyhow::ensure!(
                strips.insert(c, prefixes.clone()).is_none(),
                "{place}: several strip rules select column {}",
                c.0
            );
        }
        let mut mapped = BTreeMap::new();
        let mut names: HashMap<PredicateName, String> = HashMap::new();
        for col in &rule.columns {
            let c = find(&col.column)?;
            let header = headers.get(&c).map(String::as_str);
            let shown = match header {
                Some(h) => format!("{h:?} (column {})", c.0),
                None => format!("column {}", c.0),
            };
            let name = match (&col.predicate, header) {
                (Some(p), _) => p.clone(),
                (None, Some(h)) => {
                    PredicateName::from_header(h).ok_or_else(|| {
                        anyhow::anyhow!(
                            "{place}: header {h:?} gives no predicate name; \
                             set `predicate` for it"
                        )
                    })?
                },
                (None, None) => {
                    anyhow::bail!(
                        "{place}: column {} has no header; set `predicate` \
                         for it",
                        c.0
                    )
                },
            };
            if let Some(other) = names.get(&name) {
                anyhow::bail!(
                    "{place}: headers {other} and {shown} both map to \
                     predicate {name}"
                );
            }
            names.insert(name.clone(), shown.clone());
            let ns = rule
                .ns
                .as_ref()
                .expect("validated: columns require a namespace");
            let previous = mapped.insert(c, MappedColumn {
                predicate: ns.predicate(&name),
                resource:  col
                    .resource
                    .as_ref()
                    .map(|s| s.clone().unwrap_or_else(|| name.scope())),
            });
            anyhow::ensure!(
                previous.is_none(),
                "{place}: several column rules select {shown}"
            );
        }
        if let Some((c, true)) = key {
            anyhow::ensure!(
                strips.contains_key(&c),
                "{place}: key column {} is normalized but has no strip rule",
                c.0
            );
        }
        let taken = names.into_keys().collect();
        self.columns = Some(Columns { key, strips, mapped, taken });
        Ok(())
    }

    /// The predicate of a declared column, once resolved: the one its rule
    /// gives it, or with `--all-columns` one named after its header. Call
    /// it in column order: a name belongs to the first column that has it.
    pub fn predicate(
        &mut self,
        column: ColumnNumber,
        header: Option<&str>,
    ) -> Option<Node> {
        let columns = self
            .columns
            .as_mut()
            .expect("resolve() runs before predicate()");
        if let Some(mapped) = columns.mapped.get(&column) {
            return Some(mapped.predicate.clone());
        }
        let ns = self.every.as_ref()?;
        let name = header
            .and_then(PredicateName::from_header)
            .filter(|n| !columns.taken.contains(n))
            .unwrap_or_else(|| {
                PredicateName::of_position(column, &columns.taken)
            });
        let predicate: Node = ns.predicate(&name);
        columns.taken.insert(name);
        columns.mapped.insert(column, MappedColumn {
            predicate: predicate.clone(),
            resource:  None,
        });
        Some(predicate)
    }

    fn columns(&self) -> &Columns {
        self.columns
            .as_ref()
            .expect("resolve() runs before the first row")
    }

    /// The normalized text of a cell, when a strip rule applies and a
    /// prefix matches. Only text is ever normalized.
    pub fn normalize<'c>(
        &self,
        column: ColumnNumber,
        cell: &'c CellValue,
    ) -> Option<&'c str> {
        let CellValue::Text(text) = cell else {
            return None
        };
        self.columns().strips.get(&column)?.strip(text)
    }

    /// The key of a row, from its cells; `None` without a key rule.
    /// `physical` is the 1-based row in the source, for messages.
    pub fn row_key(
        &mut self,
        row: RowNumber,
        physical: u64,
        cells: &[(ColumnNumber, &CellValue)],
    ) -> anyhow::Result<Option<(RowKey, Node)>> {
        let Some((column, normalize)) = self.columns().key else {
            return Ok(None);
        };
        let place = &self.place;
        let at = format!(
            "{place}, row {physical} (viewRowNumber {})",
            row.0
        );
        let cell = cells
            .iter()
            .find(|(c, _)| *c == column)
            .map(|(_, cell)| *cell)
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "{at}: key column {} is blank or missing",
                    column.0
                )
            })?;
        let text = match cell {
            CellValue::Text(t) if normalize => {
                self.normalize(column, cell).unwrap_or(t).to_owned()
            },
            CellValue::Null { .. } => String::new(),
            other => {
                other
                    .literal()
                    .map(|l| l.lexical().to_owned())
                    .unwrap_or_default()
            },
        };
        anyhow::ensure!(
            !text.trim().is_empty(),
            "{at}: key column {} is blank",
            column.0
        );
        if let Err(dup) = self.ledger.insert(&text, row) {
            anyhow::bail!("{}", self.duplicate(&dup));
        }
        let node = self.keyed_row(&text);
        Ok(Some((RowKey(text), node)))
    }

    fn keyed_row(&self, key: &str) -> Node {
        let view = match &self.scope {
            ViewScope::Sheet(s) => ("sheet", s.to_string()),
            ViewScope::Number(n) => ("view", n.0.to_string()),
        };
        self.iris.keyed_row(self.rule.id.as_str(), view, key)
    }

    fn duplicate(&self, dup: &DuplicateKey) -> String {
        let key = dup
            .key
            .as_ref()
            .map(|k| format!(" {k:?}"))
            .unwrap_or_default();
        format!(
            "{}: duplicate key{key} at viewRowNumber {} and {}",
            self.place, dup.first.0, dup.again.0
        )
    }

    /// The mapped column at `column`, if any.
    pub fn mapped(&self, column: ColumnNumber) -> Option<&MappedColumn> {
        self.columns().mapped.get(&column)
    }

    /// The IRI of the resource for `text` in `scope`, and whether it is
    /// new in this view (so it needs its label).
    pub fn resource(
        &mut self,
        scope: &ResourceScope,
        text: &str,
    ) -> (Node, bool) {
        let node: Node = self.iris.resource(scope.as_str(), text);
        if self.labelled.len() >= LABELLED {
            self.labelled.clear();
        }
        let new = self.labelled.insert(node.clone());
        (node, new)
    }

    /// Whether [`Self::store`] has keys to spill.
    pub fn is_full(&self) -> bool { self.ledger.is_full() }

    /// Spill the keys in memory if there are enough.
    pub async fn store(&mut self) -> Result<(), SpillError> {
        self.ledger.store().await
    }

    /// Check keys across spilled runs, at the end of the view.
    pub async fn finish(&mut self) -> anyhow::Result<()> {
        let ledger = std::mem::take(&mut self.ledger);
        if let Err(dup) = ledger.finish().await? {
            anyhow::bail!("{}", self.duplicate(&dup));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
