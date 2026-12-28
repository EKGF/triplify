//! The text of one file on its way to the output.
//!
//! The pipeline of a file writes statements into a buffer of its own. When
//! the buffer is full it goes to the writer, and the pipeline goes on with
//! the next one. It has [`BUFFERS`] of them. When all are full, it waits
//! until the writer gives one back. That is all a file can have on its way,
//! so a slow output holds up the reader and memory stays bounded.
//!
//! A buffer is handed over between two statements only, and the writer
//! writes it in one go: statements of different files never mix.

use {
    crate::{
        emit::{TripleRef, WriterGone},
        encode::{EncodeError, EncodedLines},
        structural::{GroupedError, Groups},
        term::NodeRef,
        writer::Syntax,
    },
    std::sync::{Arc, Mutex, MutexGuard, PoisonError},
    tokio::sync::mpsc,
};

/// How full a buffer gets before it goes to the writer. The statements of
/// one row always stay together, so a very wide row takes more. Smaller
/// buffers cost one large file more time: every hand-over wakes a thread, and
/// every write to a file is a round trip to another one.
pub(crate) const BUFFER_BYTES: usize = 1 << 20;

/// The memory of a buffer: also for the row that fills it, if it is usual.
const BUFFER_CAPACITY: usize = BUFFER_BYTES + (64 << 10);

/// The buffers of one file: one is filled while the writer has the others.
/// With two, a reader often waits although the writer keeps up on average.
const BUFFERS: usize = 4;

/// A quad that cannot be written in the syntax of the output.
#[derive(Debug, thiserror::Error)]
pub enum UnwritableQuad {
    #[error(transparent)]
    Line(#[from] EncodeError),
    #[error(transparent)]
    Grouped(#[from] GroupedError),
}

/// Whole statements.
#[derive(Debug)]
pub(crate) enum Statements {
    Lines(EncodedLines),
    Grouped(Vec<u8>),
}

impl Statements {
    pub(crate) fn new(syntax: Syntax) -> Self {
        match syntax.encoding() {
            Some(encoding) => {
                Self::Lines(EncodedLines::with_capacity(
                    encoding,
                    BUFFER_CAPACITY,
                ))
            },
            None => Self::Grouped(Vec::with_capacity(BUFFER_CAPACITY)),
        }
    }

    pub(crate) fn as_bytes(&self) -> &[u8] {
        match self {
            Self::Lines(lines) => lines.as_bytes(),
            Self::Grouped(text) => text,
        }
    }

    /// Forget the statements and keep the memory of a usual buffer.
    fn clear(&mut self) {
        match self {
            Self::Lines(lines) => lines.clear(BUFFER_CAPACITY),
            Self::Grouped(text) => {
                text.clear();
                text.shrink_to(BUFFER_CAPACITY);
            },
        }
    }
}

/// Empty buffers of files that ended, for the files after them: a small file
/// would spend more on new memory than on its text. Never more than the
/// files in progress had.
#[derive(Debug, Clone, Default)]
struct IdleBuffers(Arc<Mutex<Vec<Statements>>>);

impl IdleBuffers {
    fn list(&self) -> MutexGuard<'_, Vec<Statements>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn take(&self) -> Option<Statements> { self.list().pop() }

    fn put(&self, mut buffer: Statements) {
        buffer.clear();
        self.list().push(buffer);
    }
}

/// A buffer handed to the writer. Dropping it gives it back.
#[derive(Debug)]
pub(crate) struct Text {
    statements: Option<Statements>,
    quads:      u64,
    owner:      mpsc::Sender<Statements>,
    idle:       IdleBuffers,
}

impl Text {
    pub(crate) fn statements(&self) -> &Statements {
        self.statements.as_ref().expect("present until dropped")
    }

    pub(crate) fn quads(&self) -> u64 { self.quads }
}

impl Drop for Text {
    fn drop(&mut self) {
        if let Some(mut statements) = self.statements.take() {
            statements.clear();
            // There is room for every buffer the pipeline does not fill
            // itself, unless it has ended.
            if let Err(unowned) = self.owner.try_send(statements) {
                self.idle.put(unowned.into_inner());
            }
        }
    }
}

/// What the writer receives: text, or why the output cannot be written.
pub(crate) type TextReceiver = mpsc::Receiver<Result<Text, UnwritableQuad>>;

/// Where the pipelines of all files send their text.
#[derive(Debug, Clone)]
pub struct TextSender {
    syntax:    Syntax,
    to_writer: mpsc::Sender<Result<Text, UnwritableQuad>>,
    idle:      IdleBuffers,
}

impl TextSender {
    fn buffer(&self) -> Statements {
        let idle = self.idle.take();
        idle.unwrap_or_else(|| Statements::new(self.syntax))
    }
}

impl TextSender {
    /// A sender for as many pipelines at once as `pipelines`.
    pub(crate) fn new(
        syntax: Syntax,
        pipelines: usize,
    ) -> (Self, TextReceiver) {
        let (to_writer, texts) = mpsc::channel(pipelines * (BUFFERS - 1));
        let idle = IdleBuffers::default();
        (Self { syntax, to_writer, idle }, texts)
    }
}

/// The grouped text of a file: its two graphs, each in text of its own.
struct GroupedText {
    main:   Groups,
    mapped: Groups,
}

/// The buffers of one file's pipeline.
pub(crate) struct TextStream {
    filling:   Statements,
    /// Grouped statements stay open while others follow, until the text goes.
    grouped:   Option<GroupedText>,
    quads:     u64,
    /// The buffers not needed so far.
    unused:    usize,
    returns:   mpsc::Sender<Statements>,
    returned:  mpsc::Receiver<Statements>,
    /// The first quad that could not be written; the output has failed.
    unwritten: Option<UnwritableQuad>,
    sender:    TextSender,
}

impl std::fmt::Debug for TextStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TextStream")
            .field("quads", &self.quads)
            .field("unused", &self.unused)
            .finish_non_exhaustive()
    }
}

