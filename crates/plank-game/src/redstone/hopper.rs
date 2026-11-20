//! The hopper's `enabled` state (M9 design D27): powered hoppers are disabled. Moving items is
//! M9b.
//!
//! W0 stubs (package R4).

use plank_types::BlockPos;

use crate::world::BlockWorld;

/// `onPlace` (hoppers). W0 stub: nothing.
pub fn on_place(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    old_state: u16,
    moved_by_piston: bool,
) {
    let _ = (world, state, pos, old_state, moved_by_piston);
}

/// `neighborChanged` (hoppers). W0 stub: nothing.
pub fn neighbor_changed(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    source_block: u32,
    moved_by_piston: bool,
) {
    let _ = (world, state, pos, source_block, moved_by_piston);
}
