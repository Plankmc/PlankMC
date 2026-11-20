//! Bells rung by redstone (M9 design D27): a rising power edge rings (block event 1 with the
//! direction and the sound). Placement and shapes stay in `families::tier2_bell`.
//!
//! W0 stubs (package R4).

use plank_types::BlockPos;

use crate::world::BlockWorld;

/// `neighborChanged` (bells). W0 stub: nothing.
pub fn neighbor_changed(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    source_block: u32,
    moved_by_piston: bool,
) {
    let _ = (world, state, pos, source_block, moved_by_piston);
}

/// `triggerEvent` (bells): `true` sends the `block_event` packet. W0 stub: `false`.
pub fn trigger_event(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    b0: i32,
    b1: i32,
) -> bool {
    let _ = (world, state, pos, b0, b1);
    false
}
