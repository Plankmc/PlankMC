//! The M9b plant families (design D39; package FA): placement, survival, shape updates and
//! survival ticks of bamboo (the stalk and the sapling), twisting, weeping and cave vines
//! (heads with their random age at placement, and bodies), pitcher crops, attached stems,
//! mangrove propagules (planted and hanging), small dripleaf, hanging moss, mossy carpets, shelf
//! mushrooms, mushrooms (light survival) and dried ghasts.
//!
//! The growing plants, bamboo, small dripleaf, propagules and hanging moss schedule a tick of
//! delay 1 on a shape update that leaves them unsupported, and are destroyed with drops by it
//! (D19).
//!
//! W0 stubs: these blocks still behave as deferred ones (the default state, surviving
//! anywhere, no reaction).

use plank_types::BlockPos;

use super::state;
use crate::blocks::ShapeUpdate;
use crate::interaction::place_context::PlaceContext;
use crate::world::BlockWorld;

/// `getStateForPlacement` of these families (`state` is the default state, waterlogged in a
/// water source when the block has the property). W0 stub: the default state.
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

/// The scheduled survival tick (an unsupported block is destroyed with drops). W0 stub:
/// nothing.
pub fn tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let _ = (world, state, pos);
}
