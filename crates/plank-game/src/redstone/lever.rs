//! Levers (M9 design D27, RS §1.10): pulled by a player, 15 to all sides and strong into the block
//! they are attached to.
//!
//! W0 stubs (package R4).

use plank_types::BlockPos;

use crate::interaction::place_context::Placer;
use crate::interaction::use_on::InteractionResult;
use crate::world::{BlockWorld, Direction};

/// `affectNeighborsAfterRemoval` (levers). W0 stub: nothing.
pub fn affect_neighbors_after_removal(
    world: &mut dyn BlockWorld,
    old_state: u16,
    pos: BlockPos,
    moved_by_piston: bool,
) {
    let _ = (world, old_state, pos, moved_by_piston);
}

/// `isSignalSource` (levers). W0 stub: `false`.
pub fn is_signal_source(state: u16) -> bool {
    let _ = state;
    false
}

/// `getSignal` (levers): the weak power towards the receiver at `pos - direction`.
/// W0 stub: 0.
pub fn signal(world: &dyn BlockWorld, state: u16, pos: BlockPos, direction: Direction) -> i32 {
    let _ = (world, state, pos, direction);
    0
}

/// `getDirectSignal` (levers): the strong power towards the receiver at
/// `pos - direction`. W0 stub: 0.
pub fn direct_signal(
    world: &dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    direction: Direction,
) -> i32 {
    let _ = (world, state, pos, direction);
    0
}

/// `useWithoutItem` (levers). W0 stub: `Pass`.
pub fn use_without_item(
    world: &mut dyn BlockWorld,
    placer: &Placer,
    state: u16,
    pos: BlockPos,
) -> InteractionResult {
    let _ = (world, placer, state, pos);
    InteractionResult::Pass
}
