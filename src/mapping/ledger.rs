//! Duplicate key detection in bounded memory.
//!
//! Every key of a view is recorded by its SHA-256 digest and row. Up to
//! [`KeyLedger::IN_MEMORY`] keys live in a hash map, so a duplicate among
//! them fails at once, naming the key. Beyond that the map is sorted and
//! spilled to an anonymous temporary file as fixed 40-byte records, and the
//! runs are merged when the view ends; a duplicate across runs fails then,
//! naming both rows. A keyed view holds at most about 40 MiB of keys in
//! memory (briefly twice that while sorting a run), at any size; disk use
//! is 40 bytes per key beyond the first run.

use {
    crate::iri::RowNumber,
    sha2::{Digest, Sha256},
    std::{
        collections::{BinaryHeap, HashMap, hash_map::Entry},
        io::{BufReader, BufWriter, Read, Seek, Write},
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

const RECORD: usize = 40;

/// The keys of one view.
#[derive(Debug)]
pub struct KeyLedger {
    cap:    usize,
    memory: HashMap<KeyDigest, RowNumber>,
    runs:   Vec<std::fs::File>,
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
            runs:   Vec::new(),
        }
    }

    /// Record `key` at `row`.
    pub fn insert(
        &mut self,
        key: &str,
        row: RowNumber,
    ) -> anyhow::Result<Result<(), DuplicateKey>> {
        match self.memory.entry(KeyDigest::of(key)) {
            Entry::Occupied(e) => {
                return Ok(Err(DuplicateKey {
                    key:   Some(key.to_owned()),
                    first: *e.get(),
                    again: row,
                }));
            },
            Entry::Vacant(e) => {
                e.insert(row);
            },
        }
        if self.memory.len() >= self.cap {
            self.spill()?;
        }
        Ok(Ok(()))
    }

    fn sorted_memory(&mut self) -> Vec<(KeyDigest, RowNumber)> {
        let mut entries: Vec<_> = self.memory.drain().collect();
        entries.sort_unstable();
        entries
    }

    fn spill(&mut self) -> anyhow::Result<()> {
        let entries = self.sorted_memory();
        let mut file = tempfile::tempfile()?;
        {
            let mut w = BufWriter::new(&mut file);
            for (d, r) in entries {
                w.write_all(&d.0)?;
                w.write_all(&r.0.to_be_bytes())?;
            }
            w.flush()?;
        }
        file.rewind()?;
        self.runs.push(file);
        Ok(())
    }

    /// Check keys across spilled runs. Without spills every duplicate was
    /// already reported by [`Self::insert`].
    pub fn finish(mut self) -> anyhow::Result<Result<(), DuplicateKey>> {
        if self.runs.is_empty() {
            return Ok(Ok(()));
        }
        let memory = self.sorted_memory();
        let mut sources: Vec<Run> = std::mem::take(&mut self.runs)
            .into_iter()
            .map(|f| Run::File(BufReader::new(f)))
            .collect();
        sources.push(Run::Memory(memory.into_iter()));
        let mut heap = BinaryHeap::new();
        for (i, s) in sources.iter_mut().enumerate() {
            if let Some(e) = s.next()? {
                heap.push(std::cmp::Reverse((e, i)));
            }
        }
        let mut previous: Option<(KeyDigest, RowNumber)> = None;
        while let Some(std::cmp::Reverse((entry, i))) = heap.pop() {
            if let Some((d, first)) = previous &&
                d == entry.0
            {
                let (first, again) = if first <= entry.1 {
                    (first, entry.1)
                } else {
                    (entry.1, first)
                };
                return Ok(Err(DuplicateKey { key: None, first, again }));
            }
            previous = Some(entry);
            if let Some(e) = sources[i].next()? {
                heap.push(std::cmp::Reverse((e, i)));
            }
        }
        Ok(Ok(()))
    }
}

enum Run {
    File(BufReader<std::fs::File>),
    Memory(std::vec::IntoIter<(KeyDigest, RowNumber)>),
}

impl Run {
    fn next(&mut self) -> anyhow::Result<Option<(KeyDigest, RowNumber)>> {
        match self {
            Self::Memory(it) => Ok(it.next()),
            Self::File(r) => {
                let mut buf = [0u8; RECORD];
                match r.read_exact(&mut buf) {
                    Ok(()) => {},
                    Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                        return Ok(None);
                    },
                    Err(e) => return Err(e.into()),
                }
                let mut d = [0u8; 32];
                d.copy_from_slice(&buf[..32]);
                let mut r = [0u8; 8];
                r.copy_from_slice(&buf[32..]);
                Ok(Some((
                    KeyDigest(d),
                    RowNumber(u64::from_be_bytes(r)),
                )))
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_duplicate_in_memory_fails_at_once_with_its_key() {
        let mut l = KeyLedger::default();
        l.insert("00123", RowNumber(0)).unwrap().unwrap();
        l.insert("123", RowNumber(1)).unwrap().unwrap();
        let dup = l.insert("00123", RowNumber(5)).unwrap().unwrap_err();
        assert_eq!(dup, DuplicateKey {
            key:   Some("00123".into()),
            first: RowNumber(0),
            again: RowNumber(5),
        });
    }

    #[test]
    fn a_duplicate_across_spilled_runs_fails_at_the_end() {
        let mut l = KeyLedger::with_capacity(3);
        for (i, k) in ["a", "b", "c", "d", "e", "b2", "f"].iter().enumerate() {
            l.insert(k, RowNumber(i as u64)).unwrap().unwrap();
        }
        l.insert("c", RowNumber(9)).unwrap().unwrap();
        assert_eq!(l.runs.len(), 2);
        let dup = l.finish().unwrap().unwrap_err();
        assert_eq!(
            (dup.first, dup.again),
            (RowNumber(2), RowNumber(9))
        );
    }

    #[test]
    fn distinct_keys_pass_after_spilling() {
        let mut l = KeyLedger::with_capacity(4);
        for i in 0..100u64 {
            l.insert(&format!("k{i}"), RowNumber(i)).unwrap().unwrap();
        }
        assert!(l.finish().unwrap().is_ok());
    }
}
