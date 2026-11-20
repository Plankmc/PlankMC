//! Redstone torches and wall torches (M9 design D27, RS §1.7): 2-tick flips guarded by
//! `will_tick_this_tick`, the burnout list (8 toggles in 60 ticks: level event 1502 and a
//! 160-tick restart, not saved).
//!
//! W0 stubs (package R4).

use plank_types::BlockPos;

use crate::world::{BlockWorld, Direction};

/// One recent toggle of a torch (`RedstoneTorchBlock.Toggle`), kept in
/// [`RedstoneState::torch_toggles`](super::RedstoneState) and pruned after 60 ticks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Toggle {
    /// The torch.
    pub pos: BlockPos,
    /// The game time of the toggle.
    pub when: i64,
}

/// `onPlace` (redstone torches). W0 stub: nothing.
pub fn on_place(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    old_state: u16,
    moved_by_piston: bool,
) {
    let _ = (world, state, pos, old_state, moved_by_piston);
}

/// `affectNeighborsAfterRemoval` (redstone torches). W0 stub: nothing.
pub fn affect_neighbors_after_removal(
    world: &mut dyn BlockWorld,
    old_state: u16,
    pos: BlockPos,
    moved_by_piston: bool,
) {
    let _ = (world, old_state, pos, moved_by_piston);
}

/// `neighborChanged` (redstone torches). W0 stub: nothing.
pub fn neighbor_changed(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    source_block: u32,
    moved_by_piston: bool,
) {
    let _ = (world, state, pos, source_block, moved_by_piston);
}

/// The scheduled block tick (redstone torches). W0 stub: nothing.
pub fn tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let _ = (world, state, pos);
}

/// `isSignalSource` (redstone torches). W0 stub: `false`.
pub fn is_signal_source(state: u16) -> bool {
    let _ = state;
    false
}

/// `getSignal` (redstone torches): the weak power towards the receiver at `pos - direction`.
/// W0 stub: 0.
pub fn signal(world: &dyn BlockWorld, state: u16, pos: BlockPos, direction: Direction) -> i32 {
    let _ = (world, state, pos, direction);
    0
}

/// `getDirectSignal` (redstone torches): the strong power towards the receiver at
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
