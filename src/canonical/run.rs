//! Sorted runs of canonical lines, stored as blocks of front-coded lines.
//!
//! Neighbours in a sorted run usually share their subject, so each line is
//! stored as the number of leading bytes it shares with the line before it
//! and the bytes that differ. The first line of a block is stored whole: a
//! block can be read on its own.

use {
    crate::encode::EncodedLines,
    bytes::Bytes,
    serde::{Deserialize, Serialize},
    std::cmp::Ordering,
};

/// Front-coded lines in ascending order, without duplicates; never empty.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(transparent)]
pub(super) struct Block(Bytes);

/// The first line of a [`Block`], by which blocks are sorted.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize,
)]
#[serde(transparent)]
pub(super) struct FirstLine(Bytes);

impl FirstLine {
    pub(super) fn as_bytes(&self) -> &[u8] { &self.0 }
}

impl Block {
    pub(super) fn first_line(&self) -> FirstLine {
        let mut at = 0;
        let (_, length) = (self.number(&mut at), self.number(&mut at));
        FirstLine(self.0.slice(at..at + length))
    }

    /// Bytes this block and its key occupy: read back from disk, they have
    /// separate buffers.
    pub(super) fn retained_bytes(&self, first: &FirstLine) -> usize {
        self.0.len() + first.0.len() + 2 * std::mem::size_of::<Self>()
    }

    /// The LEB128 number at `at`, which moves past it.
    fn number(&self, at: &mut usize) -> usize {
        let mut value = 0;
        for shift in (0..usize::BITS).step_by(7) {
            let byte = self.0[*at];
            *at += 1;
            value |= usize::from(byte & 0x7F) << shift;
            if byte < 0x80 {
                break;
            }
        }
        value
    }
}

/// Reads the lines of one block. Cursors compare by their current line.
pub(super) struct BlockCursor {
    block: Block,
    next:  usize,
    line:  Vec<u8>,
}

impl BlockCursor {
    /// A cursor on the first line of `block`.
    pub(super) fn new(block: Block) -> Self {
        let mut cursor = Self { block, next: 0, line: Vec::new() };
        cursor.advance();
        cursor
    }

    pub(super) fn line(&self) -> &[u8] { &self.line }

    /// Move to the next line; `false` after the last one.
    pub(super) fn advance(&mut self) -> bool {
        if self.next == self.block.0.len() {
            return false;
        }
        let shared = self.block.number(&mut self.next);
        let length = self.block.number(&mut self.next);
        let end = self.next + length;
        self.line.truncate(shared);
        self.line.extend_from_slice(&self.block.0[self.next..end]);
        self.next = end;
        true
    }
}

impl PartialEq for BlockCursor {
    fn eq(&self, other: &Self) -> bool { self.line == other.line }
}

impl Eq for BlockCursor {}

impl PartialOrd for BlockCursor {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for BlockCursor {
    fn cmp(&self, other: &Self) -> Ordering { self.line.cmp(&other.line) }
}

/// Packs ascending lines into blocks of about `target` bytes.
pub(super) struct BlockWriter {
    target:   usize,
    bytes:    Vec<u8>,
    previous: Vec<u8>,
}

impl BlockWriter {
    pub(super) fn new(target: usize) -> Self {
        Self { target, bytes: Vec::new(), previous: Vec::new() }
    }

    /// Add a line greater than the one before it. Returns the block before
    /// this line when that one was full.
    pub(super) fn push(&mut self, line: &[u8]) -> Option<Block> {
        // Two LEB128 numbers take at most ten bytes each.
        let full = !self.bytes.is_empty() &&
            self.bytes.len() + line.len() + 20 > self.target;
        let done = if full { self.finish() } else { None };
        if self.bytes.is_empty() {
            self.bytes.reserve_exact(self.target.max(line.len() + 20));
            self.previous.clear();
        }
        let shared = shared_prefix(&self.previous, line);
        self.number(shared);
        self.number(line.len() - shared);
        self.bytes.extend_from_slice(&line[shared..]);
        self.previous.truncate(shared);
        self.previous.extend_from_slice(&line[shared..]);
        done
    }

    /// The last block, unless there were no lines since the one before.
    pub(super) fn finish(&mut self) -> Option<Block> {
        let bytes = std::mem::take(&mut self.bytes);
        (!bytes.is_empty()).then(|| Block(bytes.into()))
    }

