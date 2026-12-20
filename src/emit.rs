//! Turns physical table structure into EKGF Raw quads.
//!
//! Readers only report *what they saw* (views, header cells, data cells) to a
//! [`ViewEmitter`]; this module alone decides how that becomes RDF.

use {
    crate::{
        encode::EncodedLines,
        iri::{ColumnNumber, RowNumber, SourceIris, ViewIris, ViewNumber},
        mapping::{SourceMapping, ViewMapping},
        null::NullMarkers,
        profile::{ColumnProfile, ColumnProfiler},
        row_digest::RowDigester,
        spill,
        suggest::{ColumnSuggester, Suggestion, spool::Spool},
        temporal::{UtcDateTime, XsdLexical},
        vocab::{prov, raw, rdf, rdfs, xsd},
    },
    anyhow::Context as _,
    oxrdf::{
        GraphNameRef,
        Literal,
        NamedNode,
        NamedNodeRef,
        Quad,
        QuadRef,
        TermRef,
    },
    std::{
        collections::{BTreeMap, HashSet},
        sync::Arc,
    },
};

/// A shared IRI: cloning it is a reference-count bump, not an allocation.
pub type Node = Arc<NamedNode>;

/// The object of an emitted triple.
#[derive(Debug, Clone, PartialEq)]
pub enum Object {
    /// A vocabulary term; costs nothing to emit.
    Static(NamedNodeRef<'static>),
    Node(Node),
    Literal(Literal),
}

impl Object {
    fn as_ref(&self) -> TermRef<'_> {
        match self {
            Self::Static(n) => (*n).into(),
            Self::Node(n) => n.as_ref().as_ref().into(),
            Self::Literal(l) => l.as_ref().into(),
        }
    }
}

impl From<NamedNodeRef<'static>> for Object {
    fn from(n: NamedNodeRef<'static>) -> Self { Self::Static(n) }
}

impl From<NamedNode> for Object {
    fn from(n: NamedNode) -> Self { Self::Node(Arc::new(n)) }
}

impl From<Node> for Object {
    fn from(n: Node) -> Self { Self::Node(n) }
}

impl From<&Node> for Object {
    fn from(n: &Node) -> Self { Self::Node(Arc::clone(n)) }
}

impl From<Literal> for Object {
    fn from(l: Literal) -> Self { Self::Literal(l) }
}

/// The predicate of an emitted triple.
#[derive(Debug, Clone, PartialEq)]
pub enum Predicate {
    /// A vocabulary term; costs nothing to emit.
    Static(NamedNodeRef<'static>),
    /// A configured predicate (`--mapping`).
    Node(Node),
}

impl Predicate {
    pub fn as_ref(&self) -> NamedNodeRef<'_> {
        match self {
            Self::Static(n) => *n,
            Self::Node(n) => n.as_ref().as_ref(),
        }
    }
}

impl From<NamedNodeRef<'static>> for Predicate {
    fn from(n: NamedNodeRef<'static>) -> Self { Self::Static(n) }
}

impl From<&Node> for Predicate {
    fn from(n: &Node) -> Self { Self::Node(Arc::clone(n)) }
}

/// One emitted triple; its graph is the batch's.
#[derive(Debug, Clone, PartialEq)]
pub struct Triple {
    pub subject:   Node,
    pub predicate: Predicate,
    pub object:    Object,
}

/// How a batch travels to the writer.
#[derive(Debug)]
pub enum QuadBatch {
    /// Structured triples of one graph, for TriG output.
    Triples { graph: Node, triples: Vec<Triple> },
    /// N-Quads or N-Triples lines, already encoded by the producer so that
    /// serialization runs in parallel across sources.
    Encoded(EncodedLines),
}

impl QuadBatch {
    pub fn quad_count(&self) -> u64 {
        match self {
            Self::Triples { triples, .. } => triples.len() as u64,
            Self::Encoded(lines) => lines.quads(),
        }
    }

    /// Owned quads of a structured batch (empty for encoded batches).
    pub fn into_quads(self, keep_graph: bool) -> impl Iterator<Item = Quad> {
        let (graph, triples) = match self {
            Self::Triples { graph, triples } => (Some(graph), triples),
            Self::Encoded(_) => (None, Vec::new()),
        };
        triples.into_iter().map(move |t| {
            let g = graph.as_deref().filter(|_| keep_graph);
            quad_ref(&t, g).into_owned()
        })
    }
}

