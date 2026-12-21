//! RDFC-1.0 canonical output in bounded memory.
//!
//! RDFC-1.0 labels blank nodes, then serializes the dataset as canonical
//! N-Quads: every quad once, in code point order. Triplify emits no blank
//! nodes ([`EncodedLines`] can only hold ground quads), so nothing needs a
//! label and canonicalization is an external sort of the encoded lines that
//! drops duplicates. UTF-8 sorts by code point when compared by byte.
//!
//! Several threads sort runs of lines and pack them into blocks. The blocks,
//! not the lines, are what `sort-governor` sorts and spills, by their first
//! line; merging then opens each block when its first line is due.

mod merge;
mod run;

use {
    crate::encode::EncodedLines,
    anyhow::Context,
    async_fs_io::TempDir,
    merge::Merge,
    run::{Block, BlockWriter, FirstLine, UnsortedRun},
    sort_governor::{SortPlan, SortSession, SorterError},
    std::{
        collections::VecDeque,
        num::{NonZeroU16, ParseIntError},
    },
    tokio::{
        io::{AsyncWrite, AsyncWriteExt},
        task::JoinHandle,
    },
};

const MIB: usize = 1 << 20;

/// Runs merged at once; more runs are merged in passes.
const FAN_IN: u32 = 64;

/// Runs are sorted on at most this many threads, so that the budget still
/// gives each of them a long run.
const MAX_SORTERS: usize = 4;

/// The longest run; longer ones sort slower, and merging can hold enough of
/// these.
const MAX_RUN_BYTES: usize = 16 << 20;

/// The largest block. Merging holds one for every run.
const BLOCK_BYTES: usize = 32 << 10;

/// Sorted lines gathered before each write to the output.
const WRITE_BYTES: usize = 256 << 10;

/// The memory `--canonical` may sort in; what does not fit spills to disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SortMemory {
    mebibytes: NonZeroU16,
}

/// Not a usable [`SortMemory`].
#[derive(Debug, thiserror::Error)]
pub enum InvalidSortMemory {
    #[error("not a number of MiB: {0}")]
    Number(#[from] ParseIntError),
    #[error("{0} MiB is too little to sort in; the minimum is {min} MiB", min = SortMemory::MIN_MIB)]
    TooSmall(NonZeroU16),
}

impl SortMemory {
    /// The smallest accepted budget, in MiB.
    pub const MIN_MIB: u16 = 16;

    /// A budget of this many MiB.
    pub fn try_from_mib(
        mebibytes: NonZeroU16,
    ) -> Result<Self, InvalidSortMemory> {
        if mebibytes.get() < Self::MIN_MIB {
            return Err(InvalidSortMemory::TooSmall(mebibytes));
        }
        Ok(Self { mebibytes })
    }

    /// Make glibc return freed memory to the system, for the whole process.
    ///
    /// By default glibc keeps ever larger freed buffers in every thread's
    /// arena, which can take more than the budget again. Fixed limits
    /// prevent that, but returning buffers too eagerly costs time, so a
    /// larger budget lets it keep larger ones.
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    pub fn limit_allocator(self) {
        const TRIM: libc::c_int = 8 << 20;
        // A 64th of the budget.
        let largest = (libc::c_int::from(self.mebibytes.get()) << 14)
            .clamp(1 << 20, 4 << 20);
        // SAFETY: `mallopt` only sets parameters of the allocator. A refusal
        // leaves the default, which is correct but uses more memory.
        unsafe {
            libc::mallopt(libc::M_MMAP_THRESHOLD, largest);
            libc::mallopt(libc::M_TRIM_THRESHOLD, TRIM);
        }
    }

    fn bytes(self) -> usize { usize::from(self.mebibytes.get()) * MIB }

    /// What one `sort-governor` session may use. There are two while a
    /// level is merged into the next.
    fn session(self) -> usize { self.bytes() / 4 }

    /// What gathering and sorting runs may use.
    fn sorting(self) -> usize { self.bytes() / 8 * 5 }

