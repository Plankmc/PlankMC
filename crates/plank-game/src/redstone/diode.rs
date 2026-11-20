//! What repeaters and comparators share (`DiodeBlock`, M9 design D28, RS §1.8): survival on a
//! sturdy top, the front updates on removal.
//!
//! W0 stubs (package R5).

use plank_types::BlockPos;

use crate::world::BlockWorld;

/// `canSurvive` (repeaters and comparators). W0 stub: `true`.
pub fn can_survive(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    let _ = (world, state, pos);
    true
}

/// `affectNeighborsAfterRemoval` (repeaters and comparators). W0 stub: nothing.
pub fn affect_neighbors_after_removal(
    world: &mut dyn BlockWorld,
    old_state: u16,
    pos: BlockPos,
    moved_by_piston: bool,
) {
    let _ = (world, old_state, pos, moved_by_piston);
}