fn quad_ref<'a>(t: &'a Triple, graph: Option<&'a NamedNode>) -> QuadRef<'a> {
    QuadRef::new(
        t.subject.as_ref().as_ref(),
        t.predicate.as_ref(),
        t.object.as_ref(),
        graph.map_or(GraphNameRef::DefaultGraph, |g| g.as_ref().into()),
    )
}

pub type QuadSender = flume::Sender<QuadBatch>;

const BATCH_SIZE: usize = 8 * 1024;

#[derive(Debug, thiserror::Error)]
#[error("quad writer has shut down")]
pub struct WriterGone;

/// A cell exactly as the source format typed it. Formats without types
/// (CSV) only ever produce [`CellValue::Text`]; we never infer a type.
#[derive(Debug, Clone, PartialEq)]
pub enum CellValue {
    Text(String),
    Integer(i64),
    Double(f64),
    Boolean(bool),
    /// ISO 8601 date-time without zone, as stored by the source.
    DateTime(jiff::civil::DateTime),
    /// ISO 8601 duration lexical form.
    Duration(String),
    /// A calendar date, as typed by the source (Parquet `DATE`).
    Date(jiff::civil::Date),
    /// An instant, from a source type with a timezone (normalised to UTC).
    DateTimeUtc(UtcDateTime),
    /// An exact decimal in `xsd:decimal` lexical form.
    Decimal(String),
    /// A time of day without zone.
    Time(jiff::civil::Time),
    /// Raw bytes, emitted as `xsd:hexBinary`.
    Binary(Vec<u8>),
    /// The source explicitly reported "no value" (e.g. `#N/A`), with its text.
    Null {
        source_text: Option<String>,
    },
    /// An ordered list of values (`raw:ListValue`).
    List(Vec<CellValue>),
    /// Named fields (`raw:StructValue`), in source order.
    Struct(Vec<(String, CellValue)>),
    /// Entries keyed by a scalar (`raw:MapValue`), in source order.
    Map(Vec<(CellValue, CellValue)>),
}

impl CellValue {
    /// The `raw:` class of a value holding this cell.
    pub(crate) fn class(&self) -> NamedNodeRef<'static> {
        match self {
            Self::Null { .. } => raw::NULL_VALUE,
            Self::List(_) => raw::LIST_VALUE,
            Self::Struct(_) => raw::STRUCT_VALUE,
            Self::Map(_) => raw::MAP_VALUE,
            _ => raw::VALUE,
        }
    }

    pub(crate) fn is_composite(&self) -> bool {
        matches!(
            self,
            Self::List(_) | Self::Struct(_) | Self::Map(_)
        )
    }

    /// The members of a composite value, each a value of the same row and
    /// column that `raw:isMemberOf` it, recursively.
    fn emit_members(
        &self,
        nulls: &NullMarkers,
        name: &crate::iri::ValueName,
        node: &Node,
        row: &Node,
        column: &Node,
        out: &mut GraphEmitter,
    ) {
        let members: Vec<(
            crate::iri::ValueName,
            Literal,
            NamedNodeRef<'static>,
            &CellValue,
        )> = match self {
            Self::List(items) => {
                items
                    .iter()
                    .enumerate()
                    .map(|(i, v)| {
                        let index = Literal::new_typed_literal(
                            i.to_string(),
                            xsd::NON_NEGATIVE_INTEGER,
                        );
                        (name.member_index(i), index, raw::MEMBER_INDEX, v)
                    })
                    .collect()
            },
            Self::Struct(fields) => {
                fields
                    .iter()
                    .map(|(k, v)| {
                        (
                            name.member_key(k),
                            Literal::new_simple_literal(k),
                            raw::MEMBER_KEY,
                            v,
                        )
                    })
                    .collect()
            },
            Self::Map(entries) => {
                entries
                    .iter()
                    .filter_map(|(k, v)| {
                        let key = k.literal()?;
                        Some((
                            name.member_key(key.value()),
                            key,
                            raw::MEMBER_KEY,
                            v,
                        ))
                    })
                    .collect()
            },
            _ => return,
        };
        for (member_name, position, position_property, value) in members {
            // A null member is absent too; the others keep their source
            // positions, so a list's indexes still match the source.
            if nulls.drops(value) {
                continue;
            }
            let member: Node = Arc::new(member_name.iri());
            out.quad(member.clone(), rdf::TYPE, value.class());
            out.quad(member.clone(), raw::IS_MEMBER_OF, node);
            out.quad(member.clone(), position_property, position);
            out.quad(member.clone(), raw::VALUE_OF, row);
            out.quad(member.clone(), raw::FOR_COLUMN, column);
            if let Some(lit) = value.literal() {
                out.quad(member.clone(), raw::LITERAL_VALUE, lit);
            }
            value.emit_members(nulls, &member_name, &member, row, column, out);
        }
    }

    pub(crate) fn literal(&self) -> Option<Literal> {
        Some(match self {
            Self::Text(s) => Literal::new_simple_literal(s),
            Self::Integer(i) => Literal::from(*i),
            Self::Double(d) => Literal::from(*d),
            Self::Boolean(b) => Literal::from(*b),
            Self::DateTime(dt) => {
                Literal::new_typed_literal(dt.xsd_lexical(), xsd::DATE_TIME)
            },
            Self::Duration(d) => Literal::new_typed_literal(d, xsd::DURATION),
            Self::Date(d) => {
                Literal::new_typed_literal(d.xsd_lexical(), xsd::DATE)
            },
            Self::DateTimeUtc(dt) => {
                Literal::new_typed_literal(dt.xsd_lexical(), xsd::DATE_TIME)
            },
            Self::Decimal(s) => Literal::new_typed_literal(s, xsd::DECIMAL),
            Self::Time(t) => {
                Literal::new_typed_literal(t.xsd_lexical(), xsd::TIME)
            },
            Self::Binary(b) => {
                Literal::new_typed_literal(
                    hex::encode_upper(b),
                    xsd::HEX_BINARY,
                )
            },
            Self::Null { .. } |
            Self::List(_) |
            Self::Struct(_) |
            Self::Map(_) => return None,
        })
    }
}

