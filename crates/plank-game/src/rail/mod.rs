//! Rails (M9b design D32; package RD): placement (`north_south` or `east_west` from the
//! placer's facing, waterlogged in a water source), survival on a rigid top, shape solving
//! with Paper's rail fix ([`state`]), powered and activator rail propagation ([`powered`]),
//! neighbour changes and removal updates. Detector rails stay inert until M10.
//!
//! W0 stubs: rails still behave as deferred blocks.

pub mod powered;
pub mod state;

use plank_types::BlockPos;

use crate::blocks::ShapeUpdate;
use crate::blocks::families::state as block_state;
use crate::interaction::place_context::PlaceContext;
use crate::world::BlockWorld;

/// `getStateForPlacement` (`state` is the default state, waterlogged in a water source). W0
/// stub: the default state.
pub fn state_for_placement(
    world: &dyn BlockWorld,
    state: u16,
    context: &PlaceContext<'_>,
) -> Option<u16> {
    let _ = (world, context);
    Some(block_state::default_state(state))
}

/// `canSurvive`. W0 stub: always.
pub fn can_survive(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    let _ = (world, state, pos);
    true
}

/// `updateShape`. W0 stub: the state is kept.
pub fn update_shape(world: &mut dyn BlockWorld, update: &ShapeUpdate) -> u16 {
    let _ = world;
    update.state
}

/// `onPlace`: the shape solving when the block changed. W0 stub: nothing.
pub fn on_place(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    old_state: u16,
    moved_by_piston: bool,
) {
    let _ = (world, state, pos, old_state, moved_by_piston);
}

/// `neighborChanged`: support, the T switch, powered propagation. W0 stub: nothing.
pub fn neighbor_changed(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    source_block: u32,
    moved_by_piston: bool,
) {
    let _ = (world, state, pos, source_block, moved_by_piston);
}

/// `affectNeighborsAfterRemoval`: a slope updates above, straight rails themselves and below.
/// W0 stub: nothing.
pub fn affect_neighbors_after_removal(
    world: &mut dyn BlockWorld,
    old_state: u16,
    pos: BlockPos,
    moved_by_piston: bool,
) {
    let _ = (world, old_state, pos, moved_by_piston);
}
