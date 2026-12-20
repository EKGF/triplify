//! Keeps the values of candidate columns until their view ends, in memory
//! that does not grow with the number of rows.
//!
//! A value's suggestion can only be emitted once its whole column is known
//! to qualify. Reading the source again would need a second download,
//! decompression and parse, so a [`ValueLog`] keeps each column's values:
//! the last [`BLOCK_BYTES`] in memory, and full blocks before them in the
//! view's [`Spool`]. Small views never reach the disk.

use crate::{
    iri::RowNumber,
    spill::{Extent, SpillError, SpillFile},
};

/// Encoded values a column keeps in memory before they go to the spool.
pub const BLOCK_BYTES: usize = 16 * 1024;

/// Blocks a view collects before they are written together.
const WRITE_BYTES: usize = 256 * 1024;

/// The blocks of one view's columns. Adding a block only takes memory;
/// [`Self::store`] writes the collected ones once there are
/// [`WRITE_BYTES`], so a small view has no file at all.
#[derive(Debug, Default)]
pub struct Spool {
    file:    SpillFile,
    /// The blocks after those in `file`.
    pending: Vec<u8>,
}

impl Spool {
    #[cfg(test)]
    pub(crate) fn new_in(directory: std::path::PathBuf) -> Self {
        Self {
            file: SpillFile::new_in(directory),
            ..Self::default()
        }
    }

    /// Add a block.
    fn put(&mut self, bytes: &[u8]) -> Extent {
        let start = self.file.end() + self.pending.len() as u64;
        self.pending.extend_from_slice(bytes);
        Extent::new(start, bytes.len())
    }

    /// Whether enough is collected for [`Self::store`] to write it.
    pub fn is_full(&self) -> bool { self.pending.len() >= WRITE_BYTES }

    /// Write the collected blocks, if there are enough.
    pub async fn store(&mut self) -> Result<(), SpillError> {
        if self.is_full() {
            self.file.append(&self.pending).await?;
            self.pending.clear();
            // After a row of many columns or of long texts.
            self.pending.shrink_to(WRITE_BYTES + BLOCK_BYTES);
        }
        Ok(())
    }

    /// The contents of `block`, in `buffer`'s allocation.
    async fn read(
        &mut self,
        block: Extent,
        mut buffer: Vec<u8>,
    ) -> Result<Vec<u8>, SpillError> {
        let Some(start) = block.start().checked_sub(self.file.end()) else {
            return self.file.read(block, buffer).await;
        };
        let bytes = usize::try_from(start)
            .ok()
            .and_then(|start| self.pending.get(start..)?.get(..block.len()))
            .ok_or(SpillError::Corrupt("a block of another view"))?;
        buffer.clear();
        buffer.extend_from_slice(bytes);
        Ok(buffer)
    }
}

/// The rows and texts of one column, in the order they were read.
///
/// Each value is its row's distance from the previous value's row and its
/// text's length, both as LEB128, then the text. Blocks hold whole values.
#[derive(Debug, Default)]
pub struct ValueLog {
    blocks:     Vec<Extent>,
    tail:       Vec<u8>,
    last:       u64,
    values:     usize,
    text_bytes: usize,
}

impl ValueLog {
    /// The number of values.
    pub fn len(&self) -> usize { self.values }

    pub fn is_empty(&self) -> bool { self.values == 0 }

    /// The total length of the texts.
    pub fn text_bytes(&self) -> usize { self.text_bytes }

    pub fn push(&mut self, row: RowNumber, text: &str, spool: &mut Spool) {
        // Two LEB128 integers take at most 20 bytes.
        if !self.tail.is_empty() &&
            self.tail.len() + text.len() + 20 > BLOCK_BYTES
        {
            self.blocks.push(spool.put(&self.tail));
            self.tail.clear();
            // After a text longer than a block.
            self.tail.shrink_to(BLOCK_BYTES);
        }
        self.put_number(row.0.wrapping_sub(self.last));
        self.put_number(text.len() as u64);
        self.tail.extend_from_slice(text.as_bytes());
        self.last = row.0;
        self.values += 1;
        self.text_bytes += text.len();
    }

    fn put_number(&mut self, mut n: u64) {
        while n >= 0x80 {
            self.tail.push(n as u8 | 0x80);
            n >>= 7;
        }
        self.tail.push(n as u8);
    }

    /// Read the values back, one block in memory at a time.
    pub fn into_reader(self) -> ValueReader {
        ValueReader {
            blocks: self.blocks.into_iter(),
            tail:   self.tail,
            block:  Vec::new(),
            at:     0,
            row:    0,
            left:   self.values,
        }
    }
}

/// Reads a [`ValueLog`] back in order.
#[derive(Debug)]
pub struct ValueReader {
    blocks: std::vec::IntoIter<Extent>,
    tail:   Vec<u8>,
    /// The block being read, up to `at`.
    block:  Vec<u8>,
    at:     usize,
    row:    u64,
    left:   usize,
}

impl ValueReader {
    /// The number of values not read yet.
    pub fn remaining(&self) -> usize { self.left }

    /// Whether [`Self::load`] must come before [`Self::next_value`].
    pub fn must_load(&self) -> bool {
        self.at == self.block.len() && self.left > 0
    }