/// Buffers the triples of one named graph, and optionally of a second,
/// mapped graph (`--mapping`), and ships them in batches.
#[derive(Debug)]
pub struct GraphEmitter {
    graph:  Node,
    buffer: Vec<Triple>,
    mapped: Option<MappedBuffer>,
    sender: QuadSender,
}

/// The mapped graph's buffer, and whether anything was emitted into it.
#[derive(Debug)]
struct MappedBuffer {
    graph:  Node,
    buffer: Vec<Triple>,
    used:   bool,
}

impl GraphEmitter {
    pub fn new(graph: NamedNode, sender: QuadSender) -> Self {
        Self {
            graph: Arc::new(graph),
            buffer: Vec::with_capacity(BATCH_SIZE),
            mapped: None,
            sender,
        }
    }

    /// Accept quads for the mapped graph `graph` too.
    pub fn with_mapped_graph(mut self, graph: NamedNode) -> Self {
        self.mapped = Some(MappedBuffer {
            graph:  Arc::new(graph),
            buffer: Vec::new(),
            used:   false,
        });
        self
    }

    /// The mapped graph, if any quad was emitted into it.
    pub fn used_mapped_graph(&self) -> Option<NamedNode> {
        self.mapped
            .as_ref()
            .filter(|m| m.used)
            .map(|m| m.graph.as_ref().clone())
    }

    /// A quad in the mapped graph.
    ///
    /// # Panics
    /// Without [`Self::with_mapped_graph`].
    pub fn mapped_quad(
        &mut self,
        s: impl Into<Node>,
        p: impl Into<Predicate>,
        o: impl Into<Object>,
    ) {
        let m = self.mapped.as_mut().expect("no mapped graph");
        m.used = true;
        m.buffer.push(Triple {
            subject:   s.into(),
            predicate: p.into(),
            object:    o.into(),
        });
    }

    pub fn quad(
        &mut self,
        s: impl Into<Node>,
        p: NamedNodeRef<'static>,
        o: impl Into<Object>,
    ) {
        self.buffer.push(Triple {
            subject:   s.into(),
            predicate: p.into(),
            object:    o.into(),
        });
    }

    pub fn is_full(&self) -> bool { self.len() >= BATCH_SIZE }

    fn len(&self) -> usize {
        self.buffer.len() + self.mapped.as_ref().map_or(0, |m| m.buffer.len())
    }

    /// The buffered batches: this graph's, then the mapped graph's.
    fn take(&mut self) -> impl Iterator<Item = QuadBatch> + use<> {
        let triples = std::mem::take(&mut self.buffer);
        let main = (!triples.is_empty()).then(|| {
            QuadBatch::Triples { graph: Arc::clone(&self.graph), triples }
        });
        let mapped = self.mapped.as_mut().and_then(|m| {
            let triples = std::mem::take(&mut m.buffer);
            (!triples.is_empty()).then(|| {
                QuadBatch::Triples { graph: Arc::clone(&m.graph), triples }
            })
        });
        self.buffer.reserve(BATCH_SIZE);
        main.into_iter().chain(mapped)
    }

