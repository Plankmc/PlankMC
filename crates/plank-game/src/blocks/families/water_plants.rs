//! Seagrass, tall seagrass, kelp and kelp plants (M9 design D19, FL §1.17): placement and survival
//! in water, always water sources, fluid containers that accept nothing, water ticks on shape
//! updates. Kelp growth is M9b.
//!
//! W0 stubs (package FB); routed from `Family::WaterPlant` and the reactor.

use plank_types::BlockPos;

use crate::blocks::shape_update::ShapeUpdate;
use crate::interaction::place_context::PlaceContext;
use crate::world::BlockWorld;

/// `getStateForPlacement` (water plants); `state` is the default state, fitted to water. W0 stub:
/// the state unchanged.
pub fn state_for_placement(
    world: &dyn BlockWorld,
    state: u16,
    context: &PlaceContext<'_>,
) -> Option<u16> {
    let _ = (world, context);
    Some(state)
}

/// `canSurvive` (water plants). W0 stub: `true`.
pub fn can_survive(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    let _ = (world, state, pos);
    true
}

/// `updateShape` (water plants). W0 stub: the state unchanged.
pub fn update_shape(world: &mut dyn BlockWorld, update: &ShapeUpdate) -> u16 {
    let _ = world;
    update.state
}

/// The scheduled block tick (water plants). W0 stub: nothing.
pub fn tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let _ = (world, state, pos);
}
