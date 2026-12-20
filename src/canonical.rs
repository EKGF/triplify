//! RDFC-1.0 canonical output in bounded memory.
//!
//! RDFC-1.0 labels blank nodes, then serializes the dataset as canonical
//! N-Quads: every quad once, in code point order. Triplify emits no blank
//! nodes ([`EncodedLines`] can only hold ground quads), so nothing needs a
//! label and canonicalization is an external sort of the encoded lines that
//! drops duplicates. UTF-8 sorts by code point when compared by byte.

use {
    crate::encode::EncodedLines,
    anyhow::Context,
    bytes::Bytes,
    futures::TryStreamExt,
    serde::{Deserialize, Serialize},
    sort_governor::{SortOutput, SortPlan, SortSession, SorterError},
    std::num::{NonZeroU16, ParseIntError},
    tempfile::TempDir,
    tokio::io::{AsyncWrite, AsyncWriteExt},
};

const MIB: usize = 1 << 20;

/// Runs merged at once; more runs are merged in passes.
const FAN_IN: u32 = 64;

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

    fn bytes(self) -> usize { usize::from(self.mebibytes.get()) * MIB }

    /// The sorter spills a run when it fills this share of the budget; the
    /// rest is for merging.
    fn plan(self) -> SortPlan {
        SortPlan::External {
            run_buffer_bytes: self.bytes() / 8,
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

/// One canonical N-Quads or N-Triples line, with its line feed. Cloning
/// shares the bytes.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize,
)]
#[serde(transparent)]
struct CanonicalLine(Bytes);

impl CanonicalLine {
    /// Bytes the sorter accounts for: a row read back from a run holds its
    /// key and its value in separate buffers.
    fn retained_bytes(&self) -> usize {
        2 * (self.0.len() + std::mem::size_of::<Self>())
    }
}

/// Sorts encoded lines and drops duplicates, within a [`SortMemory`].
/// Spilled runs live in a directory of their own under the system's
/// temporary directory. [`Self::close`] removes it, whatever happened
/// before; dropping the sorter removes it too, without waiting for
/// file operations still in flight.
pub(crate) struct CanonicalSorter {
    memory:  SortMemory,
    session: SortSession<CanonicalLine, CanonicalLine>,
    sorted:  Option<SortOutput<CanonicalLine>>,
    // Last, so that it is dropped last.
    scratch: TempDir,
}

impl CanonicalSorter {
    pub(crate) fn new(memory: SortMemory) -> anyhow::Result<Self> {
        Self::new_in(memory, &std::env::temp_dir())
    }

