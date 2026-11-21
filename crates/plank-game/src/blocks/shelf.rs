//! Shelves (design D35; package ST, `ShelfBlock`): placement, use swapping the held items with
//! the hotbar, the side-by-side powered connection, the analog output.
//!
//! W0 stubs: placement gives the default state, nothing reacts.

use plank_types::BlockPos;

use super::families::state;
use crate::interaction::place_context::{Hit, PlaceContext};
use crate::interaction::use_on::{UseContext, UseOutcome};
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

/// `ShelfBlock.useWithoutItem`/`useItemOn`'s swap; `None` when the click is not the shelf's.
/// W0 stub: `None`.
pub fn use_without_item(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    state: u16,
    hit: Hit,
) -> Option<UseOutcome> {
    let _ = (world, context, state, hit);
    None
}

/// `neighborChanged`: the powered connection. W0 stub: nothing.
pub fn neighbor_changed(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    source_block: u32,
    moved_by_piston: bool,
) {
    let _ = (world, state, pos, source_block, moved_by_piston);
}

/// `onPlace`. W0 stub: nothing.
pub fn on_place(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    old_state: u16,
    moved_by_piston: bool,
) {
    let _ = (world, state, pos, old_state, moved_by_piston);
}
