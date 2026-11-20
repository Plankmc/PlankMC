//! Comparators (M9 design D28, RS §1.8): compare and subtract, input through a conductor,
//! `OutputSignal` kept in the block entity NBT, the second front update, the mode click.
//!
//! W0 stubs (package R5); placement and shape updates are routed from `Family::Comparator`.

use plank_types::BlockPos;

use crate::blocks::shape_update::ShapeUpdate;
use crate::interaction::place_context::{PlaceContext, Placer};
use crate::interaction::use_on::InteractionResult;
use crate::world::{BlockWorld, Direction};

/// `getStateForPlacement` (comparators); `state` is the default state, fitted to water. W0 stub:
/// the state unchanged.
pub fn state_for_placement(
    world: &dyn BlockWorld,
    state: u16,
    context: &PlaceContext<'_>,
) -> Option<u16> {
    let _ = (world, context);
    Some(state)
}

/// `updateShape` (comparators). W0 stub: the state unchanged.
pub fn update_shape(world: &mut dyn BlockWorld, update: &ShapeUpdate) -> u16 {
    let _ = world;
    update.state
}

/// `onPlace` (comparators). W0 stub: nothing.
pub fn on_place(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    old_state: u16,
    moved_by_piston: bool,
) {
    let _ = (world, state, pos, old_state, moved_by_piston);
}

/// `neighborChanged` (comparators). W0 stub: nothing.
pub fn neighbor_changed(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    source_block: u32,
    moved_by_piston: bool,
) {
    let _ = (world, state, pos, source_block, moved_by_piston);
}

/// The scheduled block tick (comparators). W0 stub: nothing.
pub fn tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let _ = (world, state, pos);
}

/// `setPlacedBy` (comparators). W0 stub: nothing.
pub fn set_placed_by(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    placer: Option<&Placer>,
) {
    let _ = (world, state, pos, placer);
}

/// `isSignalSource` (comparators). W0 stub: `false`.
pub fn is_signal_source(state: u16) -> bool {
    let _ = state;
    false
}

/// `getSignal` (comparators): the weak power towards the receiver at `pos - direction`.
/// W0 stub: 0.
pub fn signal(world: &dyn BlockWorld, state: u16, pos: BlockPos, direction: Direction) -> i32 {
    let _ = (world, state, pos, direction);
    0
}

/// `getDirectSignal` (comparators): the strong power towards the receiver at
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

/// `useWithoutItem` (comparators). W0 stub: `Pass`.
pub fn use_without_item(
    world: &mut dyn BlockWorld,
    placer: &Placer,
    state: u16,
    pos: BlockPos,
) -> InteractionResult {
    let _ = (world, placer, state, pos);
    InteractionResult::Pass
}
