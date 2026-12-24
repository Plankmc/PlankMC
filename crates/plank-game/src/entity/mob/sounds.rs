//! Mob sounds (M11a design §5 LT): ambient, hurt and death sounds through the data's mob
//! sounds and the species' overrides, and the voice pitch.
//!
//! The ambient timer is `Mob.baseTick`'s roll ([`tick_ambient`]): every tick a live mob
//! draws `nextInt(1000)` from the entity random (design D8, `NoAI` included) and compares it
//! with `ambientSoundTime`, which counts up after the compare. A hit resets the timer to
//! minus the interval ([`ambient_interval`]: 80, an `Animal` 120) and plays the ambient sound
//! (`playAmbientSound`: the voice pitch is drawn only when the mob has an ambient sound, and
//! also for a silent mob). The hurt sound resets the timer too (MB's `hurt_stored`).
//!
//! The sound ids come from the species ([`super::kinds::sounds`]), then the data's probed
//! mob sounds, then `LivingEntity`'s defaults ([`super::living::species_sound`]).

use super::spawn::SoundKind;
use super::{Mob, MobCtx};
use crate::entity::EntityKind;
use crate::world::BlockWorld;

/// The sound events of a mob (`minecraft:sound_event` ids), `None` for none.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MobSoundSet {
    /// `getAmbientSound`.
    pub ambient: Option<u32>,
    /// `getHurtSound`.
    pub hurt: Option<u32>,
    /// `getDeathSound`.
    pub death: Option<u32>,
    /// The step sound.
    pub step: Option<u32>,
}

/// `getAmbientSoundInterval`: 80 for a mob, 120 for an `Animal` or a water creature, 200 for
/// a turtle.
pub const fn ambient_interval(mob: &Mob) -> i32 {
    // M11c1 GS: the guardians' 160, the shulker's (`AbstractGolem`) 120.
    if super::kinds::guardian::is_guardian(&mob.species) {
        return super::kinds::guardian::AMBIENT_INTERVAL;
    }
    // M11d TT: `Turtle.getAmbientSoundInterval` is 200.
    if matches!(mob.species, super::species::Species::Turtle(_)) {
        return 200;
    }
    if mob.species.is_ageable()
        || mob.species.is_water_creature()
        || super::kinds::shulker::is_shulker(&mob.species)
        // M11d IG: every golem is an `AbstractGolem` (120).
        || matches!(mob.species, super::species::Species::IronGolem(_) | super::species::Species::SnowGolem(_))
    {
        120
    } else {
        80
    }
}

/// `getVoicePitch` (drawn for silent mobs too, design D8): two `nextFloat` of the entity
/// random, `(a − b) × 0.2 + 1`, a baby `+ 1.5`; the species' overrides (the happy ghast, a
/// baby zombie villager) and factor (the bat's) apply.
pub fn voice_pitch(cx: &mut MobCtx<'_>) -> f32 {
    let baby = cx.mob().is_baby();
    let type_id = cx.base().type_id;
    super::living::voice_pitch_of(cx.e(), type_id, baby)
}

/// The mob's sound of `kind` ([`super::living::species_sound`]).
pub fn sound_of(mob: &Mob, type_id: i32, kind: SoundKind) -> Option<u32> {
    super::living::species_sound(mob, type_id, kind)
}

/// `Mob.baseTick`'s ambient roll for the stored mob `id`: a live mob draws `nextInt(1000)`
/// and, when it is below `ambientSoundTime` (counted up after the compare), resets the timer
/// to `−interval` and plays its ambient sound. Returns whether the roll hit.
pub fn tick_ambient(world: &mut dyn BlockWorld, id: i32) -> bool {
    let alive = world.context_ref().entities.get(id).is_some_and(|entity| {
        entity.base.is_alive()
            && matches!(&entity.kind, EntityKind::Mob(mob) if mob.living.health > 0.0)
    });
    if !alive {
        return false;
    }
    let roll = world.context().entity_random.next_int(1000);
    let Some(EntityKind::Mob(mob)) = world
        .context()
        .entities
        .get_mut(id)
        .map(|entity| &mut entity.kind)
    else {
        return false;
    };
    let time = mob.mob.body.ambient_sound_time;
    mob.mob.body.ambient_sound_time = time.wrapping_add(1);
    if roll >= time {
        return false;
    }
    mob.mob.body.ambient_sound_time = -ambient_interval(mob);
    super::spawn::play_ambient_sound(world, id);
    true
}