    /// What open blocks may use while merging, when nothing is being sorted
    /// but a run may be gathering.
    fn open_blocks(self) -> usize { self.bytes() / 8 * 3 }

    /// The size of a block, unless one line is longer.
    fn block_bytes(self) -> usize { BLOCK_BYTES.min(self.bytes() / 2048) }

    /// Runs sorted at once. Each takes its lines, as much again for its
    /// blocks, and an index.
    fn sorters(self) -> usize {
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
        cores
            .min(MAX_SORTERS)
            .min(self.sorting() / (4 * MIB))
            .max(1)
    }

    /// Lines gathered for one run.
    fn run_bytes(self) -> usize {
        let share = self.sorting() * 4 / (4 + 9 * self.sorters());
        share.min(MAX_RUN_BYTES)
    }

    fn plan(self) -> SortPlan {
        SortPlan::External {
            run_buffer_bytes: self.session() / 8,
            max_fan_in:       FAN_IN,
        }
    }
}

impl Default for SortMemory {
    fn default() -> Self {
        const DEFAULT: NonZeroU16 = NonZeroU16::new(256).unwrap();
        Self { mebibytes: DEFAULT }
    }
}

impl std::str::FromStr for SortMemory {
    type Err = InvalidSortMemory;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::try_from_mib(s.parse()?)
    }
}

impl std::fmt::Display for SortMemory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} MiB", self.mebibytes)
    }
}

/// Sorted runs, whose blocks one session keeps.
struct Level {
    session:       SortSession<FirstLine, Block>,
    runs:          usize,
    largest_block: usize,
}

impl Level {
    fn new(memory: SortMemory, scratch: &TempDir) -> Self {
        let session =
            SortSession::with_temp_dir(memory.plan(), scratch.path(), false)
                .with_memory_limit_bytes(memory.session() as u64);
        Self {
            session,
            runs: 0,
            largest_block: memory.block_bytes(),
        }
    }

    /// Whether one more run could take more open blocks than fit in memory.
    fn is_full(&self, open_blocks: usize) -> bool {
        self.runs >= 2 && (self.runs + 1) * self.largest_block > open_blocks
    }

    async fn push(&mut self, block: Block) -> Result<(), SorterError> {
        let first = block.first_line();
        let retained = block.retained_bytes(&first);
        self.largest_block = self.largest_block.max(retained);
        self.session.push_with_size(first, block, retained).await
    }
}

/// Sorts encoded lines and drops duplicates, within a [`SortMemory`].
/// Spilled runs live in a directory of their own under the system's
/// temporary directory. [`Self::close`] removes it, whatever happened
/// before; dropping the sorter removes it too, without waiting for
/// file operations still in flight.
pub(crate) struct CanonicalSorter {
    memory:      SortMemory,
    gathering:   UnsortedRun,
    /// Emptied runs, whose buffers are used again.
    spare:       Vec<UnsortedRun>,
    sorting:     VecDeque<JoinHandle<(Vec<Block>, UnsortedRun)>>,
    /// Bytes of blocks that merging may hold open.
    open_blocks: usize,
    /// A full level is merged into one run of the next.
    levels:      Vec<Level>,
    merging:     Option<Merge>,
    // Last, so that it is dropped last.
    scratch:     TempDir,
}

impl CanonicalSorter {
    pub(crate) async fn new(memory: SortMemory) -> anyhow::Result<Self> {
        Self::new_in(memory, &std::env::temp_dir()).await
    }

    async fn new_in(
        memory: SortMemory,
        parent: &std::path::Path,
    ) -> anyhow::Result<Self> {
        let scratch =
            TempDir::create_private(parent, "triplify-sort-")
                .await
                .context("cannot create a temporary directory to sort in")?;
        Ok(Self {
            memory,
            gathering: UnsortedRun::default(),
            spare: Vec::new(),
            sorting: VecDeque::new(),
            open_blocks: memory.open_blocks(),
            levels: vec![Level::new(memory, &scratch)],
            merging: None,
            scratch,
        })
    }

