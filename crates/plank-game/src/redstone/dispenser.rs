//! Dispensers and droppers (M9 design D29, RS §1.11): the trigger by power at the block or above
//! (rising: tick 4, then `triggered`), the tick picking a slot with the level random, the
//! behaviour table and droppers inserting through `container::insert`.
//!
//! W0 stubs (package R8).

use plank_types::BlockPos;

use crate::world::BlockWorld;

/// `neighborChanged` (dispensers and droppers). W0 stub: nothing.
pub fn neighbor_changed(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    source_block: u32,
    moved_by_piston: bool,
) {
    let _ = (world, state, pos, source_block, moved_by_piston);
}

/// The scheduled block tick (dispensers and droppers). W0 stub: nothing.
pub fn tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let _ = (world, state, pos);
}