/// `getFallDamageSound(damage)` of a mob: the hostile small or big fall sound for a monster,
/// the generic one otherwise (big above 4 damage).
pub fn fall_sound(mob: &Mob, damage: i32) -> &'static str {
    match (mob.species.is_monster(), damage > 4) {
        (true, true) => "minecraft:entity.hostile.big_fall",
        (true, false) => "minecraft:entity.hostile.small_fall",
        (false, true) => "minecraft:entity.generic.big_fall",
        (false, false) => "minecraft:entity.generic.small_fall",
    }
}

/// `minecraft:sound_event` id of `name`.
pub fn sound_id(name: &str) -> Option<u32> {
    plank_data::registry::static_registry("minecraft:sound_event")?.id_of(name)
}

#[cfg(test)]
mod tests {
    use plank_types::Vec3;

    use super::*;
    use crate::entity::events::EntityEvent;
    use crate::util::java_random::JavaRandom;
    use crate::world::memory::MemoryWorld;

    fn mob_type() -> i32 {
        crate::entity::types::type_id("minecraft:zombie").unwrap()
    }

    fn zombie(world: &mut MemoryWorld) -> i32 {
        let entity = super::super::spawn::create(world, mob_type(), Vec3::new(0.5, 64.0, 0.5));
        crate::entity::add_fresh_entity(world, entity)
    }

    fn ambient_time(world: &MemoryWorld, id: i32) -> i32 {
        match &world.context_ref().entities.get(id).unwrap().kind {
            EntityKind::Mob(mob) => mob.mob.body.ambient_sound_time,
            _ => unreachable!(),
        }
    }

    /// Design D8: one `nextInt(1000)` per tick; the timer counts up after the compare, and a
    /// hit resets it to −80 and draws the voice pitch (two floats).
    #[test]
    fn ambient_roll_draws_every_tick_and_resets_on_a_hit() {
        let mut world = MemoryWorld::new();
        let id = zombie(&mut world);
        let has_sound = match &world.context_ref().entities.get(id).unwrap().kind {
            EntityKind::Mob(mob) => sound_of(mob, mob_type(), SoundKind::Ambient).is_some(),
            _ => unreachable!(),
        };
        assert!(has_sound, "the zombie has an ambient sound");
        world.context().entity_random.set_seed(42);
        let mut reference = JavaRandom::new(42);
        let mut time = 0;
        let mut hits = 0;
        for _ in 0..400 {
            let roll = reference.next_int(1000);
            let hit = roll < time;
            time += 1;
            if hit {
                time = -80;
                reference.next_float();
                reference.next_float();
                hits += 1;
            }
            assert_eq!(tick_ambient(&mut world, id), hit);
            assert_eq!(ambient_time(&world, id), time);
        }
        assert!(hits > 0);
        // The stream is where the reference is.
        assert_eq!(
            world.context().entity_random.next_int_unbounded(),
            reference.next_int_unbounded()
        );
        let sounds = world
            .context()
            .events
            .entities
            .events()
            .iter()
            .filter(|e| matches!(e, EntityEvent::Sound { .. }))
            .count();
        assert_eq!(sounds, hits);
    }

    #[test]
    fn intervals_and_fall_sounds() {
        let mut world = MemoryWorld::new();
        let id = zombie(&mut world);
        let EntityKind::Mob(mob) = &world.context_ref().entities.get(id).unwrap().kind else {
            unreachable!()
        };
        assert_eq!(ambient_interval(mob), 80);
        assert_eq!(fall_sound(mob, 4), "minecraft:entity.hostile.small_fall");
        assert_eq!(fall_sound(mob, 5), "minecraft:entity.hostile.big_fall");
        assert!(sound_id(fall_sound(mob, 5)).is_some());

        // A slime is an `Enemy`, not a `Monster`: hostile channel, generic fall sound.
        let slime = world.add_mob("minecraft:slime", Vec3::new(0.5, 64.0, 0.5));
        let EntityKind::Mob(mob) = &world.context_ref().entities.get(slime).unwrap().kind else {
            unreachable!()
        };
        assert_eq!(fall_sound(mob, 5), "minecraft:entity.generic.big_fall");
        assert_eq!(
            mob.sound_source(),
            crate::world::events::SoundSource::Hostile
        );
    }
}