    fn explain(&self, error: SorterError) -> anyhow::Error {
        let hint = match &error {
            SorterError::MemoryBudget { .. } => {
                format!(
                    "a line is too long to sort in {}; raise \
                     --canonical-memory",
                    self.memory
                )
            },
            _ => format!("cannot sort in {}", self.scratch.path().display()),
        };
        anyhow::Error::new(error).context(hint)
    }

    /// Add the lines of one batch, sorting a run when there are enough.
    pub(crate) async fn push(
        &mut self,
        lines: EncodedLines,
    ) -> anyhow::Result<()> {
        let size = self.memory.run_bytes();
        self.gathering.push(&lines, size);
        drop(lines);
        if self.gathering.bytes() >= size {
            self.sort_gathered().await?;
        }
        Ok(())
    }

    /// Sort the gathered lines on another thread, once one is free.
    async fn sort_gathered(&mut self) -> anyhow::Result<()> {
        while self.sorting.len() >= self.memory.sorters() {
            self.store_sorted().await?;
        }
        let empty = self.spare.pop().unwrap_or_default();
        let mut run = std::mem::replace(&mut self.gathering, empty);
        let target = self.memory.block_bytes();
        let sorting = tokio::task::spawn_blocking(move || {
            let blocks = run.sort(target);
            (blocks, run)
        });
        self.sorting.push_back(sorting);
        Ok(())
    }

    /// Wait for the oldest run being sorted and store it.
    async fn store_sorted(&mut self) -> anyhow::Result<()> {
        let Some(sorting) = self.sorting.front_mut() else {
            return Ok(());
        };
        let (blocks, run) = sorting.await.context("sorting a run failed")?;
        self.sorting.pop_front();
        self.spare.push(run);
        for block in blocks {
            let pushed = self.levels[0].push(block).await;
            pushed.map_err(|e| self.explain(e))?;
        }
        self.levels[0].runs += 1;
        if self.levels[0].is_full(self.open_blocks) {
            // Merging needs the memory that sorting uses.
            while !self.sorting.is_empty() {
                Box::pin(self.store_sorted()).await?;
            }
            self.spare.clear();
            let mut level = 0;
            while self.levels[level].is_full(self.open_blocks) {
                self.merge_up(level).await?;
                level += 1;
            }
        }
        Ok(())
    }

    /// Merge every run of a level into one run of the next.
    async fn merge_up(&mut self, level: usize) -> anyhow::Result<()> {
        if self.levels.len() == level + 1 {
            self.levels.push(Level::new(self.memory, &self.scratch));
        }
        self.start_merge(level).await?;
        let mut writer = BlockWriter::new(self.memory.block_bytes());
        let mut lines = Vec::with_capacity(WRITE_BYTES);
        let mut more = true;
        while more {
            lines.clear();
            more = self.merged_lines(&mut lines).await?;
            for line in lines.split_inclusive(|&b| b == b'\n') {
                writer.push(line);
            }
            for block in writer.take() {
                let pushed = self.levels[level + 1].push(block).await;
                pushed.map_err(|e| self.explain(e))?;
            }
        }
        self.levels[level + 1].runs += 1;
        if let Some(mut merged) = self.merging.take() {
            let closed = merged.close().await;
            closed.map_err(|e| self.explain(e))?;
        }
        self.levels[level] = Level::new(self.memory, &self.scratch);
        Ok(())
    }

    async fn start_merge(&mut self, level: usize) -> anyhow::Result<()> {
        let finished = self.levels[level].session.finish().await;
        let blocks = finished.map_err(|e| self.explain(e))?;
        let started = self.merging.insert(Merge::new(blocks)).start().await;
        started.map_err(|e| self.explain(e))
    }

    /// Append merged lines to `out`; `false` when there are no more.
    async fn merged_lines(
        &mut self,
        out: &mut Vec<u8>,
    ) -> anyhow::Result<bool> {
        let Some(merge) = self.merging.as_mut() else {
            return Ok(false);
        };
        let filled = merge.fill(out, WRITE_BYTES).await;
        filled.map_err(|e| self.explain(e))
    }

