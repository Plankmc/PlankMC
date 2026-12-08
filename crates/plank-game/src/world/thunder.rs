//! `ServerLevel.tickThunder` (M11c1 SK seam; LT implements the strike): once per spawning
//! chunk, right after its inhabited time (Paper's `tickSpawningChunk` order), a thundering
//! level rolls one strike in the chunk with Paper's chance
//! ([`super::paper_defaults::THUNDER_CHANCE`]), the skeleton horse trap with
//! [`super::paper_defaults::SKELETON_HORSE_THUNDER_SPAWN_CHANCE`].
//!
//! A level that is not thundering draws nothing.

use plank_types::ChunkPos;

use super::BlockWorld;

/// `tickThunder(chunk)` of the spawning chunk `chunk`.
pub fn tick_chunk(world: &mut dyn BlockWorld, chunk: ChunkPos) {
    if !world.context_ref().environment.thundering {
        return;
    }
    let _ = chunk;
}
