//! Duplicate key detection in bounded memory.
//!
//! Every key of a view is recorded by its SHA-256 digest and row. Up to
//! [`KeyLedger::IN_MEMORY`] keys live in a hash map, so a duplicate among
//! them fails at once, naming the key. Beyond that the map is sorted and
//! spilled to the view's anonymous temporary file as a run of fixed 40-byte
//! records, and the runs are merged when the view ends; a duplicate across
//! runs fails then, naming both rows. A keyed view holds at most about
//! 40 MiB of keys in memory (briefly twice that while sorting a run) and, at
//! its end, one 160 KiB block per run; disk use is 40 bytes per key beyond
//! the first run.

use {
    crate::{
        iri::RowNumber,
        spill::{Extent, SpillError, SpillFile},
    },
    sha2::{Digest, Sha256},
    std::{
        cmp::Reverse,
        collections::{BinaryHeap, HashMap, hash_map::Entry},
    },
};

/// SHA-256 of a key's text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct KeyDigest([u8; 32]);

impl KeyDigest {
    fn of(key: &str) -> Self { Self(Sha256::digest(key.as_bytes()).into()) }
}

/// A key seen twice in one view.
#[derive(Debug, PartialEq, Eq)]
pub struct DuplicateKey {
    /// Known when both rows were still in memory.
    pub key:   Option<String>,
    pub first: RowNumber,
    pub again: RowNumber,
}

/// One key as it is sorted, spilled and merged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct KeyRecord {
    digest: KeyDigest,
    row:    RowNumber,
}

impl KeyRecord {
    const BYTES: usize = 40;

    fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.digest.0);
        out.extend_from_slice(&self.row.0.to_be_bytes());
    }

    /// The record at the start of `bytes`.
    fn decode(bytes: &[u8]) -> Option<Self> {
        let (digest, rest) = bytes.split_first_chunk()?;
        let (row, _) = rest.split_first_chunk()?;
        Some(Self {
            digest: KeyDigest(*digest),
            row:    RowNumber(u64::from_be_bytes(*row)),
        })
    }
}

/// Records written, and read back, at a time.
const BLOCK_RECORDS: usize = 4096;

/// The keys of one view.
#[derive(Debug)]
pub struct KeyLedger {
    cap:    usize,
    memory: HashMap<KeyDigest, RowNumber>,
    file:   SpillFile,
    /// The sorted runs in `file`, each as its blocks.
    runs:   Vec<Vec<Extent>>,
}

impl Default for KeyLedger {
    fn default() -> Self { Self::with_capacity(Self::IN_MEMORY) }
}

impl KeyLedger {
    /// Keys kept in memory before spilling a sorted run to disk.
    /// 900,000 entries fit one hash table allocation of 2^20 buckets.
    pub const IN_MEMORY: usize = 900_000;

    pub fn with_capacity(cap: usize) -> Self {
        Self {
            cap:    cap.max(1),
            memory: HashMap::new(),
            file:   SpillFile::default(),
            runs:   Vec::new(),
        }
    }

    /// Record `key` at `row`. Call [`Self::store`] after every row.
    pub fn insert(
        &mut self,
        key: &str,
        row: RowNumber,
    ) -> Result<(), DuplicateKey> {
        match self.memory.entry(KeyDigest::of(key)) {
            Entry::Occupied(e) => {
                Err(DuplicateKey {
                    key:   Some(key.to_owned()),
                    first: *e.get(),
                    again: row,
                })
            },
            Entry::Vacant(e) => {
                e.insert(row);
                Ok(())
            },
        }
    }

    /// Whether [`Self::store`] has a run to spill.
    pub fn is_full(&self) -> bool { self.memory.len() >= self.cap }

    fn sorted_memory(&self) -> Vec<KeyRecord> {
        let mut records: Vec<_> = self
            .memory
            .iter()
            .map(|(&digest, &row)| KeyRecord { digest, row })
            .collect();
        records.sort_unstable();
        records
    }

    /// Spill the keys in memory as a sorted run, if it is full of them. They
    /// stay there until the run is complete, so that none is lost if this
    /// future is dropped.
    pub async fn store(&mut self) -> Result<(), SpillError> {
        if !self.is_full() {
            return Ok(());
        }
        let records = self.sorted_memory();
        let mut run = Vec::with_capacity(records.len() / BLOCK_RECORDS + 1);
        let mut bytes = Vec::with_capacity(BLOCK_RECORDS * KeyRecord::BYTES);
        for block in records.chunks(BLOCK_RECORDS) {
            bytes.clear();
            block.iter().for_each(|r| r.encode(&mut bytes));
            run.push(self.file.append(&bytes).await?);
        }
        self.runs.push(run);
        self.memory.clear();
        Ok(())
    }