    /// Write every distinct line in order.
    pub(crate) async fn write_to<W: AsyncWrite + Unpin>(
        &mut self,
        sink: &mut W,
    ) -> anyhow::Result<()> {
        self.sort_gathered().await?;
        while !self.sorting.is_empty() {
            self.store_sorted().await?;
        }
        self.gathering = UnsortedRun::default();
        self.spare.clear();
        let top = self.levels.len() - 1;
        for level in 0..top {
            self.merge_up(level).await?;
        }
        self.start_merge(top).await?;
        let mut lines = Vec::with_capacity(WRITE_BYTES);
        let mut more = true;
        while more {
            lines.clear();
            more = self.merged_lines(&mut lines).await?;
            sink.write_all(&lines).await?;
        }
        Ok(())
    }

    /// Wait for pending file operations and remove the spilled runs.
    pub(crate) async fn close(mut self) -> anyhow::Result<()> {
        if let Some(merging) = self.merging.as_mut() {
            merging.close().await?;
        }
        for level in &mut self.levels {
            level.session.abort().await?;
        }
        self.scratch
            .remove()
            .await
            .context("cannot remove the sorted runs")
    }
}

#[cfg(test)]
mod tests {
    use {
        super::*,
        crate::{
            emit::{Node, Object, QuadBatch, Triple},
            encode::Encoding,
            vocab::{raw, xsd},
        },
        oxrdf::{
            Dataset,
            Literal,
            NamedNode,
            graph::{CanonicalizationAlgorithm, CanonicalizationHashAlgorithm},
        },
        std::sync::Arc,
    };

    const SMALL: SortMemory =
        SortMemory { mebibytes: NonZeroU16::new(16).unwrap() };

    fn node(s: String) -> Node { Arc::new(NamedNode::new(s).unwrap()) }

    /// Every escaped character and its neighbours, every literal shape, and
    /// triples repeated within a graph and across graphs.
    fn batches(rows: u32) -> Vec<(Node, Vec<Triple>)> {
        let characters: String = ('\0'..='\u{A0}')
            .chain([
                '\u{2028}',
                '\u{D7FF}',
                '\u{E000}',
                '\u{FFFD}',
                '\u{FFFE}',
                '\u{FFFF}',
                '\u{10000}',
                '\u{1FFFE}',
                '\u{10FFFF}',
            ])
            .collect();
        let mut objects: Vec<Object> = characters
            .chars()
            .map(|c| Literal::new_simple_literal(c).into())
            .collect();
        objects.extend([
            Literal::new_simple_literal(&characters).into(),
            Literal::new_simple_literal("").into(),
            Literal::new_typed_literal("a", xsd::STRING).into(),
            Literal::new_simple_literal("a").into(),
            Literal::new_typed_literal("1", xsd::INTEGER).into(),
            Literal::new_language_tagged_literal("a", "en")
                .unwrap()
                .into(),
            Literal::new_language_tagged_literal("a", "en-US")
                .unwrap()
                .into(),
            Object::Static(raw::VALUE),
            Object::Node(node("http://example.org/é".into())),
        ]);
        (0..3)
            .map(|g| {
                let triples = (0..rows)
                    .flat_map(|r| {
                        // Rows descend and repeat.
                        let subject = node(format!("urn:s:{}", (rows - r) / 2));
                        objects.iter().map(move |o| {
                            Triple {
                                subject:   Arc::clone(&subject),
                                predicate: raw::LITERAL_VALUE.into(),
                                object:    o.clone(),
                            }
                        })
                    })
                    .collect();
                (node(format!("urn:g:{g}")), triples)
            })
            .collect()
    }

