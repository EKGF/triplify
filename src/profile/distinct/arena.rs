//! The bytes of a column's distinct values, in blocks that never move.

/// The size of the first block. Each next one is twice the size of the one
/// before, up to [`BLOCK`], so a column with few values holds little.
const FIRST: usize = 256;

/// The size of a block; a longer value gets a block of its own.
const BLOCK: usize = 256 << 10;

/// Where a value is in an [`Arena`].
#[derive(Debug, Clone, Copy)]
pub(super) struct Span {
    block: u32,
    start: u32,
    len:   u32,
}

/// Values packed into blocks, so that a value costs only its bytes.
#[derive(Debug, Default)]
pub(super) struct Arena {
    // bounded: the budget meters every block.
    blocks: Vec<Vec<u8>>,
}

impl Arena {
    /// What storing `len` more bytes allocates, before it is stored.
    pub(super) fn cost_of(&self, len: usize) -> u64 {
        let fits = self
            .blocks
            .last()
            .is_some_and(|b| b.capacity() - b.len() >= len);
        if fits { 0 } else { self.next_block(len) as u64 }
    }

    /// The capacity of the block that a value of `len` bytes would start.
    fn next_block(&self, len: usize) -> usize {
        let last = self.blocks.last().map_or(FIRST / 2, Vec::capacity);
        (last * 2).clamp(FIRST, BLOCK).max(len)
    }

    /// Store `bytes`; [`Self::cost_of`] said what that allocates.
    pub(super) fn push(&mut self, bytes: &[u8]) -> Span {
        let fits = self
            .blocks
            .last()
            .is_some_and(|b| b.capacity() - b.len() >= bytes.len());
        if !fits {
            self.blocks
                .push(Vec::with_capacity(self.next_block(bytes.len())));
        }
        let index = self.blocks.len() - 1;
        let block = &mut self.blocks[index];
        let start = block.len();
        block.extend_from_slice(bytes);
        Span {
            block: u32::try_from(index).expect("fewer than 2^32 blocks"),
            start: u32::try_from(start).expect("a block is below 4 GiB"),
            len:   u32::try_from(bytes.len()).expect("a value is below 4 GiB"),
        }
    }

    pub(super) fn get(&self, span: Span) -> &[u8] {
        let start = span.start as usize;
        &self.blocks[span.block as usize][start..start + span.len as usize]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_keep_their_bytes_across_blocks() {
        let mut a = Arena::default();
        assert_eq!(a.cost_of(3), FIRST as u64);
        let x = a.push(b"abc");
        assert_eq!(a.cost_of(3), 0);
        assert_eq!(a.cost_of(FIRST), 2 * FIRST as u64);
        let big = vec![7u8; BLOCK + 1];
        assert_eq!(a.cost_of(big.len()), big.len() as u64);
        let y = a.push(&big);
        let z = a.push(b"z");
        assert_eq!(
            (a.get(x), a.get(y), a.get(z)),
            (&b"abc"[..], &big[..], &b"z"[..])
        );
    }
}