    /// Check keys across spilled runs. Without spills every duplicate was
    /// already reported by [`Self::insert`].
    pub async fn finish(
        mut self,
    ) -> Result<Result<(), DuplicateKey>, SpillError> {
        if self.runs.is_empty() {
            return Ok(Ok(()));
        }
        let memory = self.sorted_memory();
        let mut sources: Vec<Run> = std::mem::take(&mut self.runs)
            .into_iter()
            .map(Run::spilled)
            .collect();
        sources.push(Run::Memory(memory.into_iter()));
        let mut heap = BinaryHeap::new();
        for (i, s) in sources.iter_mut().enumerate() {
            if let Some(r) = s.next(&mut self.file).await? {
                heap.push(Reverse((r, i)));
            }
        }
        let mut previous: Option<KeyRecord> = None;
        while let Some(Reverse((record, i))) = heap.pop() {
            if let Some(p) = previous &&
                p.digest == record.digest
            {
                return Ok(Err(DuplicateKey {
                    key:   None,
                    first: p.row.min(record.row),
                    again: p.row.max(record.row),
                }));
            }
            previous = Some(record);
            if let Some(r) = sources[i].next(&mut self.file).await? {
                heap.push(Reverse((r, i)));
            }
        }
        Ok(Ok(()))
    }
}

/// A sorted run being merged.
enum Run {
    Spilled {
        blocks: std::vec::IntoIter<Extent>,
        /// The block being read, up to `at`.
        block:  Vec<u8>,
        at:     usize,
    },
    Memory(std::vec::IntoIter<KeyRecord>),
}

impl Run {
    fn spilled(blocks: Vec<Extent>) -> Self {
        Self::Spilled {
            blocks: blocks.into_iter(),
            block:  Vec::new(),
            at:     0,
        }
    }

    async fn next(
        &mut self,
        file: &mut SpillFile,
    ) -> Result<Option<KeyRecord>, SpillError> {
        match self {
            Self::Memory(records) => Ok(records.next()),
            Self::Spilled { blocks, block, at } => {
                if *at == block.len() {
                    let Some(next) = blocks.next() else {
                        return Ok(None);
                    };
                    *block = file.read(next, std::mem::take(block)).await?;
                    *at = 0;
                }
                let record = KeyRecord::decode(&block[*at..])
                    .ok_or(SpillError::Corrupt("a key ends after its block"))?;
                *at += KeyRecord::BYTES;
                Ok(Some(record))
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use {super::*, crate::spill::StalledDisk};

    impl KeyLedger {
        async fn record(&mut self, key: &str, row: u64) {
            self.insert(key, RowNumber(row)).unwrap();
            self.store().await.unwrap();
        }
    }

    #[test]
    fn a_duplicate_in_memory_fails_at_once_with_its_key() {
        let mut l = KeyLedger::default();
        l.insert("00123", RowNumber(0)).unwrap();
        l.insert("123", RowNumber(1)).unwrap();
        let dup = l.insert("00123", RowNumber(5)).unwrap_err();
        assert_eq!(dup, DuplicateKey {
            key:   Some("00123".into()),
            first: RowNumber(0),
            again: RowNumber(5),
        });
    }

    #[tokio::test]
    async fn a_duplicate_across_spilled_runs_fails_at_the_end() {
        let mut l = KeyLedger::with_capacity(3);
        for (i, k) in ["a", "b", "c", "d", "e", "b2", "f"].iter().enumerate() {
            l.record(k, i as u64).await;
        }
        l.record("c", 9).await;
        assert_eq!(l.runs.len(), 2);
        let dup = l.finish().await.unwrap().unwrap_err();
        assert_eq!(
            (dup.first, dup.again),
            (RowNumber(2), RowNumber(9))
        );
    }

    #[tokio::test]
    async fn distinct_keys_pass_after_spilling() {
        // Runs of one partial block, and of several with a partial last one.
        for (cap, keys) in [(4, 100), (2 * BLOCK_RECORDS + 5, 40_000)] {
            let mut l = KeyLedger::with_capacity(cap);
            for i in 0..keys {
                l.record(&format!("k{i}"), i).await;
            }
            assert!(l.runs.len() > 3);
            assert!(l.finish().await.unwrap().is_ok());
        }
    }

    /// Another task on the same thread keeps running while the disk is slow,
    /// and keys whose spill was given up on are still found.
    #[test]
    fn a_slow_disk_does_not_block_the_runtime() {
        StalledDisk::runtime().block_on(async {
            let mut l = KeyLedger::with_capacity(3);
            for (i, k) in ["a", "b", "c"].iter().enumerate() {
                l.insert(k, RowNumber(i as u64)).unwrap();
            }
            let disk = StalledDisk::stall();
            let mut store = Box::pin(l.store());
            assert!(futures::poll!(store.as_mut()).is_pending());
            drop(store);
            assert!(l.is_full() && l.runs.is_empty());
            disk.assert_not_blocked_by(l.store()).await.unwrap();
            assert!(l.memory.is_empty());
            l.record("b", 7).await;
            let disk = StalledDisk::stall();
            let dup = disk.assert_not_blocked_by(l.finish()).await.unwrap();
            assert_eq!(dup.unwrap_err(), DuplicateKey {
                key:   None,
                first: RowNumber(1),
                again: RowNumber(7),
            });
        });
    }
}
