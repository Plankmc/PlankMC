//! The click that kicks a sleeping villager out of its bed.

use plank_types::{BlockPos, Vec3};

use super::wake_sleeping_at;
use crate::entity::EntityKind;
use crate::world::BlockWorld;
use crate::world::memory::MemoryWorld;

/// `kickVillagerOutOfBed` takes the sleeping villagers whose box meets the block: one that
/// was moved away from its bed is not found by its sleeping position.
#[test]
fn a_sleeper_moved_off_the_bed_is_not_kicked_out() {
    let bed = BlockPos::new(0, 64, 0);
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:villager", Vec3::new(3.5, 64.0, 0.5));
    if let EntityKind::Mob(mob) = &mut world.context().entities.get_mut(id).unwrap().kind {
        mob.mob.sleeping_pos = Some(bed);
    }
    assert!(!wake_sleeping_at(&mut world, bed));
}