    fn number(&mut self, mut value: usize) {
        while value >= 0x80 {
            self.bytes.push(value as u8 | 0x80);
            value >>= 7;
        }
        self.bytes.push(value as u8);
    }
}

/// How many leading bytes `a` and `b` have in common.
fn shared_prefix(a: &[u8], b: &[u8]) -> usize {
    let (wide_a, wide_b) = (a.as_chunks::<8>().0, b.as_chunks::<8>().0);
    let words = wide_a
        .iter()
        .zip(wide_b)
        .take_while(|(x, y)| x == y)
        .count();
    let rest = a[words * 8..].iter().zip(&b[words * 8..]);
    words * 8 + rest.take_while(|(x, y)| x == y).count()
}

/// Encoded batches, gathered until there are enough for one run.
#[derive(Default)]
pub(super) struct UnsortedRun {
    batches: Vec<EncodedLines>,
    bytes:   usize,
}

/// A line to sort: the eight bytes after the prefix that all lines of the
/// run share decide most comparisons without touching the line.
struct SortLine<'a> {
    window: u64,
    line:   &'a [u8],
}

impl<'a> SortLine<'a> {
    fn new(line: &'a [u8], skip: usize) -> Self {
        let rest = &line[skip..];
        let window = match rest.first_chunk::<8>() {
            Some(window) => *window,
            None => {
                // Zero sorts first, like the end of the line; a tie is
                // settled by the line itself.
                let mut window = [0; 8];
                window[..rest.len()].copy_from_slice(rest);
                window
            },
        };
        Self { window: u64::from_be_bytes(window), line }
    }
}

impl UnsortedRun {
    pub(super) fn bytes(&self) -> usize { self.bytes }

    pub(super) fn push(&mut self, lines: EncodedLines) {
        self.bytes += lines.as_bytes().len();
        self.batches.push(lines);
    }

    /// The lines in order, without duplicates, in blocks of about `target`
    /// bytes.
    pub(super) fn sort(self, target: usize) -> Vec<Block> {
        // Literals escape line feeds and IRIs cannot hold any, so each one
        // ends a line.
        let split = || {
            self.batches.iter().flat_map(|batch| {
                let bytes = batch.as_bytes();
                let mut start = 0;
                memchr::memchr_iter(b'\n', bytes).map(move |end| {
                    let line = &bytes[start..=end];
                    start = end + 1;
                    line
                })
            })
        };
        let Some(first) = split().next() else {
            return Vec::new();
        };
        let (mut count, mut skip) = (0, first.len());
        for line in split() {
            count += 1;
            if !line.starts_with(&first[..skip]) {
                skip = shared_prefix(&first[..skip], line);
            }
        }
        let mut lines = Vec::with_capacity(count);
        lines.extend(split().map(|line| SortLine::new(line, skip)));
        lines.sort_unstable_by(|a, b| {
            let window = a.window.cmp(&b.window);
            window.then_with(|| a.line[skip..].cmp(&b.line[skip..]))
        });
        lines.dedup_by(|a, b| a.window == b.window && a.line == b.line);
        let mut writer = BlockWriter::new(target);
        let mut blocks: Vec<Block> =
            lines.iter().filter_map(|l| writer.push(l.line)).collect();
        blocks.extend(writer.finish());
        blocks
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(blocks: Vec<Block>) -> Vec<Vec<u8>> {
        let mut lines = Vec::new();
        for block in blocks {
            let first = block.first_line();
            let mut cursor = BlockCursor::new(block);
            assert_eq!(cursor.line(), &first.0[..]);
            loop {
                lines.push(cursor.line().to_vec());
                if !cursor.advance() {
                    break;
                }
            }
        }
        lines
    }

    /// Lines shorter and longer than a comparison window, a length
    /// byte and a block, and lines that are a prefix of another.
    #[test]
    fn blocks_give_back_their_lines() {
        let mut lines: Vec<Vec<u8>> = (0..600)
            .map(|n| {
                let mut line = vec![b'a' + (n % 3) as u8; n];
                line.push(b'\n');
                line
            })
            .collect();
        lines.sort();
        for target in [1, 100, 1 << 20] {
            let mut writer = BlockWriter::new(target);
            let mut blocks: Vec<Block> =
                lines.iter().filter_map(|l| writer.push(l)).collect();
            blocks.extend(writer.finish());
            assert_eq!(blocks.len() == 1, target == 1 << 20);
            assert_eq!(read(blocks), lines, "{target}");
        }
    }

    #[test]
    fn shared_prefix_stops_at_the_first_difference() {
        let a = b"0123456789abcdefghij";
        for length in 0..=a.len() {
            assert_eq!(shared_prefix(a, &a[..length]), length);
            let mut b = a.to_vec();
            if let Some(byte) = b.get_mut(length) {
                *byte = b'!';
            }
            assert_eq!(shared_prefix(a, &b), length);
        }
    }
}