    /// What oxrdf's RDFC-1.0 implementation makes of the same quads.
    fn oxrdf_canonical(
        batches: &[(Node, Vec<Triple>)],
        encoding: Encoding,
    ) -> String {
        let mut dataset = Dataset::new();
        for (graph, triples) in batches {
            let batch = QuadBatch::Triples {
                graph:   Arc::clone(graph),
                triples: triples.clone(),
            };
            for quad in batch.into_quads(encoding == Encoding::NQuads) {
                dataset.insert(&quad);
            }
        }
        dataset.canonicalize(CanonicalizationAlgorithm::Rdfc10 {
            hash_algorithm: CanonicalizationHashAlgorithm::Sha256,
        });
        let mut lines: Vec<String> =
            dataset.iter().map(|q| format!("{q} .\n")).collect();
        lines.sort_unstable();
        lines.concat()
    }

    async fn fill(
        sorter: &mut CanonicalSorter,
        batches: &[(Node, Vec<Triple>)],
        encoding: Encoding,
    ) {
        // Batches arrive in parts, as a source emits them.
        let parts = batches.iter().flat_map(|(graph, triples)| {
            triples.chunks(4096).map(move |part| (graph, part))
        });
        for (graph, triples) in parts {
            let batch = encoding
                .encode(QuadBatch::Triples {
                    graph:   Arc::clone(graph),
                    triples: triples.to_vec(),
                })
                .unwrap();
            let QuadBatch::Encoded(lines) = batch else {
                panic!("not encoded")
            };
            sorter.push(lines).await.unwrap();
        }
    }

    async fn entries(dir: &std::path::Path) -> usize {
        let mut dir = async_fs_io::DirectoryReader::open(dir).await.unwrap();
        let mut count = 0;
        while dir.next().await.unwrap().is_some() {
            count += 1;
        }
        count
    }

    #[tokio::test]
    async fn equals_oxrdf_in_memory_and_spilled() {
        for (rows, spills) in [(4, false), (400, true)] {
            let batches = batches(rows);
            for encoding in [Encoding::NQuads, Encoding::NTriples] {
                let dir = tempfile::tempdir().unwrap();
                let mut sorter =
                    CanonicalSorter::new_in(SMALL, dir.path()).await.unwrap();
                fill(&mut sorter, &batches, encoding).await;
                assert_eq!(
                    entries(sorter.scratch.path()).await > 0,
                    spills,
                    "{rows} rows"
                );
                let mut out = Vec::new();
                sorter.write_to(&mut out).await.unwrap();
                sorter.close().await.unwrap();
                assert!(
                    String::from_utf8(out).unwrap() ==
                        oxrdf_canonical(&batches, encoding),
                    "{rows} rows, {encoding:?}"
                );
                assert_eq!(entries(dir.path()).await, 0, "runs are removed");
            }
        }
    }

    /// More runs than may be merged at once, at every level.
    #[tokio::test]
    async fn full_levels_merge_into_the_next() {
        let batches = batches(400);
        let dir = tempfile::tempdir().unwrap();
        let mut sorter =
            CanonicalSorter::new_in(SMALL, dir.path()).await.unwrap();
        sorter.open_blocks = 0; // Two runs fill a level.
        fill(&mut sorter, &batches, Encoding::NQuads).await;
        let mut out = Vec::new();
        sorter.write_to(&mut out).await.unwrap();
        assert!(sorter.levels.len() > 2, "{}", sorter.levels.len());
        sorter.close().await.unwrap();
        assert!(
            String::from_utf8(out).unwrap() ==
                oxrdf_canonical(&batches, Encoding::NQuads)
        );
        assert_eq!(entries(dir.path()).await, 0, "runs are removed");
    }