    /// Flush from a blocking (non-runtime) thread if the batch is full.
    pub fn flush_if_full_blocking(&mut self) -> Result<(), WriterGone> {
        if self.is_full() {
            self.flush_blocking()
        } else {
            Ok(())
        }
    }

    pub fn flush_blocking(&mut self) -> Result<(), WriterGone> {
        for batch in self.take() {
            self.sender.send(batch).map_err(|_| WriterGone)?;
        }
        Ok(())
    }

    pub async fn flush_if_full(&mut self) -> Result<(), WriterGone> {
        if self.is_full() {
            self.flush().await
        } else {
            Ok(())
        }
    }

    pub async fn flush(&mut self) -> Result<(), WriterGone> {
        for batch in self.take() {
            self.sender
                .send_async(batch)
                .await
                .map_err(|_| WriterGone)?;
        }
        Ok(())
    }
}

/// Whether a table's first row names its columns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Header {
    /// The first row holds column names (`rdfs:label`), not data.
    #[default]
    FirstRow,
    /// Every row is data; columns have no labels (`--no-header`).
    Absent,
}

/// Emits one source graph: the source, its views, columns, rows and values.
#[derive(Debug)]
pub struct SourceEmitter {
    iris:    SourceIris,
    out:     GraphEmitter,
    profile: bool,
    header:  Header,
    nulls:   NullMarkers,
    mapping: Option<SourceMapping>,
}

impl SourceEmitter {
    pub fn new(iris: SourceIris, out: GraphEmitter) -> Self {
        Self {
            iris,
            out,
            profile: false,
            header: Header::FirstRow,
            nulls: NullMarkers::default(),
            mapping: None,
        }
    }

    /// Apply the rules of a mapping file that match this source; their
    /// mapped triples go to the source's mapped graph.
    pub fn with_mapping(mut self, mapping: SourceMapping) -> Self {
        if mapping.is_empty() {
            return self;
        }
        let graph = self.iris.mapped_graph();
        self.out = self.out.with_mapped_graph(graph);
        self.mapping = Some(mapping);
        self
    }

    /// Fail if a mapping rule for a named sheet found no such sheet.
    pub fn finish_mapping(&self) -> anyhow::Result<()> {
        self.mapping.as_ref().map_or(Ok(()), SourceMapping::finish)
    }

    /// Profile every column (`--profile`).
    pub fn with_profile(mut self, profile: bool) -> Self {
        self.profile = profile;
        self
    }

    /// How readers of header-optional formats treat the first row.
    pub fn with_header(mut self, header: Header) -> Self {
        self.header = header;
        self
    }

    /// Which text cells are captured as no value.
    pub fn with_null_markers(mut self, nulls: NullMarkers) -> Self {
        self.nulls = nulls;
        self
    }

    pub fn iris(&self) -> &SourceIris { &self.iris }

    pub fn out(&mut self) -> &mut GraphEmitter { &mut self.out }

    pub fn into_inner(self) -> GraphEmitter { self.out }

    /// Start a view (worksheet, CSV body, table ...). Fails when mapping
    /// rules for it are ambiguous.
    pub fn view(
        &mut self,
        number: ViewNumber,
        label: Option<&str>,
    ) -> anyhow::Result<ViewEmitter<'_>> {
        let mapping = match &mut self.mapping {
            Some(m) => m.view(number, label)?,
            None => None,
        };
        let iris = self.iris.view(number);
        let view: Node = Arc::new(iris.view());
        let source: Node = Arc::new(self.iris.source());
        let out = &mut self.out;
        out.quad(view.clone(), rdf::TYPE, raw::VIEW);
        out.quad(view.clone(), raw::IS_VIEW_IN, &source);
        out.quad(source, raw::HAS_VIEW, &view);
        out.quad(
            view.clone(),
            raw::VIEW_NUMBER,
            Literal::from(i64::from(number.0)),
        );
        if let Some(label) = label {
            out.quad(
                view.clone(),
                rdfs::LABEL,
                Literal::new_simple_literal(label),
            );
        }
        let profiles = self.profile.then(BTreeMap::new);
        Ok(ViewEmitter {
            iris,
            view,
            header: self.header,
            nulls: self.nulls.clone(),
            out,
            columns: Vec::new(),
            row: None,
            profiles,
            suggesters: BTreeMap::new(),
            spool: Spool::default(),
            part: None,
            mapping,
            derived: HashSet::new(),
            digester: RowDigester::default(),
        })
    }
}

