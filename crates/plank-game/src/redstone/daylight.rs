//! The daylight detector (design D31; package RD, RS §1.10): placed in its default state; a
//! player who may build toggles `inverted` (flags 2, game event) and recomputes at once; the
//! ticker runs every game time multiple of 20 where the dimension has sky light and sets
//! `power` from the effective sky brightness ([`crate::world::light::effective_sky_brightness`])
//! scaled by the sun angle; a signal source with `power` on every side (weak).
//!
//! W0 stubs: not a signal source yet, the ticker and the use do nothing.

use plank_types::BlockPos;

use crate::blocks::families::state;
use crate::interaction::place_context::{Hit, PlaceContext};
use crate::interaction::use_on::{UseContext, UseOutcome};
use crate::world::{BlockWorld, Direction};

/// `getStateForPlacement`. W0 stub: the default state.
pub fn state_for_placement(
    world: &dyn BlockWorld,
    state: u16,
    context: &PlaceContext<'_>,
) -> Option<u16> {
    let _ = (world, context);
    Some(state::default_state(state))
}

/// The block entity's ticker (`DaylightDetectorBlock.tickEntity`). W0 stub: nothing.
pub fn ticker(world: &mut dyn BlockWorld, pos: BlockPos) {
    let _ = (world, pos);
}

/// `isSignalSource`. W0 stub: `false`.
pub fn is_signal_source(state: u16) -> bool {
    let _ = state;
    false
}

/// `getSignal`: `power` towards every side. W0 stub: 0.
pub fn signal(world: &dyn BlockWorld, state: u16, pos: BlockPos, direction: Direction) -> i32 {
    let _ = (world, state, pos, direction);
    0
}

/// `useWithoutItem`: toggles `inverted`; `None` when the click is not the detector's. W0
/// stub: `None`.
pub fn use_without_item(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    state: u16,
    hit: Hit,
) -> Option<UseOutcome> {
    let _ = (world, context, state, hit);
    None
}
