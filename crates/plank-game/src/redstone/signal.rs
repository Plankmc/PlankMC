//! The signal model (M9 design D25, RS §1.2–1.4).
//!
//! Direction convention: a receiver at `R` asks a source at `R + d` with the direction `d`
//! (from the receiver to the source). `get_signal` is the block's weak signal, raised to the
//! strongest direct signal into it when the block is a conductor; the scans go D U N S W E and
//! stop at 15.
//!
//! Also here: conductors from the probe, the redstone block (`PoweredBlock`, a constant source)
//! and the output-signal step that `set_block` and `/setblock` run for blocks with an analog
//! output (`updateNeighbourForOutputSignal`).
//!
//! W0 stubs (package R2).

use plank_types::BlockPos;

use crate::world::{BlockWorld, Direction};

/// `getSignal(pos, direction)`. W0 stub: 0.
pub fn get_signal(world: &dyn BlockWorld, pos: BlockPos, direction: Direction) -> i32 {
    let _ = (world, pos, direction);
    0
}

/// `getDirectSignalTo(pos)`: the strongest direct signal of the six neighbours into `pos`.
/// W0 stub: 0.
pub fn get_direct_signal_to(world: &dyn BlockWorld, pos: BlockPos) -> i32 {
    let _ = (world, pos);
    0
}

/// `hasSignal(pos, direction)`.
pub fn has_signal(world: &dyn BlockWorld, pos: BlockPos, direction: Direction) -> bool {
    get_signal(world, pos, direction) > 0
}

/// `hasNeighborSignal(pos)`. W0 stub: `false`.
pub fn has_neighbor_signal(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    let _ = (world, pos);
    false
}

/// `getBestNeighborSignal(pos)`. W0 stub: 0.
pub fn get_best_neighbor_signal(world: &dyn BlockWorld, pos: BlockPos) -> i32 {
    let _ = (world, pos);
    0
}

/// `getControlInputSignal(pos, direction, onlyDiodes)` (diode side inputs). W0 stub: 0.
pub fn get_control_input_signal(
    world: &dyn BlockWorld,
    pos: BlockPos,
    direction: Direction,
    only_diodes: bool,
) -> i32 {
    let _ = (world, pos, direction, only_diodes);
    0
}

/// `Level.updateNeighbourForOutputSignal(pos, block)`: comparators next to `pos`, or behind a
/// conductor next to it (N, E, S, W), get a neighbour update from `block`. W0 stub: nothing.
pub fn update_neighbour_for_output_signal(world: &mut dyn BlockWorld, pos: BlockPos, block: u32) {
    let _ = (world, pos, block);
}

/// `isRedstoneConductor`, the default of
/// [`BlockBehaviour::is_conductor`](crate::blocks::BlockBehaviour::is_conductor): the probe's
/// per-state flag (shulker boxes conduct only with a closed lid). W0 body: the state's
/// collision shape is a full block (vanilla's base rule, without the overrides).
pub fn is_conductor(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    let _ = (world, pos);
    plank_data::physics::state(state).is_some_and(|p| p.full_collision)
}

/// `PoweredBlock.isSignalSource` (the redstone block). W0 stub: `false`.
pub fn powered_block_is_signal_source(state: u16) -> bool {
    let _ = state;
    false
}

/// `PoweredBlock.getSignal`: 15 to every side. W0 stub: 0.
pub fn powered_block_signal(state: u16, direction: Direction) -> i32 {
    let _ = (state, direction);
    0
}