/// Emits columns, rows and values of one view.
///
/// Emitting only takes memory. Call [`Self::flush_if_full`] after every row:
/// it waits for the writer and for the view's temporary files, and is what
/// keeps memory bounded.
#[derive(Debug)]
pub struct ViewEmitter<'a> {
    iris:       ViewIris,
    view:       Node,
    header:     Header,
    nulls:      NullMarkers,
    out:        &'a mut GraphEmitter,
    /// Declared columns; index `c - 1` holds column `c`.
    columns:    Vec<Node>,
    /// The row currently being emitted.
    row:        Option<(RowNumber, Node)>,
    profiles:   Option<BTreeMap<u32, ColumnProfiler>>,
    /// Columns that may turn out to hold one boolean pair.
    suggesters: BTreeMap<u32, ColumnSuggester>,
    /// Holds the suggesters' values that did not stay in memory.
    spool:      Spool,
    /// The part file of a partitioned dataset now being read.
    part:       Option<Node>,
    /// The mapping rule of this view (`--mapping`).
    mapping:    Option<ViewMapping>,
    /// Mapped columns whose predicate already links to its raw column.
    derived:    HashSet<ColumnNumber>,
    /// Computes `raw:rowDigest`, reusing its buffers.
    digester:   RowDigester,
}

