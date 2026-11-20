//! The trapped chest's signal (M9 design D27, RS §1.10): the opener count (clamped to 15) to all
//! sides, strong to the block below, read from the live store.
//!
//! W0 stubs (package R4).

use plank_types::BlockPos;

use crate::world::{BlockWorld, Direction};

/// `isSignalSource` (trapped chests). W0 stub: `false`.
pub fn is_signal_source(state: u16) -> bool {
    let _ = state;
    false
}

/// `getSignal` (trapped chests): the weak power towards the receiver at `pos - direction`.
/// W0 stub: 0.
pub fn signal(world: &dyn BlockWorld, state: u16, pos: BlockPos, direction: Direction) -> i32 {
    let _ = (world, state, pos, direction);
    0
}

/// `getDirectSignal` (trapped chests): the strong power towards the receiver at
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
