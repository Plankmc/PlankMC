//! Pressure plates (M10 design D39): wooden plates count every entity not ignoring block
//! triggers (items included), stone plates living entities (players), light and heavy
//! weighted plates the count (`ceil(min(count, max) / max × 15)`), queried through the
//! index in its order; pressed time 20, weighted 10; `entity_inside` checks while unpowered,
//! the scheduled re-checks, the click sounds and game events.
//!
//! W0 stub: plates are inert, as before M10 (a powered plate loaded from a save gives no
//! power). RS (W4) fills it.

use plank_types::BlockPos;

use crate::blocks::reactor::PlateKind;
use crate::entity::EntityRef;
use crate::entity::physics::inside::InsideEffectCollector;
use crate::world::{BlockWorld, Direction};

/// `BasePressurePlateBlock.entityInside`.
pub fn entity_inside(
    world: &mut dyn BlockWorld,
    kind: PlateKind,
    state: u16,
    pos: BlockPos,
    entity: EntityRef,
    collector: &mut InsideEffectCollector,
) {
    let _ = (world, kind, state, pos, entity, collector);
}

/// `BasePressurePlateBlock.tick`: the scheduled re-check.
pub fn tick(world: &mut dyn BlockWorld, kind: PlateKind, state: u16, pos: BlockPos) {
    let _ = (world, kind, state, pos);
}

/// `isSignalSource`.
pub fn is_signal_source(kind: PlateKind, state: u16) -> bool {
    let _ = (kind, state);
    false
}

/// `getSignal`: the plate's power.
pub fn signal(kind: PlateKind, state: u16, direction: Direction) -> i32 {
    let _ = (kind, state, direction);
    0
}

/// `getDirectSignal`: the power up (into the block below).
pub fn direct_signal(kind: PlateKind, state: u16, direction: Direction) -> i32 {
    let _ = (kind, state, direction);
    0
}

/// `affectNeighborsAfterRemoval`: a powered plate tells its neighbours and the block below.
pub fn affect_neighbors_after_removal(
    world: &mut dyn BlockWorld,
    kind: PlateKind,
    old_state: u16,
    pos: BlockPos,
    moved_by_piston: bool,
) {
    let _ = (world, kind, old_state, pos, moved_by_piston);
}