impl ViewEmitter<'_> {
    /// The configured header mode, for formats where it is optional.
    pub fn header(&self) -> Header { self.header }

    /// Whether `cell` means no value, so it is not captured.
    pub fn is_absent(&self, cell: &CellValue) -> bool { self.nulls.drops(cell) }

    /// A cell of `column` that was not captured because it means no value:
    /// still counted by the column's profile as a null.
    pub fn note_absent(&mut self, column: ColumnNumber) {
        if let Some(profiles) = &mut self.profiles {
            profiles
                .entry(column.0)
                .or_default()
                .observe(&CellValue::Null { source_text: None }, None);
        }
    }

    pub fn out(&mut self) -> &mut GraphEmitter { self.out }

    /// Whether the suggested values or the row keys in memory are to be
    /// written to a temporary file.
    fn must_spill(&self) -> bool {
        self.spool.is_full() ||
            self.mapping.as_ref().is_some_and(ViewMapping::is_full)
    }

    /// Write what has outgrown memory to temporary files.
    async fn spill(&mut self) -> anyhow::Result<()> {
        self.spool
            .store()
            .await
            .context("cannot keep suggested values in a temporary file")?;
        if let Some(mapping) = &mut self.mapping {
            mapping
                .store()
                .await
                .context("cannot keep row keys in a temporary file")?;
        }
        Ok(())
    }

    /// Send the batch if it is full, and spill what has outgrown memory.
    pub async fn flush_if_full(&mut self) -> anyhow::Result<()> {
        if self.must_spill() {
            self.spill().await?;
        }
        if self.out.is_full() {
            self.out.flush().await?;
        }
        Ok(())
    }

    /// [`Self::flush_if_full`] for a reader on a thread of its own.
    pub fn flush_if_full_blocking(&mut self) -> anyhow::Result<()> {
        if self.must_spill() {
            spill::wait_on_thread(self.spill())??;
        }
        Ok(self.out.flush_if_full_blocking()?)
    }

    /// The part file the following rows are read from (`raw:fromPart`).
    pub fn set_part(&mut self, part: Option<Node>) { self.part = part; }

    pub(crate) fn column_count(&self) -> u32 { self.columns.len() as u32 }

    /// The node of a declared column.
    fn column_node(&self, column: ColumnNumber) -> Node {
        Arc::clone(&self.columns[column.0 as usize - 1])
    }

    /// The node of `row`, minted once per row.
    fn row_node(&mut self, row: RowNumber) -> Node {
        match &self.row {
            Some((r, node)) if *r == row => Arc::clone(node),
            _ => {
                let node: Node = Arc::new(self.iris.row(row));
                self.row = Some((row, Arc::clone(&node)));
                node
            },
        }
    }

    /// Declare a column, optionally with its header text as `rdfs:label`.
    /// Columns are declared in order, so `number` is the next one.
    /// The column's type as the source declares it (`raw:sourceType`).
    pub fn column_source_type(&mut self, column: ColumnNumber, declared: &str) {
        if column.0 > self.column_count() {
            return;
        }
        let col = self.column_node(column);
        self.out.quad(
            col,
            raw::SOURCE_TYPE,
            Literal::new_simple_literal(declared),
        );
    }

    pub fn column(&mut self, number: ColumnNumber, header: Option<&str>) {
        debug_assert_eq!(number.0, self.column_count() + 1);
        let col: Node = Arc::new(self.iris.column(number));
        self.columns.push(Arc::clone(&col));
        let out = &mut *self.out;
        out.quad(col.clone(), rdf::TYPE, raw::COLUMN);
        out.quad(col.clone(), raw::IS_COLUMN_IN_VIEW, &self.view);
        out.quad(self.view.clone(), raw::HAS_COLUMN, &col);
        out.quad(
            col.clone(),
            raw::COLUMN_NUMBER,
            Literal::from(i64::from(number.0)),
        );
        if let Some(h) = header.filter(|h| !h.is_empty()) {
            out.quad(col, rdfs::LABEL, Literal::new_simple_literal(h));
        }
        // A column found after the rules were resolved (a ragged row, a new
        // JSON key); the others get theirs in `resolve_mapping`.
        if self.mapping.as_ref().is_some_and(ViewMapping::is_resolved) {
            self.column_predicate(number, header);
        }
    }

    /// Link a column to the predicate it is mapped to, if any.
    fn column_predicate(&mut self, column: ColumnNumber, header: Option<&str>) {
        let predicate = self
            .mapping
            .as_mut()
            .and_then(|m| m.predicate(column, header));
        if let Some(predicate) = predicate {
            let col = self.column_node(column);
            self.out.quad(col, raw::PREDICATE, predicate);
        }
    }

    /// Attach a cell's formula (verbatim and R1C1) to its value.
    pub fn formula(
        &mut self,
        row: RowNumber,
        column: ColumnNumber,
        formula: &crate::formula::Formula,
        r1c1: &crate::formula::R1C1,
    ) {
        let value: Node = Arc::new(self.iris.value(row, column));
        let out = &mut *self.out;
        out.quad(
            value.clone(),
            raw::FORMULA,
            Literal::new_simple_literal(formula.as_str()),
        );
        out.quad(
            value,
            raw::FORMULA_R1C1,
            Literal::new_simple_literal(r1c1.as_str()),
        );
    }

    /// Every formula in `column` has this one R1C1 form.
    pub fn column_formula(
        &mut self,
        column: ColumnNumber,
        r1c1: &crate::formula::R1C1,
    ) {
        let col = self.column_node(column);
        self.out.quad(
            col,
            raw::FORMULA_R1C1,
            Literal::new_simple_literal(r1c1.as_str()),
        );
    }

    /// Emit the profile of every declared column (no-op without
    /// `--profile`).
    pub fn finish_profiles(&mut self) {
        let Some(mut profiles) = self.profiles.take() else {
            return
        };
        for c in 1..=self.column_count() {
            let profile = profiles.remove(&c).unwrap_or_default().finish();
            self.emit_profile(ColumnNumber(c), profile);
        }
    }

    /// Emit the suggestions of every column that turned out to have one, now
    /// that each has been read completely. Full batches are sent on the way:
    /// a column's suggestions can be as many quads as it has values.
    pub async fn emit_suggestions(&mut self) -> anyhow::Result<()> {
        const READ_BACK: &str = "cannot read suggested values back";
        let mut spool = std::mem::take(&mut self.spool);
        for (column, s) in std::mem::take(&mut self.suggesters) {
            let Some(mut suggestion) = s.finish() else {
                continue;
            };
            let column = ColumnNumber(column);
            self.emit_suggested_column(column, &suggestion);
            while suggestion.remaining() > 0 {
                if self.out.is_full() {
                    self.out.flush().await?;
                }
                if suggestion.must_load() {
                    suggestion.load(&mut spool).await.context(READ_BACK)?;
                }
                if let Some((row, literal)) =
                    suggestion.next_value().context(READ_BACK)?
                {
                    let node: Node = Arc::new(self.iris.value(row, column));
                    self.out.quad(node, raw::SUGGESTED_VALUE, literal);
                }
            }
        }
        Ok(())
    }

    /// [`Self::emit_suggestions`] for a reader on a thread of its own.
    pub fn emit_suggestions_blocking(&mut self) -> anyhow::Result<()> {
        spill::wait_on_thread(self.emit_suggestions())?
    }

    fn emit_suggested_column(&mut self, column: ColumnNumber, s: &Suggestion) {
        let col = self.column_node(column);
        let out = &mut *self.out;
        match s {
            Suggestion::Boolean(s) => {
                out.quad(col.clone(), raw::SUGGESTED_DATATYPE, xsd::BOOLEAN);
                out.quad(
                    col.clone(),
                    raw::SUGGESTED_TRUE_TEXT,
                    Literal::new_simple_literal(&s.true_text),
                );
                out.quad(
                    col,
                    raw::SUGGESTED_FALSE_TEXT,
                    Literal::new_simple_literal(&s.false_text),
                );
            },
            Suggestion::Typed(s) => {
                out.quad(col, raw::SUGGESTED_DATATYPE, s.datatype());
            },
        }
    }

    fn emit_profile(&mut self, column: ColumnNumber, p: ColumnProfile) {
        let col = self.column_node(column);
        let out = &mut *self.out;
        let int =
            |n: u64| Literal::new_typed_literal(n.to_string(), xsd::INTEGER);
        out.quad(col.clone(), raw::COUNT, int(p.count));
        out.quad(col.clone(), raw::NULL_COUNT, int(p.null_count));
        if let Some(n) = p.unique {
            out.quad(col.clone(), raw::UNIQUE, int(n));
        }
        if let Some((top, freq)) = p.top {
            out.quad(col.clone(), raw::TOP, top);
            out.quad(col.clone(), raw::FREQ, int(freq));
        }
        if let Some((datatype, n)) = p.datatype {
            out.quad(col.clone(), raw::INFERRED_DATATYPE, datatype);
            out.quad(col.clone(), raw::CONFORMING_COUNT, int(n));
        }
        if let Some((min, max)) = p.extremes {
            out.quad(col.clone(), raw::MIN, min);
            out.quad(col.clone(), raw::MAX, max);
        }
        if let Some(m) = p.mean {
            out.quad(col.clone(), raw::MEAN, Literal::from(m));
        }
        if let Some(s) = p.std {
            out.quad(col.clone(), raw::STD, Literal::from(s));
        }
        if let Some([p25, p50, p75]) = p.percentiles {
            out.quad(col.clone(), raw::P25, Literal::from(p25));
            out.quad(col.clone(), raw::P50, Literal::from(p50));
            out.quad(col, raw::P75, Literal::from(p75));
        }
    }

    /// Whether a mapping rule waits for [`Self::resolve_mapping`].
    pub fn needs_mapping_resolved(&self) -> bool {
        self.mapping.as_ref().is_some_and(|m| !m.is_resolved())
    }

    /// Resolve the view's mapping rule against its header text.
    pub fn resolve_mapping(
        &mut self,
        headers: &BTreeMap<ColumnNumber, String>,
    ) -> anyhow::Result<()> {
        let Some(m) = &mut self.mapping else {
            return Ok(())
        };
        m.resolve(headers)?;
        for c in 1..=self.column_count() {
            let c = ColumnNumber(c);
            self.column_predicate(c, headers.get(&c).map(String::as_str));
        }
        Ok(())
    }

    /// Check keys across spilled runs (`--mapping`), at the end of a view.
    pub async fn finish_mapping(&mut self) -> anyhow::Result<()> {
        match &mut self.mapping {
            Some(mapping) => mapping.finish().await,
            None => Ok(()),
        }
    }

    /// Start data row `number` (`physical`: its 1-based row in the
    /// source), whose cells are `cells`. With a key rule the row's IRI is
    /// minted from its key, which must be present, non-blank and unique.
    pub fn row(
        &mut self,
        number: RowNumber,
        physical: u64,
        cells: &[(ColumnNumber, &CellValue)],
    ) -> anyhow::Result<()> {
        let keyed = match &mut self.mapping {
            Some(m) => m.row_key(number, physical, cells)?,
            None => None,
        };
        let row = match &keyed {
            Some((_, node)) => {
                self.row = Some((number, Arc::clone(node)));
                Arc::clone(node)
            },
            None => self.row_node(number),
        };
        let out = &mut *self.out;
        out.quad(row.clone(), rdf::TYPE, raw::ROW);
        out.quad(row.clone(), raw::IS_ROW_IN_VIEW, &self.view);
        out.quad(
            row.clone(),
            raw::VIEW_ROW_NUMBER,
            Literal::new_typed_literal(number.0.to_string(), xsd::INTEGER),
        );
        if let Some(part) = &self.part {
            out.quad(row.clone(), raw::FROM_PART, part);
        }
        out.quad(
            row.clone(),
            raw::ROW_DIGEST,
            self.digester.digest(cells).literal(),
        );
        if let Some((key, _)) = keyed {
            out.quad(
                row,
                raw::ROW_KEY,
                Literal::new_simple_literal(key.as_str()),
            );
        }
        Ok(())
    }

    /// Record one cell. Columns beyond the header are declared on the fly
    /// (ragged rows are data too).
    pub fn value(
        &mut self,
        row: RowNumber,
        column: ColumnNumber,
        cell: &CellValue,
    ) -> anyhow::Result<()> {
        if column.0 > self.column_count() {
            for c in self.column_count() + 1..=column.0 {
                self.column(ColumnNumber(c), None);
            }
        }
        let value: Node = Arc::new(self.iris.value(row, column));
        let row_node = self.row_node(row);
        let column_node = self.column_node(column);
        let out = &mut *self.out;
        out.quad(value.clone(), rdf::TYPE, cell.class());
        out.quad(value.clone(), raw::VALUE_OF, &row_node);
        out.quad(value.clone(), raw::FOR_COLUMN, &column_node);
        let literal = cell.literal();
        self.suggesters.entry(column.0).or_default().observe(
            row,
            cell,
            &mut self.spool,
        );
        if let Some(profiles) = &mut self.profiles {
            profiles
                .entry(column.0)
                .or_default()
                .observe(cell, literal.as_ref());
        }
        if let Some(lit) = literal {
            out.quad(value.clone(), raw::LITERAL_VALUE, lit);
        }
        if let CellValue::Null { source_text: Some(t) } = cell {
            out.quad(
                value.clone(),
                raw::SOURCE_TEXT,
                Literal::new_simple_literal(t),
            );
        }
        if cell.is_composite() {
            let name = self.iris.value_name(row, column);
            cell.emit_members(
                &self.nulls,
                &name,
                &value,
                &row_node,
                &column_node,
                out,
            );
        }
        if self.mapping.is_some() {
            self.map_value(row_node, column, column_node, value, cell);
        }
        Ok(())
    }

    /// The configured extras of a value: its normalized text, and its
    /// triple in the mapped graph.
    fn map_value(
        &mut self,
        row: Node,
        column: ColumnNumber,
        column_node: Node,
        value: Node,
        cell: &CellValue,
    ) {
        let Some(mapping) = &mut self.mapping else {
            return
        };
        let normalized = mapping.normalize(column, cell);
        let out = &mut *self.out;
        if let Some(n) = normalized {
            out.quad(
                value.clone(),
                raw::NORMALIZED_VALUE,
                Literal::new_simple_literal(n),
            );
        }
        let Some(mapped) = mapping.mapped(column) else {
            return
        };
        let predicate = Arc::clone(&mapped.predicate);
        let scope = mapped.resource.clone();
        if self.derived.insert(column) {
            out.mapped_quad(
                Arc::clone(&predicate),
                prov::WAS_DERIVED_FROM,
                column_node,
            );
        }
        let text = match cell {
            CellValue::Text(t) => Some(normalized.unwrap_or(t)),
            _ => None,
        };
        match (scope, text) {
            (Some(scope), Some(text)) => {
                let (resource, new) = mapping.resource(&scope, text);
                out.mapped_quad(row, &predicate, &resource);
                if new {
                    out.mapped_quad(
                        resource.clone(),
                        rdfs::LABEL,
                        Literal::new_simple_literal(text),
                    );
                }
                out.mapped_quad(resource, prov::WAS_DERIVED_FROM, value);
            },
            (_, Some(text)) => {
                out.mapped_quad(
                    row,
                    &predicate,
                    Literal::new_simple_literal(text),
                );
            },
            (_, None) => {
                if let Some(literal) = cell.literal() {
                    out.mapped_quad(row, &predicate, literal);
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use {super::*, crate::iri::ContentDigest};

    #[test]
    fn text_cell_stays_a_string() {
        let lit = CellValue::Text("00123".into()).literal().unwrap();
        assert_eq!(lit.value(), "00123");
        assert_eq!(lit.datatype(), xsd::STRING);
    }

    #[test]
    fn null_cell_has_no_literal_but_keeps_text() {
        let (tx, rx) = flume::bounded(1);
        let iris = SourceIris::new(ContentDigest::new([1; 32]));
        let mut src = SourceEmitter::new(
            iris.clone(),
            GraphEmitter::new(iris.graph(), tx),
        );
        let mut v = src.view(ViewNumber(1), None).unwrap();
        v.value(RowNumber(0), ColumnNumber(1), &CellValue::Null {
            source_text: Some("#N/A".into()),
        })
        .unwrap();
        src.out().flush_blocking().unwrap();
        let quads: Vec<Quad> =
            rx.try_recv().unwrap().into_quads(true).collect();
        assert!(quads.iter().any(|q| q.predicate == raw::SOURCE_TEXT));
        assert!(!quads.iter().any(|q| q.predicate == raw::LITERAL_VALUE));
        assert!(
            quads
                .iter()
                .any(|q| q.object == raw::NULL_VALUE.into_owned().into())
        );
    }
}
