//! The fire family (design D20, D22; package FI): `BaseFireBlock.getState` (soul fire on
//! `#soul_fire_base_blocks`, otherwise fire with side flags towards flammable neighbours),
//! survival, shape updates, `onPlace` (fire's first tick, nether portal lighting) and breaking
//! fire by hand (level event 1009).
//!
//! W0 stubs: fire still behaves as a deferred block.

use plank_types::BlockPos;

use crate::blocks::ShapeUpdate;
use crate::blocks::families::state;
use crate::interaction::place_context::PlaceContext;
use crate::world::BlockWorld;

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

/// `onPlace` of fire and soul fire: the portal frame check, fire's first scheduled tick. W0
/// stub: nothing.
pub fn on_place(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    old_state: u16,
    moved_by_piston: bool,
) {
    let _ = (world, state, pos, old_state, moved_by_piston);
}

/// `BaseFireBlock.playerWillDestroy`: level event 1009 for everyone. W0 stub: nothing.
pub fn player_will_destroy(world: &mut dyn BlockWorld, state: u16, pos: BlockPos, player: i32) {
    let _ = (world, state, pos, player);
}
