//! Ticking levels (M9 design D5): which chunks are entity ticking (an ordered list) and block
//! ticking (a set), per player from the tick distance `min(simulation-distance,
//! view-distance)` and the Ready-and-lit holders around them.
//!
//! Package K3 computes them (the 5×5 test around each chunk, Paper's list order) and recomputes
//! them on joins, leaves, chunk changes and the lifecycle transitions
//! ([`ChunkTransition`](super::ChunkTransition)).
//!
//! W0 stub: nothing is entity ticking; block ticking is "Ready" (as M7 broadcast every Ready
//! chunk's changes) and item entities keep M7's "3×3 Ready" rule.

use plank_types::ChunkPos;
use rustc_hash::FxHashMap;

use super::holder::ChunkHolder;

/// The ticking levels of one level's chunks; see the module documentation.
#[derive(Debug, Default)]
pub(crate) struct TickingAreas {
    /// The entity-ticking chunks, in Paper's list order.
    entity_ticking: Vec<ChunkPos>,
}

impl TickingAreas {
    /// The entity-ticking chunks, in list order (random ticks walk them in this order).
    pub fn entity_ticking(&self) -> &[ChunkPos] {
        &self.entity_ticking
    }

    /// Whether the chunk at `pos` is block ticking. W0: it is `Ready`.
    #[allow(clippy::unused_self, reason = "W0 stub: package K3 reads its own set")]
    pub fn is_block_ticking(
        &self,
        holders: &FxHashMap<ChunkPos, ChunkHolder>,
        pos: ChunkPos,
    ) -> bool {
        holders.get(&pos).is_some_and(ChunkHolder::is_ready)
    }

    /// Whether item entities in the chunk at `pos` tick. W0: M7's rule, it and its 8
    /// neighbours are `Ready`, so one tick of movement can never take an item into a chunk
    /// that is not loaded (K3 replaces it by entity ticking).
    #[allow(clippy::unused_self, reason = "W0 stub: package K3 reads its own list")]
    pub fn items_tick(&self, holders: &FxHashMap<ChunkPos, ChunkHolder>, pos: ChunkPos) -> bool {
        (-1..=1).all(|dx| {
            (-1..=1).all(|dz| {
                holders
                    .get(&ChunkPos::new(pos.x + dx, pos.z + dz))
                    .is_some_and(ChunkHolder::is_ready)
            })
        })
    }
}
