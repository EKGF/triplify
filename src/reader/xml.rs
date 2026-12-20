//! XML documents: one view per record element.
//!
//! The record elements are the children of the root element; children with
//! the same name form one view, labelled with that name, in order of first
//! appearance (`<orders><order/><order/></orders>` is view `order`). Each
//! record element is a row. Its attributes (`@name`) and child elements
//! (their name) are columns, in order of first appearance across the view;
//! text directly in a record is column `#text`.
//!
//! A child element with only text is a text value. One with attributes or
//! child elements is a `raw:StructValue` whose members are its attributes
//! (`@name`), its child elements and its text (`#text`); same-name children
//! repeated within one element are one `raw:ListValue` member (or column).
//! XML has no datatypes, so every literal is text. Names are kept as written,
//! prefixes included. The root element's own attributes and text are not
//! captured.
//!
//! Documents are streamed; one record is in memory at a time. The file is
//! read once more for each record element name after the first. UTF-8 and
//! UTF-16 (with a byte order mark) are read; another declared encoding, a
//! DOCTYPE with an external subset, or an entity other than XML's five
//! predefined ones fails the source.

use {
    super::TableBuilder,
    crate::{
        emit::{CellValue, Header, SourceEmitter},
        iri::ViewNumber,
    },
    anyhow::Context as _,
    quick_xml::{
        Reader,
        XmlVersion,
        events::{BytesStart, Event},
    },
    std::{
        collections::HashMap,
        io::{BufRead, Read},
    },
};

/// How deeply elements may nest inside a record before the source fails;
/// a record is read recursively.
const MAX_DEPTH: usize = 256;

/// The member or column of text directly inside an element.
const TEXT_KEY: &str = "#text";

/// A source of fresh streams over the same document, one per pass.
pub type Input = Box<dyn BufRead + Send>;

/// Read the document `open` streams: one pass per record element name.
pub async fn read<F, Fut>(
    open: F,
    emitter: SourceEmitter,
) -> anyhow::Result<SourceEmitter>
where
    F: Fn() -> Fut,
    Fut: Future<Output = anyhow::Result<Input>>,
{
    let input = open().await?;
    let (mut emitter, names) = tokio::task::spawn_blocking(move || {
        Pass::new(input, RecordName::First)?.run(emitter)
    })
    .await??;
    for (i, name) in names.into_iter().enumerate().skip(1) {
        let number = ViewNumber(u32::try_from(i + 1)?);
        let input = open().await?;
        emitter = tokio::task::spawn_blocking(move || {
            Pass::new(input, RecordName::Named(number, name))?
                .run(emitter)
                .map(|(e, _)| e)
        })
        .await??;
    }
    Ok(emitter)
}

/// The record elements one pass captures.
enum RecordName {
    /// Those named like the first child of the root, as view 1.
    First,
    Named(ViewNumber, String),
}

/// One streaming pass over the document, capturing one view.
struct Pass {
    reader: Reader<Input>,
    buf:    Vec<u8>,
    target: RecordName,
    /// Whether the bytes were transcoded from UTF-16.
    utf16:  bool,
    /// Every record element name, in order of first appearance.
    names:  Vec<String>,
}

impl Pass {
    fn new(mut input: Input, target: RecordName) -> anyhow::Result<Self> {
        let head = input.fill_buf()?;
        let utf16 = match head {
            [0xFF, 0xFE, ..] => Some(Utf16::Little),
            [0xFE, 0xFF, ..] => Some(Utf16::Big),
            _ => None,
        };
        let input: Input = match utf16 {
            Some(order) => {
                input.consume(2);
                Box::new(std::io::BufReader::new(Utf16Reader::new(
                    input, order,
                )))
            },
            None => input,
        };
        let mut reader = Reader::from_reader(input);
        reader.config_mut().check_end_names = true;
        Ok(Self {
            reader,
            buf: Vec::new(),
            target,
            utf16: utf16.is_some(),
            names: Vec::new(),
        })
    }

    fn at(&self) -> String {
        let unit = if self.utf16 { " (as UTF-8)" } else { "" };
        format!("byte {}{unit}", self.reader.buffer_position())
    }

