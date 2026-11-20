//! The piston base (M9 design D32, RS §1.13): quasi-connected power, `checkIfExtend` from
//! `neighborChanged`, `setPlacedBy` and `onPlace`, the events 0, 1 and 2 with the moving-arm and
//! `handling_tick` rules, `trigger_event` with Paper's facing check.
//!
//! W0 stubs (package R6); placement is routed from `Family::Piston`.

use plank_types::BlockPos;

use crate::interaction::place_context::{PlaceContext, Placer};
use crate::world::BlockWorld;

/// `getStateForPlacement` (pistons); `state` is the default state, fitted to water. W0 stub:
/// the state unchanged.
pub fn state_for_placement(
    world: &dyn BlockWorld,
    state: u16,
    context: &PlaceContext<'_>,
) -> Option<u16> {
    let _ = (world, context);
    Some(state)
}

/// `setPlacedBy` (pistons). W0 stub: nothing.
pub fn set_placed_by(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    placer: Option<&Placer>,
) {
    let _ = (world, state, pos, placer);
}

/// `onPlace` (pistons). W0 stub: nothing.
pub fn on_place(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    old_state: u16,
    moved_by_piston: bool,
) {
    let _ = (world, state, pos, old_state, moved_by_piston);
}

/// `neighborChanged` (pistons). W0 stub: nothing.
pub fn neighbor_changed(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    source_block: u32,
    moved_by_piston: bool,
) {
    let _ = (world, state, pos, source_block, moved_by_piston);
}

/// `triggerEvent` (pistons): `true` sends the `block_event` packet. W0 stub: `false`.
pub fn trigger_event(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    b0: i32,
    b1: i32,
) -> bool {
    let _ = (world, state, pos, b0, b1);
    false
}
