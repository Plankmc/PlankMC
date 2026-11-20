//! The piston head (M9 design D32, RS §1.13.6): survival against its base, removal of a fitting
//! base, Paper's non-sticky retraction rule.
//!
//! W0 stubs (package R6); routed from `Family::PistonHead`.

use plank_types::BlockPos;

use crate::blocks::shape_update::ShapeUpdate;
use crate::world::BlockWorld;

/// `updateShape` (piston heads). W0 stub: the state unchanged.
pub fn update_shape(world: &mut dyn BlockWorld, update: &ShapeUpdate) -> u16 {
    let _ = world;
    update.state
}

/// `canSurvive` (piston heads). W0 stub: `true`.
pub fn can_survive(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    let _ = (world, state, pos);
    true
}

/// `neighborChanged` (piston heads). W0 stub: nothing.
pub fn neighbor_changed(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    source_block: u32,
    moved_by_piston: bool,
) {
    let _ = (world, state, pos, source_block, moved_by_piston);
}

/// `affectNeighborsAfterRemoval` (piston heads). W0 stub: nothing.
pub fn affect_neighbors_after_removal(
    world: &mut dyn BlockWorld,
    old_state: u16,
    pos: BlockPos,
    moved_by_piston: bool,
) {
    let _ = (world, old_state, pos, moved_by_piston);
}
