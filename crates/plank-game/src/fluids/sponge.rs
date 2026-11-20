//! Sponges (M9 design D20, FL §1.16): Paper's two-phase absorption (a breadth-first search on
//! an overlay, then the recorded writes), sponge to wet sponge, and wet sponges drying where
//! water evaporates.
//!
//! W0 stubs (package FB).

use plank_types::BlockPos;

use crate::world::BlockWorld;

/// `SpongeBlock.onPlace` (absorbs when the block changed). W0 stub: nothing.
pub fn on_place(world: &mut dyn BlockWorld, state: u16, pos: BlockPos, old_state: u16) {
    let _ = (world, state, pos, old_state);
}

/// `SpongeBlock.neighborChanged` (absorbs). W0 stub: nothing.
pub fn neighbor_changed(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let _ = (world, state, pos);
}

/// `WetSpongeBlock.onPlace`: dries where water evaporates. W0 stub: nothing.
pub fn wet_on_place(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let _ = (world, state, pos);
}