    fn new_in(
        memory: SortMemory,
        parent: &std::path::Path,
    ) -> anyhow::Result<Self> {
        let scratch = TempDir::with_prefix_in("triplify-sort-", parent)
            .context("cannot create a temporary directory to sort in")?;
        let session =
            SortSession::with_temp_dir(memory.plan(), scratch.path(), true)
                .with_memory_limit_bytes(memory.bytes() as u64);
        Ok(Self { memory, session, sorted: None, scratch })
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

    /// Add the lines of one batch, spilling when the budget is full.
    pub(crate) async fn push(
        &mut self,
        lines: EncodedLines,
    ) -> anyhow::Result<()> {
        let mut rest = Bytes::from(lines.into_bytes());
        // Literals escape line feeds and IRIs cannot hold any, so each one
        // ends a line.
        while let Some(end) = memchr::memchr(b'\n', &rest) {
            let line = CanonicalLine(rest.split_to(end + 1));
            let retained = line.retained_bytes();
            let pushed = self
                .session
                .push_with_size(line.clone(), line, retained)
                .await;
            pushed.map_err(|e| self.explain(e))?;
        }
        Ok(())
    }

    /// Write every distinct line in order.
    pub(crate) async fn write_to<W: AsyncWrite + Unpin>(
        &mut self,
        sink: &mut W,
    ) -> anyhow::Result<()> {
        let finished = self.session.finish().await;
        self.sorted = Some(finished.map_err(|e| self.explain(e))?);
        let mut pending = Vec::with_capacity(WRITE_BYTES);
        while let Some(line) = self.next_line().await? {
            if pending.len() + line.0.len() > WRITE_BYTES {
                sink.write_all(&pending).await?;
                pending.clear();
            }
            if line.0.len() > WRITE_BYTES {
                sink.write_all(&line.0).await?;
            } else {
                pending.extend_from_slice(&line.0);
            }
        }
        sink.write_all(&pending).await?;
        Ok(())
    }

    async fn next_line(&mut self) -> anyhow::Result<Option<CanonicalLine>> {
        let Some(sorted) = self.sorted.as_mut() else {
            return Ok(None);
        };
        let next = sorted.try_next().await;
        next.map_err(|e| self.explain(e))
    }

    /// Wait for pending file operations and remove the spilled runs.
    pub(crate) async fn close(mut self) -> anyhow::Result<()> {
        if let Some(sorted) = self.sorted.as_mut() {
            sorted.close().await?;
        }
        self.session.abort().await?;
        let path = self.scratch.path().to_owned();
        tokio::fs::remove_dir_all(&path)
            .await
            .with_context(|| format!("cannot remove {}", path.display()))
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
        for (graph, triples) in batches {
            let batch = encoding
                .encode(QuadBatch::Triples {
                    graph:   Arc::clone(graph),
                    triples: triples.clone(),
                })
                .unwrap();
            let QuadBatch::Encoded(lines) = batch else {
                panic!("not encoded")
            };
            sorter.push(lines).await.unwrap();
        }
    }

    fn entries(dir: &std::path::Path) -> usize {
        std::fs::read_dir(dir).unwrap().count()
    }

    #[tokio::test]
    async fn equals_oxrdf_in_memory_and_spilled() {
        for (rows, spills) in [(4, false), (200, true)] {
            let batches = batches(rows);
            for encoding in [Encoding::NQuads, Encoding::NTriples] {
                let dir = tempfile::tempdir().unwrap();
                let mut sorter =
                    CanonicalSorter::new_in(SMALL, dir.path()).unwrap();
                fill(&mut sorter, &batches, encoding).await;
                assert_eq!(
                    entries(sorter.scratch.path()) > 0,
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
                assert_eq!(entries(dir.path()), 0, "runs are removed");
            }
        }
    }

    /// The escapes RDFC-1.0 prescribes, spelled out rather than compared.
    #[tokio::test]
    async fn escapes_exactly_what_canonical_nquads_escapes() {
        let mut sorter = CanonicalSorter::new(SMALL).unwrap();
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
        let mut sorter = CanonicalSorter::new_in(SMALL, dir.path()).unwrap();
        fill(&mut sorter, &batches(200), Encoding::NQuads).await;
        assert!(entries(sorter.scratch.path()) > 0, "spilled");
        sorter.write_to(&mut Full).await.unwrap_err();
        sorter.close().await.unwrap();
        assert_eq!(entries(dir.path()), 0);
    }

    /// Cancelled at every step: while filling, merging and writing.
    #[tokio::test]
    async fn runs_are_removed_after_cancellation() {
        let batches = batches(200);
        for polls in [1, 10, 40, 160, 640] {
            let dir = tempfile::tempdir().unwrap();
            let mut sorter =
                CanonicalSorter::new_in(SMALL, dir.path()).unwrap();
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
            assert_eq!(entries(dir.path()), 0, "after {polls} polls");
        }
    }

    #[tokio::test]
    async fn a_line_beyond_the_budget_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let mut sorter = CanonicalSorter::new_in(SMALL, dir.path()).unwrap();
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
        let error = sorter.push(lines).await.unwrap_err();
        assert!(
            error.to_string().contains("--canonical-memory"),
            "{error:#}"
        );
        sorter.close().await.unwrap();
        assert_eq!(entries(dir.path()), 0);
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