impl TextStream {
    pub(crate) fn new(sender: TextSender) -> Self {
        let (returns, returned) = mpsc::channel(BUFFERS - 1);
        let mut this = Self {
            filling: sender.buffer(),
            grouped: sender.syntax.grouped().map(|syntax| {
                GroupedText {
                    main:   Groups::new(syntax),
                    mapped: Groups::new(syntax),
                }
            }),
            quads: 0,
            unused: BUFFERS - 1,
            returns,
            returned,
            unwritten: None,
            sender,
        };
        this.fill();
        this
    }

    /// Let the grouped statements write into the buffer to fill.
    fn fill(&mut self) {
        if let (Some(grouped), Statements::Grouped(empty)) =
            (&mut self.grouped, &mut self.filling)
        {
            grouped.main.reuse(std::mem::take(empty));
        }
    }

    /// Add a statement of the file's own graph.
    #[inline]
    pub(crate) fn push(&mut self, graph: NodeRef<'_>, triple: TripleRef<'_>) {
        self.push_into(graph, triple, |t| &mut t.main);
    }

    /// Add a statement of the file's mapped graph.
    pub(crate) fn push_mapped(
        &mut self,
        graph: NodeRef<'_>,
        triple: TripleRef<'_>,
    ) {
        self.push_into(graph, triple, |t| &mut t.mapped);
    }

    #[inline]
    fn push_into(
        &mut self,
        graph: NodeRef<'_>,
        triple: TripleRef<'_>,
        blocks: impl FnOnce(&mut GroupedText) -> &mut Groups,
    ) {
        let written = match (&mut self.filling, &mut self.grouped) {
            (Statements::Lines(lines), _) => {
                lines.push(graph, triple).map_err(UnwritableQuad::from)
            },
            (Statements::Grouped(_), Some(grouped)) => {
                blocks(grouped)
                    .push(graph, triple)
                    .map_err(UnwritableQuad::from)
            },
            (Statements::Grouped(_), None) => unreachable!("it has its blocks"),
        };
        match written {
            Ok(()) => self.quads += 1,
            Err(error) => {
                self.unwritten.get_or_insert(error);
            },
        }
    }