    /// Get the next block; `spool` is the one the log was written to.
    pub async fn load(&mut self, spool: &mut Spool) -> Result<(), SpillError> {
        self.at = 0;
        let used = std::mem::take(&mut self.block);
        // Taken off the list only once read, so that nothing is skipped if
        // this future is dropped.
        self.block = match self.blocks.as_slice().first() {
            Some(&block) => spool.read(block, used).await?,
            None => std::mem::take(&mut self.tail),
        };
        self.blocks.next();
        Ok(())
    }

    /// The next value, from the block in memory.
    pub fn next_value(
        &mut self,
    ) -> Result<Option<(RowNumber, &str)>, SpillError> {
        if self.left == 0 {
            return Ok(None);
        }
        self.row = self.row.wrapping_add(self.number()?);
        let len = self.number()?;
        let start = self.at;
        let text = start
            .checked_add(usize::try_from(len).unwrap_or(usize::MAX))
            .and_then(|end| self.block.get(start..end))
            .ok_or(SpillError::Corrupt(
                "a value ends after its block",
            ))?;
        self.at += text.len();
        self.left -= 1;
        let text = std::str::from_utf8(text)
            .map_err(|_| SpillError::Corrupt("a text is not UTF-8"))?;
        Ok(Some((RowNumber(self.row), text)))
    }

    fn number(&mut self) -> Result<u64, SpillError> {
        let mut n = 0;
        for shift in (0..64).step_by(7) {
            let byte = *self.block.get(self.at).ok_or(SpillError::Corrupt(
                "a number ends after its block",
            ))?;
            self.at += 1;
            n |= u64::from(byte & 0x7F) << shift;
            if byte < 0x80 {
                return Ok(n);
            }
        }
        Err(SpillError::Corrupt("a number is too long"))
    }
}

#[cfg(test)]
mod tests {
    use {super::*, crate::spill::StalledDisk};

    async fn read(log: ValueLog, spool: &mut Spool) -> Vec<(u64, String)> {
        let mut reader = log.into_reader();
        let mut values = Vec::new();
        loop {
            if reader.must_load() {
                reader.load(spool).await.unwrap();
            }
            let Some((row, text)) = reader.next_value().unwrap() else {
                break;
            };
            values.push((row.0, text.to_owned()));
        }
        assert_eq!(reader.remaining(), 0);
        values
    }

    #[tokio::test]
    async fn a_short_column_stays_in_memory() {
        let mut spool = Spool::default();
        let mut log = ValueLog::default();
        log.push(RowNumber(3), "é", &mut spool);
        log.push(RowNumber(300), "", &mut spool);
        assert_eq!((log.len(), log.text_bytes()), (2, 2));
        assert_eq!(read(log, &mut spool).await, [
            (3, "é".into()),
            (300, String::new())
        ]);
        assert_eq!(spool.file.end(), 0);
    }

    /// Two columns of one view, with texts shorter than, as long as and
    /// longer than a block, and rows far apart, repeated and descending.
    #[tokio::test]
    async fn interleaved_columns_come_back_in_order() {
        let mut spool = Spool::default();
        let mut logs = [ValueLog::default(), ValueLog::default()];
        let mut want = [Vec::new(), Vec::new()];
        for i in 0..20_000u64 {
            let row = match i {
                7 => u64::MAX,
                8 => 0,
                9 => 0,
                _ => i * 1000,
            };
            for (c, log) in logs.iter_mut().enumerate() {
                let text = match i {
                    500 => "x".repeat(BLOCK_BYTES),
                    501 => "y".repeat(3 * BLOCK_BYTES),
                    502 => "z".repeat(BLOCK_BYTES - 20),
                    _ => format!("{c}:{i}"),
                };
                log.push(RowNumber(row), &text, &mut spool);
                want[c].push((row, text));
            }
            spool.store().await.unwrap();
        }
        assert!(spool.file.end() > 0 && !spool.pending.is_empty());
        for (log, want) in logs.into_iter().zip(want) {
            assert!(log.blocks.len() > 3);
            assert!(log.tail.capacity() <= BLOCK_BYTES);
            assert!(read(log, &mut spool).await == want);
        }
    }
    /// Another task on the same thread keeps running while the disk is slow,
    /// both when blocks are written and when they are read back. A write or
    /// a read given up on meanwhile loses nothing.
    #[test]
    fn a_slow_disk_does_not_block_the_runtime() {
        let dir = tempfile::tempdir().unwrap();
        StalledDisk::runtime().block_on(async {
            let mut spool = Spool::new_in(dir.path().to_owned());
            let mut log = ValueLog::default();
            let mut rows = 0;
            while !spool.is_full() {
                log.push(RowNumber(rows), "value", &mut spool);
                rows += 1;
            }
            let disk = StalledDisk::stall();
            let mut store = Box::pin(spool.store());
            assert!(futures::poll!(store.as_mut()).is_pending());
            drop(store);
            disk.assert_not_blocked_by(spool.store()).await.unwrap();
            assert!(spool.pending.is_empty());

            let mut reader = log.into_reader();
            assert!(reader.must_load());
            let disk = StalledDisk::stall();
            let mut load = Box::pin(reader.load(&mut spool));
            assert!(futures::poll!(load.as_mut()).is_pending());
            drop(load);
            disk.assert_not_blocked_by(reader.load(&mut spool))
                .await
                .unwrap();
            for row in 0..rows {
                if reader.must_load() {
                    reader.load(&mut spool).await.unwrap();
                }
                assert_eq!(
                    reader.next_value().unwrap(),
                    Some((RowNumber(row), "value"))
                );
            }
            assert!(reader.next_value().unwrap().is_none());
        });
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}
