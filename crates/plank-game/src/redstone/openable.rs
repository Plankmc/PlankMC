//! Powered doors, trapdoors and fence gates (M9 design D27): `neighborChanged` reads the power
//! (Paper's trapdoor rule pops a wire on top first). Their placement reading power lives in the
//! families (`double`, `stairs`, `connect`).
//!
//! W0 stubs (package R4).

use plank_types::BlockPos;

use crate::world::BlockWorld;

/// `neighborChanged` (doors, trapdoors and fence gates). W0 stub: nothing.
pub fn neighbor_changed(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    source_block: u32,
    moved_by_piston: bool,
) {
    let _ = (world, state, pos, source_block, moved_by_piston);
}
