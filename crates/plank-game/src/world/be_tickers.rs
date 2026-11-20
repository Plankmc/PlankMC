//! Block-entity tickers (M9 design D9, TK §1.9): one list in insertion order, run in phase 6b′
//! ([`super::level::block_entities`]).
//!
//! A ticker added during the pass waits in a pending list appended at the next pass; one
//! added elsewhere is appended at once. There is one slot per position, rebound in place when
//! the block entity there is replaced by another ticking one, dropped when the block entity is
//! removed or its chunk unloads. Ticking kinds in M9: moving pistons and crafters.
//!
//! W0 stub (package K2): the list keeps one slot per position in insertion order.

use plank_types::{BlockPos, ChunkPos};

/// One ticker slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ticker {
    /// The block entity's position.
    pub pos: BlockPos,
    /// Its `minecraft:block_entity_type` registry id.
    pub kind: u32,
}

/// The level's block-entity tickers; see the module documentation.
#[derive(Debug, Clone, Default)]
pub struct BlockEntityTickers {
    tickers: Vec<Ticker>,
}

impl BlockEntityTickers {
    /// No tickers.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds (or rebinds) the ticker of the block entity at `pos`.
    pub fn add(&mut self, pos: BlockPos, kind: u32) {
        match self.tickers.iter_mut().find(|t| t.pos == pos) {
            Some(ticker) => ticker.kind = kind,
            None => self.tickers.push(Ticker { pos, kind }),
        }
    }

    /// Drops the ticker at `pos` (its block entity was removed).
    pub fn remove(&mut self, pos: BlockPos) {
        self.tickers.retain(|t| t.pos != pos);
    }

    /// Drops every ticker of `chunk` (it unloads).
    pub fn unload_chunk(&mut self, chunk: ChunkPos) {
        self.tickers.retain(|t| t.pos.chunk() != chunk);
    }

    /// The tickers, in list order.
    pub fn tickers(&self) -> &[Ticker] {
        &self.tickers
    }

    /// Number of tickers.
    pub fn len(&self) -> usize {
        self.tickers.len()
    }

    /// Whether there are no tickers.
    pub fn is_empty(&self) -> bool {
        self.tickers.is_empty()
    }
}
