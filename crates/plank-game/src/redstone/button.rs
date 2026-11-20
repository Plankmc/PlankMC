//! Buttons (M9 design D27, RS §1.10): pressed by a player, released by their tick (stone and
//! polished blackstone 20 ticks, every other button 30; arrows are M10).
//!
//! W0 stubs (package R4).

use plank_types::BlockPos;

use crate::interaction::place_context::Placer;
use crate::interaction::use_on::InteractionResult;
use crate::world::{BlockWorld, Direction};

/// `affectNeighborsAfterRemoval` (buttons). W0 stub: nothing.
pub fn affect_neighbors_after_removal(
    world: &mut dyn BlockWorld,
    old_state: u16,
    pos: BlockPos,
    moved_by_piston: bool,
) {
    let _ = (world, old_state, pos, moved_by_piston);
}

/// The scheduled block tick (buttons). W0 stub: nothing.
pub fn tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let _ = (world, state, pos);
}

/// `isSignalSource` (buttons). W0 stub: `false`.
pub fn is_signal_source(state: u16) -> bool {
    let _ = state;
    false
}

/// `getSignal` (buttons): the weak power towards the receiver at `pos - direction`.
/// W0 stub: 0.
pub fn signal(world: &dyn BlockWorld, state: u16, pos: BlockPos, direction: Direction) -> i32 {
    let _ = (world, state, pos, direction);
    0
}

/// `getDirectSignal` (buttons): the strong power towards the receiver at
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

/// `useWithoutItem` (buttons). W0 stub: `Pass`.
pub fn use_without_item(
    world: &mut dyn BlockWorld,
    placer: &Placer,
    state: u16,
    pos: BlockPos,
) -> InteractionResult {
    let _ = (world, placer, state, pos);
    InteractionResult::Pass
}
