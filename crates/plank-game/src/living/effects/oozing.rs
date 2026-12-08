//! The oozing effect's removal hook (M11c1 CU, `OozingMobEffect.onMobRemoved`): when the
//! affected entity is removed with the reason `KILLED`, up to two size-2 slimes come out of it.
//!
//! The requested count is always 2 (no draw). `max_entity_cramming` bounds it: with a limit
//! below 1 nothing is bounded, else the slimes within 2 blocks of the victim's box (other than
//! the victim, counted up to the limit) are taken off the limit, and the result is clamped to
//! `0..=requested`. Each slime is made like `EntityType.create` does (no `finalizeSpawn`),
//! set to size 2 at full health, placed at the victim's feet raised by half a block with a yaw
//! of `L.nextFloat × 360` (the level random) and added with the reason `POTION_EFFECT`.

use plank_types::Vec3;

use crate::entity::EntityKind;
use crate::entity::index::IndexEntry;
use crate::entity::mob::kinds::slime;
use crate::entity::mob::spawn;
use crate::entity::mob::species::Species;
use crate::hooks::SpawnReason;
use crate::loot::random::RandomSource;
use crate::world::BlockWorld;

/// `OozingMobEffect.SLIME_SIZE`.
pub const SLIME_SIZE: i32 = 2;
/// The oozing effect's `spawnedCount` (`random -> 2`).
pub const REQUESTED: i32 = 2;
/// `RADIUS_TO_CHECK_SLIMES`.
const RADIUS: f64 = 2.0;

/// `OozingMobEffect.numberOfSlimesToSpawn`.
pub const fn number_of_slimes_to_spawn(max_cramming: i32, nearby: i32, requested: i32) -> i32 {
    if max_cramming < 1 {
        return requested;
    }
    let room = max_cramming - nearby;
    let room = if room < 0 { 0 } else { room };
    if room < requested { room } else { requested }
}

/// How many slimes other than `victim` stand within 2 blocks of `bounds`, at most `limit`.
fn nearby_slimes(world: &dyn BlockWorld, victim: i32, bounds: [f64; 6], limit: i32) -> i32 {
    let area = [
        bounds[0] - RADIUS,
        bounds[1] - RADIUS,
        bounds[2] - RADIUS,
        bounds[3] + RADIUS,
        bounds[4] + RADIUS,
        bounds[5] + RADIUS,
    ];
    let entities = &world.context_ref().entities;
    let found = entities
        .query(&area, |entry| matches!(entry, IndexEntry::Entity(id) if id != victim))
        .into_iter()
        .filter(|entry| match entry {
            IndexEntry::Entity(id) => entities.get(*id).is_some_and(|entity| {
                matches!(&entity.kind, EntityKind::Mob(mob) if matches!(mob.species, Species::Slime(_)))
            }),
            IndexEntry::Player(_) => false,
        })
        .count();
    i32::try_from(found).unwrap_or(i32::MAX).min(limit.max(0))
}

/// `OozingMobEffect.onMobRemoved` for a victim `victim` removed as `KILLED`, standing at
/// `feet` with the box `bounds`. Returns how many slimes were added.
pub fn on_mob_removed(
    world: &mut dyn BlockWorld,
    victim: i32,
    feet: Vec3,
    bounds: [f64; 6],
) -> i32 {
    let max_cramming = world.context_ref().rules.max_entity_cramming;
    let nearby = if max_cramming < 1 {
        0
    } else {
        nearby_slimes(world.as_dyn(), victim, bounds, max_cramming)
    };
    let count = number_of_slimes_to_spawn(max_cramming, nearby, REQUESTED);
    let Some(slime_type) = crate::entity::types::type_id("minecraft:slime") else {
        return 0;
    };
    let mut added = 0;
    for _ in 0..count {
        let mut child = spawn::create(world, slime_type, feet);
        slime::set_size_entity(&mut child, SLIME_SIZE, true);
        let yaw = world.context().random.next_float() * 360.0;
        let pos = Vec3::new(feet.x, feet.y + 0.5, feet.z);
        let base = &mut child.base;
        base.pos = pos;
        base.old_pos = pos;
        base.yaw = yaw;
        base.old_yaw = yaw;
        base.pitch = 0.0;
        base.old_pitch = 0.0;
        if spawn::add_mob(world, child, SpawnReason::PotionEffect).is_some() {
            added += 1;
        }
    }
    added
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The clamp: unbounded below 1, else the room left under the limit, at most 2.
    #[test]
    fn slimes_to_spawn_follow_the_cramming_room() {
        assert_eq!(number_of_slimes_to_spawn(0, 99, 2), 2);
        assert_eq!(number_of_slimes_to_spawn(24, 0, 2), 2);
        assert_eq!(number_of_slimes_to_spawn(24, 23, 2), 1);
        assert_eq!(number_of_slimes_to_spawn(24, 24, 2), 0);
        assert_eq!(number_of_slimes_to_spawn(3, 9, 2), 0);
        assert_eq!(number_of_slimes_to_spawn(1, 0, 2), 1);
    }
}