    pub(crate) fn is_full(&self) -> bool {
        let bytes = match &self.grouped {
            Some(grouped) => grouped.main.len() + grouped.mapped.len(),
            None => self.filling.as_bytes().len(),
        };
        bytes >= BUFFER_BYTES || self.unwritten.is_some()
    }

    /// Close the open statements and blocks.
    fn finish_statements(&mut self) -> Result<(), UnwritableQuad> {
        if let Some(error) = self.unwritten.take() {
            return Err(error);
        }
        if let Some(grouped) = &mut self.grouped {
            let mut text = grouped.main.take()?;
            let mut mapped = grouped.mapped.take()?;
            if !text.is_empty() && !mapped.is_empty() {
                text.extend_from_slice(grouped.main.syntax().separator());
            }
            text.append(&mut mapped);
            grouped.mapped.reuse(mapped);
            self.filling = Statements::Grouped(text);
        }
        Ok(())
    }

    /// Hand the text over, once there is an empty buffer to go on with.
    pub(crate) async fn flush(&mut self) -> Result<(), WriterGone> {
        if let Err(error) = self.finish_statements() {
            // The output cannot be completed: that is for the writer to
            // report, not a failure of this file.
            let _ = self.sender.to_writer.send(Err(error)).await;
            return Err(WriterGone);
        }
        if self.quads == 0 {
            return Ok(());
        }
        let next = match self.returned.try_recv() {
            Ok(empty) => empty,
            Err(_) if self.unused > 0 => {
                self.unused -= 1;
                self.sender.buffer()
            },
            Err(_) => {
                tokio::select! {
                    biased;
                    Some(empty) = self.returned.recv() => empty,
                    () = self.sender.to_writer.closed() => {
                        return Err(WriterGone);
                    },
                }
            },
        };
        let text = Text {
            statements: Some(std::mem::replace(&mut self.filling, next)),
            quads:      std::mem::take(&mut self.quads),
            owner:      self.returns.clone(),
            idle:       self.sender.idle.clone(),
        };
        self.fill();
        let sent = self.sender.to_writer.send(Ok(text)).await;
        sent.map_err(|_| WriterGone)
    }
}

impl Drop for TextStream {
    fn drop(&mut self) {
        // Those still with the writer follow when it is done with them.
        self.returned.close();
        while let Ok(buffer) = self.returned.try_recv() {
            self.sender.idle.put(buffer);
        }
        let none = Statements::Grouped(Vec::new());
        let filling = match &mut self.grouped {
            Some(grouped) => Statements::Grouped(grouped.main.unused()),
            None => std::mem::replace(&mut self.filling, none),
        };
        self.sender.idle.put(filling);
    }
}

#[cfg(test)]
mod tests {
    use {
        super::*,
        crate::{
            emit::{CellValue, GraphEmitter, SourceEmitter},
            iri::{
                ColumnNumber,
                ContentDigest,
                RowNumber,
                SourceIris,
                ViewNumber,
            },
            term,
        },
        futures::poll,
        std::cell::Cell,
    };

    /// Emit rows as a reader does, counting them.
    async fn read(sender: TextSender, rows: &Cell<u64>) -> anyhow::Result<()> {
        let iris = SourceIris::new(ContentDigest::new([1; 32]));
        let out = GraphEmitter::text(iris.graph(), sender);
        let mut source = SourceEmitter::new(iris, out);
        let mut view = source.view(ViewNumber(1), None)?;
        loop {
            let row = RowNumber(rows.get());
            let cell = CellValue::Text("x".repeat(100));
            view.row(row, row.0 + 1, &[(ColumnNumber(1), &cell)])?;
            view.value(row, ColumnNumber(1), &cell)?;
            view.flush_if_full().await?;
            rows.set(row.0 + 1);
        }
    }

