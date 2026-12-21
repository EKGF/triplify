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
///
/// The blocks share one buffer: thousands of small ones, made on one thread
/// and dropped on another, would leave the allocator's memory in pieces.
pub(super) struct BlockWriter {
    target:   usize,
    bytes:    Vec<u8>,
    /// Where each block before the current one ends.
    ends:     Vec<usize>,
    previous: Vec<u8>,
}

impl BlockWriter {
    pub(super) fn new(target: usize) -> Self { Self::with_room(target, 0) }

    /// A writer with room for `bytes` in its first blocks together.
    fn with_room(target: usize, bytes: usize) -> Self {
        Self {
            target,
            bytes: Vec::with_capacity(bytes),
            ends: Vec::new(),
            previous: Vec::new(),
        }
    }

    /// Where the current block starts.
    fn start(&self) -> usize { self.ends.last().copied().unwrap_or(0) }

    /// Add a line greater than the one before it.
    pub(super) fn push(&mut self, line: &[u8]) {
        let size = self.bytes.len() - self.start();
        if size > 0 && size + line.len() > self.target {
            self.ends.push(self.bytes.len());
            self.previous.clear();
        }
        let shared = shared_prefix(&self.previous, line);
        self.number(shared);
        self.number(line.len() - shared);
        self.bytes.extend_from_slice(&line[shared..]);
        self.previous.truncate(shared);
        self.previous.extend_from_slice(&line[shared..]);
    }

    /// The blocks of every line since the last call.
    pub(super) fn take(&mut self) -> Vec<Block> {
        if self.start() < self.bytes.len() {
            self.ends.push(self.bytes.len());
        }
        self.previous.clear();
        let mut bytes = std::mem::take(&mut self.bytes);
        bytes.shrink_to_fit();
        let bytes = Bytes::from(bytes);
        let mut start = 0;
        std::mem::take(&mut self.ends)
            .into_iter()
            .map(|end| {
                let block = Block(bytes.slice(start..end));
                start = end;
                block
            })
            .collect()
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

/// Encoded lines, gathered until there are enough for one run.
///
/// They are copied into one buffer, which is used again for a later run:
/// batches held until they are sorted and dropped on another thread would
/// leave the allocator's memory in pieces.
#[derive(Default)]
pub(super) struct UnsortedRun {
    lines: Vec<u8>,
    order: Vec<SortLine>,
}

/// A line to sort, by where it is: the eight bytes after the prefix that all
/// lines of the run share decide most comparisons without touching the line.
#[derive(Clone, Copy)]
struct SortLine {
    window: u64,
    start:  usize,
    end:    usize,
}

impl SortLine {
    fn new(lines: &[u8], start: usize, end: usize, skip: usize) -> Self {
        let rest = &lines[start + skip..end];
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
        Self { window: u64::from_be_bytes(window), start, end }
    }

    fn of(self, lines: &[u8]) -> &[u8] { &lines[self.start..self.end] }
}

impl UnsortedRun {
    pub(super) fn bytes(&self) -> usize { self.lines.len() }

    /// Add lines; `size` is how many bytes the run is meant to have.
    pub(super) fn push(&mut self, lines: &EncodedLines, size: usize) {
        let lines = lines.as_bytes();
        if self.lines.capacity() < self.lines.len() + lines.len() {
            let room = size.max(self.lines.len()) + lines.len();
            self.lines.reserve_exact(room - self.lines.len());
        }
        self.lines.extend_from_slice(lines);
    }

    /// The lines in order, without duplicates, in blocks of about `target`
    /// bytes. Leaves this run empty.
    pub(super) fn sort(&mut self, target: usize) -> Vec<Block> {
        let Self { lines, order } = self;
        // Literals escape line feeds and IRIs cannot hold any, so each one
        // ends a line.
        let Some(first) = memchr::memchr(b'\n', lines) else {
            return Vec::new();
        };
        let first = &lines[..=first];
        let split = || {
            let mut start = 0;
            memchr::memchr_iter(b'\n', lines).map(move |end| {
                let line = (start, end + 1);
                start = end + 1;
                line
            })
        };
        let (mut count, mut skip) = (0, first.len());
        for (start, end) in split() {
            count += 1;
            if !lines[start..end].starts_with(&first[..skip]) {
                skip = shared_prefix(&first[..skip], &lines[start..end]);
            }
        }
        order.clear();
        order.reserve_exact(count);
        order.extend(
            split().map(|(start, end)| SortLine::new(lines, start, end, skip)),
        );
        order.sort_unstable_by(|a, b| {
            let window = a.window.cmp(&b.window);
            window.then_with(|| a.of(lines)[skip..].cmp(&b.of(lines)[skip..]))
        });
        order.dedup_by(|a, b| {
            a.window == b.window && a.of(lines) == b.of(lines)
        });
        // Lines of tables shrink to less than half.
        let mut writer = BlockWriter::with_room(target, lines.len() / 2);
        for line in order.iter() {
            writer.push(line.of(lines));
        }
        lines.clear();
        writer.take()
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
            let mut blocks = Vec::new();
            for part in lines.chunks(400) {
                part.iter().for_each(|line| writer.push(line));
                blocks.extend(writer.take());
            }
            assert!(writer.take().is_empty());
            assert_eq!(blocks.len() == 2, target == 1 << 20);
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
