//! Tripwire strings and entities (M10 design D39): any entity not ignoring block triggers
//! powers the string, and the hooks arm and fire (the M9 hook logic in
//! [`crate::blocks::families::tier2_tripwire`] gains the entity input).
//!
//! W0 stub: strings ignore entities, as before M10. RS (W4) fills it.

use plank_types::BlockPos;

use crate::entity::EntityRef;
use crate::entity::physics::inside::InsideEffectCollector;
use crate::world::BlockWorld;

/// `TripWireBlock.entityInside`.
pub fn entity_inside(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    entity: EntityRef,
    collector: &mut InsideEffectCollector,
) {
    let _ = (world, state, pos, entity, collector);
}

/// `TripWireBlock.tick`: the scheduled re-check of a powered string.
pub fn tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let _ = (world, state, pos);
}
