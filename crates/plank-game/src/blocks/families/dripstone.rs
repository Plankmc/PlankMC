//! Pointed dripstone and sulfur spikes (design D33, D39; package FA): placement with thickness,
//! tips and merging, waterlogging, survival, shape updates and the scheduled tick of an
//! unsupported stalagmite (a stalactite that loses its support "falls": nothing, M10). Their
//! growth and drips are [`crate::blocks::dripstone`]'s (package CA).
//!
//! W0 stubs: these blocks still behave as deferred ones.

use plank_types::BlockPos;

use super::state;
use crate::blocks::ShapeUpdate;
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
    Some(state::default_state(state))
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

/// The scheduled tick. W0 stub: nothing.
pub fn tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let _ = (world, state, pos);
}
