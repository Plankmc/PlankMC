//! Block contact effects (M10 design D11, D24 block side; EN §1.5, DM §1.3): the
//! `entity_inside`, `step_on` and `fall_on` bodies of the blocks that touch entities — fire,
//! soul fire, lava and water cauldrons, powder snow and its cauldron, cobwebs, cactus, sweet
//! berry bushes, wither roses, campfires, magma, honey, bubble columns, slime, hoppers (the
//! passive pull, IT), farmland and turtle eggs (trampling, RS). Cactus, campfire and berry
//! bushes hurt directly inside `entity_inside` (visit order, before the collector).
//!
//! [`crate::blocks::families::FamiliesBehaviour`] routes every block without a reactor of its
//! own here; each body dispatches on the block.
//!
//! W0 stub: no block reacts. CF (W2) fills it.

use plank_types::{BlockPos, Vec3};

use crate::entity::EntityRef;
use crate::entity::physics::inside::InsideEffectCollector;
use crate::entity::physics::movement::FallDamage;
use crate::world::BlockWorld;

/// `entityInside` of the contact blocks.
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

/// `stepOn` of the contact blocks (magma, slime, honey).
pub fn step_on(world: &mut dyn BlockWorld, state: u16, pos: BlockPos, entity: EntityRef) {
    let _ = (world, state, pos, entity);
}

/// `updateEntityMovementAfterFallOn` of every block: slime (1.0) and beds and shelf
/// mushrooms (0.75) bounce, × 0.8 for a non-living entity, unless `suppresses_bounce`;
/// otherwise vanilla's base stops the vertical motion.
pub fn update_entity_movement_after_fall_on(
    world: &dyn BlockWorld,
    state: u16,
    motion: Vec3,
    living: bool,
    suppresses_bounce: bool,
) -> Vec3 {
    let _ = (world, state, living, suppresses_bounce);
    Vec3::new(motion.x, 0.0, motion.z)
}

/// `fallOn` of every block: hay, slime, beds and shelf mushrooms, honey, powder snow,
/// pointed dripstone, farmland and turtle eggs, otherwise vanilla's base.
pub fn fall_on(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    entity: EntityRef,
    fall_distance: f64,
) -> FallDamage {
    let _ = (world, state, pos, entity);
    FallDamage::plain(fall_distance)
}
