//! Copper bulbs, all eight (M9 design D27, RS §1.10): a rising power edge toggles `lit`.
//!
//! W0 stubs (package R4).

use plank_types::BlockPos;

use crate::world::BlockWorld;

/// `onPlace` (copper bulbs). W0 stub: nothing.
pub fn on_place(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    old_state: u16,
    moved_by_piston: bool,
) {
    let _ = (world, state, pos, old_state, moved_by_piston);
}

/// `neighborChanged` (copper bulbs). W0 stub: nothing.
pub fn neighbor_changed(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    source_block: u32,
    moved_by_piston: bool,
) {
    let _ = (world, state, pos, source_block, moved_by_piston);
}
