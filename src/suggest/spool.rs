//! Keeps the values of candidate columns until their view ends, in memory
//! that does not grow with the number of rows.
//!
//! A value's suggestion can only be emitted once its whole column is known
//! to qualify. Reading the source again would need a second download,
//! decompression and parse, so a [`ValueLog`] keeps each column's values:
//! the last [`BLOCK_BYTES`] in memory, and full blocks before them in the
//! view's [`Spool`]. Short columns never reach the disk.

use {
    crate::iri::RowNumber,
    std::{
        fs::File,
        io::{self, Read, Seek, SeekFrom, Write},
    },
};

/// Encoded values a column keeps in memory before they go to the spool.
pub const BLOCK_BYTES: usize = 16 * 1024;

/// The blocks of one view's columns, in an anonymous temporary file that
/// exists only once there is a block to write. The operating system removes
/// it when it is closed, however the process ends.
#[derive(Debug, Default)]
pub struct Spool {
    file: Option<File>,
    end:  u64,
}

/// Where a block is in the [`Spool`].
#[derive(Debug, Clone, Copy)]
struct Block {
    start: u64,
    len:   usize,
}

impl Spool {
    /// Append a block. All writes come before the first read.
    fn write(&mut self, bytes: &[u8]) -> io::Result<Block> {
        let file = match &mut self.file {
            Some(file) => file,
            none => none.insert(tempfile::tempfile()?),
        };
        file.write_all(bytes)?;
        let block = Block { start: self.end, len: bytes.len() };
        self.end += bytes.len() as u64;
        Ok(block)
    }

    /// Replace the contents of `into` with `block`.
    fn read(&mut self, block: Block, into: &mut Vec<u8>) -> io::Result<()> {
        let file = self
            .file
            .as_mut()
            .ok_or_else(|| io::Error::other("block of another spool"))?;
        file.seek(SeekFrom::Start(block.start))?;
        into.resize(block.len, 0);
        file.read_exact(into)
    }
}

/// The rows and texts of one column, in the order they were read.
///
/// Each value is its row's distance from the previous value's row and its
/// text's length, both as LEB128, then the text. Blocks hold whole values.
#[derive(Debug, Default)]
pub struct ValueLog {
    blocks:     Vec<Block>,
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

    pub fn push(
        &mut self,
        row: RowNumber,
        text: &str,
        spool: &mut Spool,
    ) -> io::Result<()> {
        // Two LEB128 integers take at most 20 bytes.
        if !self.tail.is_empty() &&
            self.tail.len() + text.len() + 20 > BLOCK_BYTES
        {
            self.blocks.push(spool.write(&self.tail)?);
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
        Ok(())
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
    blocks: std::vec::IntoIter<Block>,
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

    /// The next value; `spool` is the one its log was written to.
    pub fn next(
        &mut self,
        spool: &mut Spool,
    ) -> io::Result<Option<(RowNumber, &str)>> {
        if self.left == 0 {
            return Ok(None);
        }
        if self.at == self.block.len() {
            match self.blocks.next() {
                Some(block) => spool.read(block, &mut self.block)?,
                None => self.block = std::mem::take(&mut self.tail),
            }
            self.at = 0;
        }
        self.row = self.row.wrapping_add(self.number()?);
        let len = usize::try_from(self.number()?).map_err(corrupt)?;
        let start = self.at;
        let text = start
            .checked_add(len)
            .and_then(|end| self.block.get(start..end))
            .ok_or_else(|| corrupt("a value ends after its block"))?;
        self.at += len;
        self.left -= 1;
        let text = std::str::from_utf8(text).map_err(corrupt)?;
        Ok(Some((RowNumber(self.row), text)))
    }

    fn number(&mut self) -> io::Result<u64> {
        let mut n = 0;
        for shift in (0..64).step_by(7) {
            let byte = *self
                .block
                .get(self.at)
                .ok_or_else(|| corrupt("a number ends after its block"))?;
            self.at += 1;
            n |= u64::from(byte & 0x7F) << shift;
            if byte < 0x80 {
                return Ok(n);
            }
        }
        Err(corrupt("a number is too long"))
    }
}

/// The temporary file does not hold what was written to it.
fn corrupt(
    cause: impl Into<Box<dyn std::error::Error + Send + Sync>>,
) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, cause)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(log: ValueLog, spool: &mut Spool) -> Vec<(u64, String)> {
        let mut reader = log.into_reader();
        let mut values = Vec::new();
        while let Some((row, text)) = reader.next(spool).unwrap() {
            values.push((row.0, text.to_owned()));
        }
        assert_eq!(reader.remaining(), 0);
        values
    }

    #[test]
    fn a_short_column_stays_in_memory() {
        let mut spool = Spool::default();
        let mut log = ValueLog::default();
        log.push(RowNumber(3), "é", &mut spool).unwrap();
        log.push(RowNumber(300), "", &mut spool).unwrap();
        assert_eq!((log.len(), log.text_bytes()), (2, 2));
        assert_eq!(read(log, &mut spool), [
            (3, "é".into()),
            (300, String::new())
        ]);
        assert!(spool.file.is_none());
    }

    /// Two columns of one view, with texts shorter than, as long as and
    /// longer than a block, and rows far apart, repeated and descending.
    #[test]
    fn interleaved_columns_come_back_in_order() {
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
                log.push(RowNumber(row), &text, &mut spool).unwrap();
                want[c].push((row, text));
            }
        }
        for (log, want) in logs.into_iter().zip(want) {
            assert!(log.blocks.len() > 3);
            assert!(log.tail.capacity() <= BLOCK_BYTES);
            assert!(read(log, &mut spool) == want);
        }
    }
}