    /// The escapes RDFC-1.0 prescribes, spelled out rather than compared.
    #[tokio::test]
    async fn escapes_exactly_what_canonical_nquads_escapes() {
        let mut sorter = CanonicalSorter::new(SMALL).await.unwrap();
        let text = "\0\u{7}\u{8}\t\n\u{B}\u{C}\r\u{E}\u{1F} \
                    \"'\\\u{7F}\u{80}é\u{FFFD}\u{FFFE}\u{FFFF}\u{1FFFE}";
        let triple = Triple {
            subject:   node("urn:s".into()),
            predicate: raw::VALUE.into(),
            object:    Literal::new_typed_literal(text, xsd::STRING).into(),
        };
        fill(
            &mut sorter,
            &[(node("urn:g".into()), vec![triple])],
            Encoding::NQuads,
        )
        .await;
        let mut out = Vec::new();
        sorter.write_to(&mut out).await.unwrap();
        sorter.close().await.unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            format!(
                "<urn:s> {} \"{}{}\u{80}é\u{FFFD}{}\u{1FFFE}\" <urn:g> .\n",
                raw::VALUE,
                r"\u0000\u0007\b\t\n\u000B\f\r\u000E\u001F ",
                r#"\"'\\\u007F"#,
                r"\uFFFE\uFFFF",
            )
        );
    }

    /// A sink that is full, like a disk or a closed pipe.
    struct Full;

    impl AsyncWrite for Full {
        fn poll_write(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
            _: &[u8],
        ) -> std::task::Poll<std::io::Result<usize>> {
            Err(std::io::ErrorKind::StorageFull.into()).into()
        }

        fn poll_flush(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            Ok(()).into()
        }

        fn poll_shutdown(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            Ok(()).into()
        }
    }

    #[tokio::test]
    async fn runs_are_removed_after_a_failed_write() {
        let dir = tempfile::tempdir().unwrap();
        let mut sorter =
            CanonicalSorter::new_in(SMALL, dir.path()).await.unwrap();
        fill(&mut sorter, &batches(400), Encoding::NQuads).await;
        assert!(
            entries(sorter.scratch.path()).await > 0,
            "spilled"
        );
        sorter.write_to(&mut Full).await.unwrap_err();
        sorter.close().await.unwrap();
        assert_eq!(entries(dir.path()).await, 0);
    }

    /// Cancelled at every step: while filling, merging and writing.
    #[tokio::test]
    async fn runs_are_removed_after_cancellation() {
        let batches = batches(400);
        for polls in [1, 10, 40, 160, 640] {
            let dir = tempfile::tempdir().unwrap();
            let mut sorter =
                CanonicalSorter::new_in(SMALL, dir.path()).await.unwrap();
            {
                let work = async {
                    fill(&mut sorter, &batches, Encoding::NQuads).await;
                    sorter.write_to(&mut tokio::io::sink()).await.unwrap();
                };
                tokio::pin!(work);
                let mut left = polls;
                std::future::poll_fn(|cx| {
                    left -= 1;
                    if left == 0 {
                        return std::task::Poll::Ready(());
                    }
                    work.as_mut().poll(cx)
                })
                .await;
            }
            sorter.close().await.unwrap();
            assert_eq!(
                entries(dir.path()).await,
                0,
                "after {polls} polls"
            );
        }
    }

    #[tokio::test]
    async fn a_line_beyond_the_budget_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let mut sorter =
            CanonicalSorter::new_in(SMALL, dir.path()).await.unwrap();
        let triple = Triple {
            subject:   node("urn:s".into()),
            predicate: raw::VALUE.into(),
            object:    Literal::new_simple_literal("x".repeat(16 * MIB)).into(),
        };
        let batch = Encoding::NTriples
            .encode(QuadBatch::Triples {
                graph:   node("urn:g".into()),
                triples: vec![triple],
            })
            .unwrap();
        let QuadBatch::Encoded(lines) = batch else {
            panic!("not encoded")
        };
        sorter.push(lines).await.unwrap();
        let error = sorter.write_to(&mut tokio::io::sink()).await.unwrap_err();
        assert!(
            error.to_string().contains("--canonical-memory"),
            "{error:#}"
        );
        sorter.close().await.unwrap();
        assert_eq!(entries(dir.path()).await, 0);
    }

    #[test]
    fn memory_is_a_number_of_mebibytes() {
        assert_eq!("16".parse::<SortMemory>().unwrap(), SMALL);
        assert_eq!(SortMemory::default().to_string(), "256 MiB");
        for bad in ["15", "0", "-1", "1G", ""] {
            assert!(bad.parse::<SortMemory>().is_err(), "{bad:?}");
        }
    }
}
