//! Creature spawning during chunk generation (M11b seam).

use plank_game::world::BlockWorld;
use plank_types::ChunkPos;

/// Runs the neutral chunk-generation spawn seam. Package CG supplies the probability loop.
pub(crate) fn spawn_creatures(_world: &mut dyn BlockWorld, _chunk: ChunkPos) {}