    /// With nobody writing, a reader stops when its buffers are full, and
    /// every buffer the writer is done with lets it fill one more.
    #[tokio::test]
    async fn a_reader_waits_for_the_writer() {
        for syntax in [
            Syntax::NQuads,
            Syntax::NTriples,
            Syntax::TriG,
            Syntax::N3,
            Syntax::RdfXml,
            Syntax::JsonLd,
        ] {
            let (sender, mut texts) = TextSender::new(syntax, 4);
            let rows = Cell::new(0);
            let mut reader = Box::pin(read(sender, &rows));
            assert!(poll!(&mut reader).is_pending());
            let filled = rows.get();
            assert!(filled > 0);
            assert!(poll!(&mut reader).is_pending());
            assert_eq!(rows.get(), filled, "it does not read on");
            for _ in 0..5 {
                let before = rows.get();
                let text = texts.try_recv().unwrap().unwrap();
                let size = text.statements().as_bytes().len();
                assert!((BUFFER_BYTES..BUFFER_BYTES + 4096).contains(&size));
                assert_eq!(texts.len(), BUFFERS - 2, "all but the full one");
                assert!(poll!(&mut reader).is_pending());
                assert_eq!(rows.get(), before, "not before it is written");
                drop(text);
                assert!(poll!(&mut reader).is_pending());
                let more = rows.get() - before;
                assert!(more > 0 && more <= filled, "{more} rows");
            }
        }
    }

    /// Many files one after the other take no more buffers than one.
    #[tokio::test]
    async fn ended_files_leave_their_buffers() {
        for syntax in [
            Syntax::NQuads,
            Syntax::TriG,
            Syntax::N3,
            Syntax::RdfXml,
            Syntax::JsonLd,
        ] {
            let (sender, mut texts) = TextSender::new(syntax, 1);
            let idle = sender.idle.clone();
            for _ in 0..20 {
                // Polling by hand never gives Tokio its turn, and a channel
                // of a task that had too many turns looks full.
                tokio::task::yield_now().await;
                let rows = Cell::new(0);
                let mut reader = Box::pin(read(sender.clone(), &rows));
                assert!(poll!(&mut reader).is_pending());
                drop(texts.try_recv().unwrap());
                let written = texts.try_recv().unwrap();
                drop(reader);
                drop(written);
                while let Ok(text) = texts.try_recv() {
                    drop(text);
                }
                assert_eq!(idle.list().len(), BUFFERS);
                for buffer in idle.list().iter() {
                    assert!(buffer.as_bytes().is_empty());
                }
            }
        }
    }

    /// A writer that is gone ends a reader that waits for a buffer, whether
    /// its text was still on the way or being written.
    #[tokio::test]
    async fn a_reader_ends_with_the_writer() {
        for taken in [false, true] {
            let (sender, mut texts) = TextSender::new(Syntax::NQuads, 4);
            let rows = Cell::new(0);
            let mut reader = Box::pin(read(sender, &rows));
            assert!(poll!(&mut reader).is_pending());
            let text = taken.then(|| texts.try_recv().unwrap());
            drop(texts);
            let error = reader.await.unwrap_err();
            assert!(error.is::<WriterGone>(), "{error:#}");
            drop(text);
        }
    }

    /// The writer learns why the output cannot be completed; the text before
    /// it is not sent, and the reader ends.
    #[tokio::test]
    async fn an_unwritable_quad_is_for_the_writer() {
        let (sender, mut texts) = TextSender::new(Syntax::TriG, 1);
        let bad = NodeRef::new_unchecked("urn:x:a b").into();
        let mut out = GraphEmitter::text(bad, sender);
        let node = term::Node::parse("urn:x:s").unwrap();
        out.quad(
            node,
            crate::vocab::rdf::TYPE,
            crate::vocab::raw::ROW,
        );
        assert!(out.is_full(), "to be sent at once");
        out.flush().await.unwrap_err();
        assert!(matches!(
            texts.recv().await,
            Some(Err(UnwritableQuad::Grouped(
                GroupedError::Iri { .. }
            )))
        ));
    }
}
