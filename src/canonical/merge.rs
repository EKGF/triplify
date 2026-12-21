//! Merges sorted runs, reading their blocks in the order of first lines.

use {
    super::run::{Block, BlockCursor, FirstLine},
    sort_governor::{SortOutput, SorterError},
    std::{
        cmp::Reverse,
        collections::{BinaryHeap, binary_heap::PeekMut},
    },
};

/// The distinct lines of every run, in order.
///
/// The blocks of one run do not overlap, so at most one block of each run is
/// open at a time.
pub(super) struct Merge {
    blocks: SortOutput<Block>,
    /// The next block, not open yet because its lines come later.
    next:   Option<(FirstLine, Block)>,
    open:   BinaryHeap<Reverse<BlockCursor>>,
    last:   Vec<u8>,
}

impl Merge {
    pub(super) fn new(blocks: SortOutput<Block>) -> Self {
        Self {
            blocks,
            next: None,
            open: BinaryHeap::new(),
            last: Vec::new(),
        }
    }

    /// Read ahead to the first block.
    pub(super) async fn start(&mut self) -> Result<(), SorterError> {
        self.read_block().await
    }

    async fn read_block(&mut self) -> Result<(), SorterError> {
        use futures::TryStreamExt;
        let block = self.blocks.try_next().await?;
        self.next = block.map(|block| (block.first_line(), block));
        Ok(())
    }

    /// Append lines to `out` until it holds about `size` bytes; `false`
    /// when there are no more.
    pub(super) async fn fill(
        &mut self,
        out: &mut Vec<u8>,
        size: usize,
    ) -> Result<bool, SorterError> {
        while out.len() < size {
            // Open every block that may hold the next line.
            while let Some((first, _)) = &self.next &&
                self.open
                    .peek()
                    .is_none_or(|Reverse(c)| first.as_bytes() <= c.line())
            {
                if let Some((_, block)) = self.next.take() {
                    self.open.push(Reverse(BlockCursor::new(block)));
                }
                self.read_block().await?;
            }
            let until = self.next.as_ref().map(|(first, _)| first.as_bytes());
            if !Self::drain(&mut self.open, &mut self.last, until, out, size) {
                return Ok(self.next.is_some());
            }
        }
        Ok(true)
    }

    /// Write open lines before `until`; `false` when no block is open.
    fn drain(
        open: &mut BinaryHeap<Reverse<BlockCursor>>,
        last: &mut Vec<u8>,
        until: Option<&[u8]>,
        out: &mut Vec<u8>,
        size: usize,
    ) -> bool {
        while let Some(mut top) = open.peek_mut() {
            let line = top.0.line();
            if out.len() >= size || until.is_some_and(|until| line >= until) {
                return true;
            }
            if line != last.as_slice() {
                out.extend_from_slice(line);
                last.clear();
                last.extend_from_slice(line);
            }
            if !top.0.advance() {
                PeekMut::pop(top);
            }
        }
        until.is_some()
    }

    pub(super) async fn close(&mut self) -> Result<(), SorterError> {
        self.blocks.close().await
    }
}