    /// The next event, owned.
    fn event(&mut self) -> anyhow::Result<Event<'static>> {
        self.buf.clear();
        let event = self.reader.read_event_into(&mut self.buf);
        let event = event.map_err(|e| {
            anyhow::anyhow!("byte {}: {e}", self.reader.error_position())
        })?;
        let event = event.into_owned();
        match &event {
            Event::Decl(decl) => self.check_declaration(decl)?,
            Event::DocType(doctype) => {
                check_doctype(&doctype.xml10_content())
                    .with_context(|| self.at())?;
            },
            _ => {},
        }
        Ok(event)
    }

    fn check_declaration(
        &self,
        decl: &quick_xml::events::BytesDecl<'_>,
    ) -> anyhow::Result<()> {
        let Some(encoding) = decl.encoding() else {
            return Ok(());
        };
        let encoding = encoding?.to_ascii_lowercase();
        let ok = match encoding.as_str() {
            "utf-8" | "utf8" => !self.utf16,
            "utf-16" | "utf-16le" | "utf-16be" => self.utf16,
            _ => false,
        };
        anyhow::ensure!(
            ok,
            "declared encoding {encoding:?} is not supported: XML is read as \
             UTF-8, or as UTF-16 with a byte order mark ({})",
            if self.utf16 {
                "this file is UTF-16"
            } else {
                "none found"
            }
        );
        Ok(())
    }

    /// Capture this pass's view; return the emitter and every record
    /// element name.
    fn run(
        mut self,
        mut emitter: SourceEmitter,
    ) -> anyhow::Result<(SourceEmitter, Vec<String>)> {
        // Up to the root element.
        loop {
            match self.event()? {
                Event::Start(_) => break,
                Event::Empty(_) | Event::Eof => {
                    emitter.out().flush_blocking()?;
                    return Ok((emitter, self.names));
                },
                _ => {},
            }
        }
        // Up to the first record of this view.
        let Some(first) = self.next_record()? else {
            emitter.out().flush_blocking()?;
            return Ok((emitter, self.names));
        };
        let (number, label) = match &self.target {
            RecordName::First => (ViewNumber(1), first.0.clone()),
            RecordName::Named(n, name) => (*n, name.clone()),
        };
        self.target = RecordName::Named(number, label.clone());
        {
            let mut view = emitter.view(number, Some(&label))?;
            let mut rows =
                Rows::new(TableBuilder::new(&mut view, Header::Absent));
            let element = self.element(&first.1, first.2, 1)?;
            rows.record(element)?;
            while let Some((_, start, empty)) = self.next_record()? {
                let element = self.element(&start, empty, 1)?;
                rows.record(element)?;
            }
            rows.table.finish()?;
            let mut pending = view.take_suggestions();
            while view.emit_suggestions(&mut pending)? {
                view.out().flush_if_full_blocking()?;
            }
        }
        emitter.out().flush_blocking()?;
        Ok((emitter, self.names))
    }

    /// The next child of the root that is a record of this pass, skipping
    /// others; `None` at the end of the root.
    fn next_record(
        &mut self,
    ) -> anyhow::Result<Option<(String, BytesStart<'static>, bool)>> {
        loop {
            let (start, empty) = match self.event()? {
                Event::Start(s) => (s, false),
                Event::Empty(s) => (s, true),
                Event::End(_) | Event::Eof => return Ok(None),
                Event::GeneralRef(r) => {
                    resolve_reference(&r).with_context(|| self.at())?;
                    continue;
                },
                _ => continue,
            };
            let name = name_of(&start)?;
            if !self.names.contains(&name) {
                self.names.push(name.clone());
            }
            let wanted = match &self.target {
                RecordName::First => true,
                RecordName::Named(_, n) => *n == name,
            };
            if wanted {
                return Ok(Some((name, start, empty)));
            }
            if !empty {
                let mut skip = Vec::new();
                self.reader
                    .read_to_end_into(start.name(), &mut skip)
                    .map_err(|e| {
                        anyhow::anyhow!(
                            "byte {}: {e}",
                            self.reader.error_position()
                        )
                    })?;
            }
        }
    }

    /// Read the element `start` opened, up to its end.
    fn element(
        &mut self,
        start: &BytesStart<'_>,
        empty: bool,
        depth: usize,
    ) -> anyhow::Result<Element> {
        anyhow::ensure!(
            depth <= MAX_DEPTH,
            "{}: elements nest deeper than {MAX_DEPTH} levels",
            self.at()
        );
        let mut element = Element::default();
        for attribute in start.attributes() {
            let attribute =
                attribute.map_err(|e| anyhow::anyhow!("{}: {e}", self.at()))?;
            let key: &str = attribute.key.as_ref();
            let value = attribute
                .normalized_value(XmlVersion::Implicit1_0)
                .map_err(|e| anyhow::anyhow!("{}: {e}", self.at()))?;
            element
                .attributes
                .push((format!("@{key}"), value.into_owned()));
        }
        if empty {
            return Ok(element);
        }
        loop {
            match self.event()? {
                Event::Start(child) => {
                    let name = name_of(&child)?;
                    let value = self.element(&child, false, depth + 1)?;
                    element.child(name, value.into_cell());
                },
                Event::Empty(child) => {
                    let name = name_of(&child)?;
                    let value = self.element(&child, true, depth + 1)?;
                    element.child(name, value.into_cell());
                },
                Event::Text(t) => element.text(&t.xml10_content()),
                Event::CData(t) => element.text(&t.xml10_content()),
                Event::GeneralRef(r) => {
                    let c = resolve_reference(&r).with_context(|| self.at())?;
                    element.text(&c);
                },
                Event::End(_) => return Ok(element),
                Event::Eof => {
                    anyhow::bail!(
                        "{}: the document ends inside an element",
                        self.at()
                    )
                },
                _ => {},
            }
        }
    }
}

