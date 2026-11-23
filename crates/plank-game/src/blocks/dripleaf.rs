//! Big dripleaf (M10 design D39): placement and survival of the leaf and its stem, the tilt
//! under an entity on top (`entity_inside` with the tilt schedule: unstable, partial, full)
//! and the tilt shapes; the projectile tilt comes with M10b.
//!
//! W0 stub: the leaf and the stem place their default state and react to nothing, as they
//! did while deferred. RS (W4) fills it.

use plank_types::BlockPos;

use crate::entity::EntityRef;
use crate::entity::physics::inside::InsideEffectCollector;
use crate::interaction::place_context::PlaceContext;
use crate::world::BlockWorld;

/// `BigDripleafBlock.getStateForPlacement` (and the stem's) for the default state
/// `default`; `None` refuses the placement.
pub fn state_for_placement(
    world: &dyn BlockWorld,
    default: u16,
    context: &PlaceContext<'_>,
) -> Option<u16> {
    let _ = (world, context);
    Some(default)
}

/// `BigDripleafBlock.entityInside`: an entity on the leaf starts the tilt.
pub fn entity_inside(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    entity: EntityRef,
    precise: bool,
    collector: &mut InsideEffectCollector,
) {
    let _ = (world, state, pos, entity, precise, collector);
}

/// `BigDripleafBlock.tick`: the next tilt step.
pub fn tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let _ = (world, state, pos);
}
