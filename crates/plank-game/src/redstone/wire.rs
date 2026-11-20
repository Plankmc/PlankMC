//! Redstone wire (M9 design D26, RS §1.6): connections and their shapes, survival, the default
//! evaluator (block signal with wires muted, wire signal, the flags-2 write, seven six-neighbour
//! updates in Java `HashSet` order), placement and removal, the dot/cross toggle.
//!
//! W0 stubs (package R3).

use plank_types::BlockPos;

use crate::blocks::shape_update::ShapeUpdate;
use crate::interaction::place_context::{PlaceContext, Placer};
use crate::interaction::use_on::InteractionResult;
use crate::world::flags::UpdateFlags;
use crate::world::{BlockWorld, Direction};

/// `getStateForPlacement` (redstone wire); `state` is the default state, fitted to water. W0 stub:
/// the state unchanged.
pub fn state_for_placement(
    world: &dyn BlockWorld,
    state: u16,
    context: &PlaceContext<'_>,
) -> Option<u16> {
    let _ = (world, context);
    Some(state)
}

/// `canSurvive` (redstone wire). W0 stub: `true`.
pub fn can_survive(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    let _ = (world, state, pos);
    true
}

/// `updateShape` (redstone wire). W0 stub: the state unchanged.
pub fn update_shape(world: &mut dyn BlockWorld, update: &ShapeUpdate) -> u16 {
    let _ = world;
    update.state
}

/// `onPlace` (redstone wire). W0 stub: nothing.
pub fn on_place(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    old_state: u16,
    moved_by_piston: bool,
) {
    let _ = (world, state, pos, old_state, moved_by_piston);
}

/// `affectNeighborsAfterRemoval` (redstone wire). W0 stub: nothing.
pub fn affect_neighbors_after_removal(
    world: &mut dyn BlockWorld,
    old_state: u16,
    pos: BlockPos,
    moved_by_piston: bool,
) {
    let _ = (world, old_state, pos, moved_by_piston);
}

/// `neighborChanged` (redstone wire). W0 stub: nothing.
pub fn neighbor_changed(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    source_block: u32,
    moved_by_piston: bool,
) {
    let _ = (world, state, pos, source_block, moved_by_piston);
}

/// `updateIndirectNeighbourShapes` (redstone wire). W0 stub: nothing.
pub fn update_indirect_neighbour_shapes(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    flags: UpdateFlags,
    limit: i32,
) {
    let _ = (world, state, pos, flags, limit);
}

/// `isSignalSource` (redstone wire). W0 stub: `false`.
pub fn is_signal_source(state: u16) -> bool {
    let _ = state;
    false
}

/// `getSignal` (redstone wire): the weak power towards the receiver at `pos - direction`.
/// W0 stub: 0.
pub fn signal(world: &dyn BlockWorld, state: u16, pos: BlockPos, direction: Direction) -> i32 {
    let _ = (world, state, pos, direction);
    0
}

/// `getDirectSignal` (redstone wire): the strong power towards the receiver at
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

/// `useWithoutItem` (redstone wire). W0 stub: `Pass`.
pub fn use_without_item(
    world: &mut dyn BlockWorld,
    placer: &Placer,
    state: u16,
    pos: BlockPos,
) -> InteractionResult {
    let _ = (world, placer, state, pos);
    InteractionResult::Pass
}
