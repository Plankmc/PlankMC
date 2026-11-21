//! The nether portal block (design D22; package FI): placed only by a lit frame, removed by
//! its `updateShape` when the frame along its axis is no longer complete; its random tick
//! (piglins, M11) does nothing.
//!
//! W0 stubs: the portal still behaves as a deferred block.

use plank_types::BlockPos;

use crate::blocks::ShapeUpdate;
use crate::blocks::families::state;
use crate::interaction::place_context::PlaceContext;
use crate::world::BlockWorld;
use crate::world::random::SimpleRandom;

/// `getStateForPlacement` (`state` is the default state, waterlogged in a water source when
/// the block has the property). W0 stub: the default state.
pub fn state_for_placement(
    world: &dyn BlockWorld,
    state: u16,
    context: &PlaceContext<'_>,
) -> Option<u16> {
    let _ = (world, context);
    Some(state::default_state(state))
}

/// `updateShape`. W0 stub: the state is kept.
pub fn update_shape(world: &mut dyn BlockWorld, update: &ShapeUpdate) -> u16 {
    let _ = world;
    update.state
}

/// The random tick of the portal block (piglins, M11): nothing.
pub fn random_tick(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    random: &mut SimpleRandom,
) {
    let _ = (world, state, pos, random);
}
