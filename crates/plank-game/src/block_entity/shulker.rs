//! The shulker box lid ticker (M9b design D35; package ST): progress 0.1 per tick with
//! vanilla's neighbour updates when the lid starts to open, is fully open, starts to close and
//! is fully closed, replacing M9's game-time derivation.
//!
//! W0 stub.

use plank_types::BlockPos;

use crate::world::BlockWorld;

/// The ticker of shulker boxes. W0 stub: nothing (M9's lids still follow the game time).
pub fn ticker(world: &mut dyn BlockWorld, pos: BlockPos) {
    let _ = (world, pos);
}