fn name_of(start: &BytesStart<'_>) -> anyhow::Result<String> {
    Ok(AsRef::<str>::as_ref(&start.name()).to_owned())
}

/// Fail on a DOCTYPE with an external subset: external entities are never
/// fetched.
fn check_doctype(doctype: &str) -> anyhow::Result<()> {
    let head = doctype.split('[').next().unwrap_or_default();
    let external = head
        .split_ascii_whitespace()
        .any(|w| w == "SYSTEM" || w == "PUBLIC");
    anyhow::ensure!(
        !external,
        "DOCTYPE with an external subset ({}): external DTDs and entities are \
         not read",
        head.trim()
    );
    Ok(())
}

/// The text of a character reference or one of XML's predefined entities.
fn resolve_reference(
    r: &quick_xml::events::BytesRef<'_>,
) -> anyhow::Result<String> {
    if let Some(c) = r.resolve_char_ref()? {
        return Ok(c.to_string());
    }
    let name = r.xml10_content();
    Ok(match name.as_ref() {
        "lt" => "<",
        "gt" => ">",
        "amp" => "&",
        "apos" => "'",
        "quot" => "\"",
        other => {
            anyhow::bail!(
                "entity &{other}; is not one of XML's predefined entities \
                 (DTD entities are not expanded)"
            )
        },
    }
    .to_owned())
}

/// An element read in full: attributes, children grouped by name (in order
/// of first appearance) and text.
#[derive(Debug, Default)]
struct Element {
    attributes: Vec<(String, String)>,
    children:   Vec<(String, Vec<CellValue>)>,
    /// Text segments, CDATA and references, concatenated.
    text:       String,
    /// The non-whitespace text segments, concatenated: mixed content.
    mixed:      String,
    segment:    String,
}

impl Element {
    fn child(&mut self, name: String, value: CellValue) {
        self.end_segment();
        match self.children.iter_mut().find(|(n, _)| *n == name) {
            Some((_, values)) => values.push(value),
            None => self.children.push((name, vec![value])),
        }
    }

    fn text(&mut self, text: &str) {
        self.text.push_str(text);
        self.segment.push_str(text);
    }

    /// A text run ends at a child element (or the element's end).
    fn end_segment(&mut self) {
        let segment = std::mem::take(&mut self.segment);
        if !segment.trim().is_empty() {
            self.mixed.push_str(&segment);
        }
    }

    fn is_leaf(&self) -> bool {
        self.attributes.is_empty() && self.children.is_empty()
    }

    /// Attributes, children (one value, or a list of same-name ones) and
    /// mixed text, as named members.
    fn members(mut self) -> Vec<(String, CellValue)> {
        self.end_segment();
        let mut members: Vec<(String, CellValue)> = self
            .attributes
            .into_iter()
            .map(|(k, v)| (k, CellValue::Text(v)))
            .collect();
        for (name, mut values) in self.children {
            let value = if values.len() == 1 {
                values.remove(0)
            } else {
                CellValue::List(values)
            };
            members.push((name, value));
        }
        if !self.mixed.is_empty() {
            members.push((TEXT_KEY.to_owned(), CellValue::Text(self.mixed)));
        }
        members
    }

    /// A text-only element is its text; any other is a struct.
    fn into_cell(self) -> CellValue {
        if self.is_leaf() {
            CellValue::Text(self.text)
        } else {
            CellValue::Struct(self.members())
        }
    }
}

/// The view's rows, with the columns declared so far by name.
struct Rows<'v, 'e> {
    table:   TableBuilder<'v, 'e>,
    columns: HashMap<String, u32>,
    row:     u64,
}

impl<'v, 'e> Rows<'v, 'e> {
    fn new(table: TableBuilder<'v, 'e>) -> Self {
        Self { table, columns: HashMap::new(), row: 0 }
    }

    fn column(&mut self, name: &str) -> anyhow::Result<u32> {
        if let Some(&c) = self.columns.get(name) {
            return Ok(c);
        }
        let c = self.table.declare_column(name)?;
        self.columns.insert(name.to_owned(), c);
        Ok(c)
    }

    /// One record element as the next row; a text-only record is its
    /// `#text` column.
    fn record(&mut self, element: Element) -> anyhow::Result<()> {
        let members = if element.is_leaf() {
            vec![(TEXT_KEY.to_owned(), CellValue::Text(element.text))]
        } else {
            element.members()
        };
        for (name, value) in members {
            let column = self.column(&name)?;
            self.table.cell(self.row, column, value)?;
        }
        self.row += 1;
        self.table.view().out().flush_if_full_blocking()?;
        Ok(())
    }
}

/// The byte order of a UTF-16 document.
#[derive(Debug, Clone, Copy)]
enum Utf16 {
    Little,
    Big,
}

/// Transcodes a UTF-16 stream (after its byte order mark) to UTF-8.
struct Utf16Reader<R> {
    inner:   R,
    order:   Utf16,
    /// Bytes read but not yet decoded: an odd byte or a high surrogate.
    carry:   Vec<u8>,
    /// UTF-8 bytes decoded but not yet returned.
    pending: Vec<u8>,
    offset:  usize,
    /// Bytes of UTF-16 consumed, for error messages.
    read:    u64,
}

impl<R: Read> Utf16Reader<R> {
    fn new(inner: R, order: Utf16) -> Self {
        Self {
            inner,
            order,
            carry: Vec::new(),
            pending: Vec::new(),
            offset: 0,
            read: 2,
        }
    }

    /// Decode the next chunk into `pending`; `false` at the end.
    fn decode(&mut self) -> std::io::Result<bool> {
        let mut chunk = [0u8; 16 * 1024];
        let n = self.inner.read(&mut chunk)?;
        let invalid = |at: u64, what: &str| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("byte {at}: {what}"),
            )
        };
        if n == 0 {
            return if self.carry.is_empty() {
                Ok(false)
            } else {
                Err(invalid(
                    self.read,
                    "UTF-16 ends inside a character",
                ))
            };
        }
        self.carry.extend_from_slice(&chunk[..n]);
        let even = self.carry.len() & !1;
        let mut units: Vec<u16> = self.carry[..even]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| {
                match self.order {
                    Utf16::Little => u16::from_le_bytes([b[0], b[1]]),
                    Utf16::Big => u16::from_be_bytes([b[0], b[1]]),
                }
            })
            .collect();
        // Keep a trailing high surrogate for the next chunk.
        let keep_unit =
            units.last().is_some_and(|u| (0xD800..0xDC00).contains(u));
        if keep_unit {
            units.pop();
        }
        let used = units.len() * 2;
        for (i, c) in char::decode_utf16(units.iter().copied()).enumerate() {
            let c = c.map_err(|_| {
                invalid(
                    self.read + 2 * i as u64,
                    "unpaired UTF-16 surrogate",
                )
            })?;
            let mut utf8 = [0u8; 4];
            self.pending
                .extend_from_slice(c.encode_utf8(&mut utf8).as_bytes());
        }
        self.carry.drain(..used);
        self.read += used as u64;
        Ok(true)
    }
}

impl<R: Read> Read for Utf16Reader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        while self.offset == self.pending.len() {
            self.pending.clear();
            self.offset = 0;
            if !self.decode()? {
                return Ok(0);
            }
        }
        let n = buf.len().min(self.pending.len() - self.offset);
        buf[..n].copy_from_slice(&self.pending[self.offset..self.offset + n]);
        self.offset += n;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf16_is_transcoded_across_chunk_boundaries() {
        let text = "<a>\u{1F600} caf\u{e9}</a>";
        for order in [Utf16::Little, Utf16::Big] {
            let bytes: Vec<u8> = text
                .encode_utf16()
                .flat_map(|u| {
                    match order {
                        Utf16::Little => u.to_le_bytes(),
                        Utf16::Big => u.to_be_bytes(),
                    }
                })
                .collect();
            // One byte at a time splits surrogate pairs and code units.
            struct Trickle(Vec<u8>, usize);
            impl Read for Trickle {
                fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                    if self.1 == self.0.len() || buf.is_empty() {
                        return Ok(0);
                    }
                    buf[0] = self.0[self.1];
                    self.1 += 1;
                    Ok(1)
                }
            }
            let mut out = String::new();
            Utf16Reader::new(Trickle(bytes, 0), order)
                .read_to_string(&mut out)
                .unwrap();
            assert_eq!(out, text);
        }
        let mut lone = Utf16Reader::new(&[0x00u8, 0xDC][..], Utf16::Little);
        assert!(lone.read_to_string(&mut String::new()).is_err());
    }

    #[test]
    fn external_doctypes_are_rejected() {
        assert!(check_doctype("note SYSTEM \"note.dtd\"").is_err());
        assert!(
            check_doctype("html PUBLIC \"-//W3C//DTD\" \"x.dtd\"").is_err()
        );
        assert!(check_doctype("note [<!ELEMENT note (#PCDATA)>]").is_ok());
        assert!(check_doctype("note [<!ENTITY e SYSTEM \"x\">]").is_ok());
    }
}
