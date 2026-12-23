//! CC's chicken tests: the goal wiring, the flapping fall, egg laying (its draws, the hook,
//! babies and jockeys) and the egg interval.

#![allow(clippy::unwrap_used, clippy::float_cmp, reason = "test data")]

use std::sync::Arc;

use plank_types::Vec3;

use super::super::super::species::Species;
use super::{ai_step, egg_of, sounds, variant_of_egg};
use crate::entity::EntityKind;
use crate::entity::ai::test_support::Harness;
use crate::entity::events::EntityEvent;
use crate::hooks::recording::{Answer, RecordingHooks};
use crate::hooks::{HookId, Observed};
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;

fn harness() -> Harness {
    Harness::new("minecraft:chicken", Vec3::new(0.5, 64.0, 0.5))
}

fn mob(h: &mut Harness) -> &mut crate::entity::mob::Mob {
    match &mut h.world.context().entities.get_mut(h.id).unwrap().kind {
        EntityKind::Mob(mob) => mob,
        _ => unreachable!(),
    }
}

fn chicken(h: &mut Harness) -> &mut crate::entity::mob::species::ChickenData {
    match &mut mob(h).species {
        Species::Chicken(data) => data,
        _ => unreachable!(),
    }
}

/// The item entities of the level: (item name, position).
fn items(h: &Harness) -> Vec<(&'static str, Vec3)> {
    h.world
        .context_ref()
        .entities
        .iter()
        .filter_map(|e| match &e.kind {
            EntityKind::Item(item) => Some((item.stack().item().name(), e.base.pos)),
            _ => None,
        })
        .collect()
}

/// A8.3: the chicken's eight goals in insertion order.
#[test]
fn goals_in_insertion_order() {
    let mut h = harness();
    let ai = mob(&mut h).ai.as_deref().unwrap();
    let names: Vec<(i32, &str)> = ai
        .goals
        .goals
        .iter()
        .map(|g| (g.priority, g.goal.java_name()))
        .collect();
    assert_eq!(names.len(), 8);
    assert_eq!(names[1], (1, "PanicGoal"));
    assert_eq!(names[7], (7, "RandomLookAroundGoal"));
}

/// M3.5: a falling chicken in the air keeps 0.6 of its vertical motion; on the ground or
/// rising it keeps all; the wings follow.
#[test]
fn flapping_slows_the_fall() {
    let mut h = harness();
    h.world
        .context()
        .entities
        .get_mut(h.id)
        .unwrap()
        .base
        .motion = Vec3::new(0.1, -0.5, 0.0);
    h.mob(ai_step);
    let base = &h.world.context_ref().entities.get(h.id).unwrap().base;
    assert_eq!(base.motion, Vec3::new(0.1, -0.5 * 0.6, 0.0));
    let wings = chicken(&mut h).clone();
    assert_eq!(wings.flap_speed, 1.2_f32.clamp(0.0, 1.0));
    assert_eq!(wings.flapping, 0.9);

    h.world
        .context()
        .entities
        .get_mut(h.id)
        .unwrap()
        .base
        .motion = Vec3::new(0.0, 0.3, 0.0);
    h.mob(ai_step);
    let base = &h.world.context_ref().entities.get(h.id).unwrap().base;
    assert_eq!(base.motion.y, 0.3, "rising");

    let entity = h.world.context().entities.get_mut(h.id).unwrap();
    entity.base.on_ground = true;
    entity.base.motion = Vec3::new(0.0, -0.0784, 0.0);
    h.mob(ai_step);
    let base = &h.world.context_ref().entities.get(h.id).unwrap().base;
    assert_eq!(base.motion.y, -0.0784, "on the ground");
}

/// M3.5: at 0 the chicken lays the egg of its variant through `spawnAtLocation` (the item's
/// UUID, yaw and motion draws), plays the egg sound with a two-draw pitch, and draws the next
/// time, all from the entity random in that order.
#[test]
fn egg_laying_draws_in_order() {
    let mut h = harness();
    let hooks = Arc::new(RecordingHooks::new());
    h.world.context().hooks = hooks.clone();
    chicken(&mut h).variant = "minecraft:warm";
    chicken(&mut h).egg_time = 2;
    h.world.context().entity_random = JavaRandom::new(77);
    h.mob(ai_step);
    assert_eq!(chicken(&mut h).egg_time, 1);
    assert!(items(&h).is_empty());
    h.mob(ai_step);

    let mut e = JavaRandom::new(77);
    let (_, _) = (e.next_long(), e.next_long());
    let _bob_and_yaw = (e.next_float(), e.next_float());
    let motion = (e.next_double() * 0.2 - 0.1, e.next_double() * 0.2 - 0.1);
    let pitch = (e.next_float() - e.next_float()) * 0.2 + 1.0;
    let next = e.next_int(6000) + 6000;
    assert_eq!(chicken(&mut h).egg_time, next);
    assert_eq!(
        h.world.context().entity_random.next_long(),
        e.next_long(),
        "nothing else was drawn"
    );

    let laid = items(&h);
    assert_eq!(laid, [("minecraft:brown_egg", Vec3::new(0.5, 64.0, 0.5))]);
    let item = h
        .world
        .context_ref()
        .entities
        .iter()
        .find(|e| matches!(e.kind, EntityKind::Item(_)))
        .unwrap();
    assert_eq!(item.base.motion, Vec3::new(motion.0, 0.2, motion.1));
    let egg = crate::entity::mob::sounds::sound_id("minecraft:entity.chicken.egg").unwrap();
    assert!(
        h.world
            .context_ref()
            .events
            .entities
            .events()
            .iter()
            .any(|ev| matches!(ev, EntityEvent::Sound { sound, pitch: p, .. } if *sound == egg && *p == pitch))
    );
    assert_eq!(hooks.calls_of(HookId::EntityDropItem).len(), 1);
    assert!(
        h.world
            .context_ref()
            .events
            .observed
            .iter()
            .any(|o| matches!(o, Observed::ItemDroppedByEntity { entity, .. } if *entity == h.id))
    );
}

/// A cancelled `entity.drop_item` keeps the egg out of the level; the sound and the next time
/// still follow (the table gave an egg).
#[test]
fn a_cancelled_drop_still_resets_the_timer() {
    let mut h = harness();
    let hooks = Arc::new(RecordingHooks::new());
    h.world.context().hooks = hooks.clone();
    hooks.answer(HookId::EntityDropItem, Answer::Cancel);
    chicken(&mut h).egg_time = 1;
    h.mob(ai_step);
    assert!(items(&h).is_empty());
    assert!((6000..12000).contains(&chicken(&mut h).egg_time));
    let egg = crate::entity::mob::sounds::sound_id("minecraft:entity.chicken.egg").unwrap();
    assert!(
        h.world
            .context_ref()
            .events
            .entities
            .events()
            .iter()
            .any(|ev| matches!(ev, EntityEvent::Sound { sound, .. } if *sound == egg))
    );
}

/// Chicks and jockeys never count down.
#[test]
fn babies_and_jockeys_do_not_lay() {
    let mut h = harness();
    chicken(&mut h).egg_time = 1;
    mob(&mut h).mob.ageable.as_mut().unwrap().age = -24000;
    h.mob(ai_step);
    assert_eq!(chicken(&mut h).egg_time, 1);
    mob(&mut h).mob.ageable.as_mut().unwrap().age = 0;
    chicken(&mut h).jockey = true;
    h.mob(ai_step);
    assert_eq!(chicken(&mut h).egg_time, 1);
    assert!(items(&h).is_empty());
}

/// M3.5: the egg interval is uniform over 6000..=11999 (mean 8999.5, deviation about 1732):
/// the mean of 60 intervals lies within 5σ of it.
#[test]
fn egg_interval_within_five_sigma() {
    let mut h = harness();
    h.world.context().entity_random = JavaRandom::new(2024);
    chicken(&mut h).egg_time = 1;
    h.mob(ai_step);
    let mut intervals = Vec::new();
    let mut ticks = 0_u32;
    while intervals.len() < 60 {
        let before = chicken(&mut h).egg_time;
        h.mob(ai_step);
        ticks += 1;
        if chicken(&mut h).egg_time > before {
            intervals.push(f64::from(ticks));
            ticks = 0;
        }
    }
    let mean = intervals.iter().sum::<f64>() / 60.0;
    let sigma = 6000.0 / 12_f64.sqrt() / 60_f64.sqrt();
    assert!((mean - 8999.5).abs() < 5.0 * sigma, "mean {mean}");
    assert!(intervals.iter().all(|&i| (6000.0..12000.0).contains(&i)));
}

/// The eggs and their variants.
#[test]
fn eggs_and_variants() {
    use plank_data::{GameVersion, game_data};

    for variant in ["minecraft:temperate", "minecraft:warm", "minecraft:cold"] {
        let egg = plank_items::ItemId::from_name(egg_of(variant)).unwrap();
        assert_eq!(variant_of_egg(egg), Some(variant));
    }
    let mut h = harness();
    let id = |name: &str| crate::entity::mob::sounds::sound_id(name);
    chicken(&mut h).sound_variant = "minecraft:picky";
    let adult = sounds(mob(&mut h), 0);
    assert_eq!(adult.ambient, id("minecraft:entity.chicken_picky.ambient"));
    // The picky step sound differs by version: 26.3 names the classic step, 26.4 the picky one.
    let step = |h: &mut Harness| sounds(mob(h), 0).step;
    assert_eq!(
        game_data::with_version(GameVersion::V26_3, || step(&mut h)),
        id("minecraft:entity.chicken.step")
    );
    assert_eq!(
        game_data::with_version(GameVersion::V26_4, || step(&mut h)),
        id("minecraft:entity.chicken_picky.step")
    );
    mob(&mut h).mob.ageable.as_mut().unwrap().age = -1;
    let baby = sounds(mob(&mut h), 0);
    assert_eq!(baby.ambient, id("minecraft:entity.baby_chicken.ambient"));
}

/// `EggLayTime` counts down in the full mob tick.
#[test]
fn egg_time_counts_down_in_the_mob_tick() {
    let mut h = harness();
    let before = chicken(&mut h).egg_time;
    h.world.step(3);
    assert_eq!(chicken(&mut h).egg_time, before - 3);
}

/// The jar's `gameplay/chicken_lay` picks the egg by the chicken's variant, and a single
/// item of a single pool draws nothing from the table's sequence.
#[test]
fn the_gift_table_lays_the_egg_of_each_variant_without_drawing() {
    for (variant, egg) in [
        ("minecraft:temperate", "minecraft:egg"),
        ("minecraft:warm", "minecraft:brown_egg"),
        ("minecraft:cold", "minecraft:blue_egg"),
    ] {
        let mut h = harness();
        chicken(&mut h).variant = variant;
        chicken(&mut h).egg_time = 1;
        h.mob(ai_step);
        let laid: Vec<&str> = items(&h).iter().map(|(name, _)| *name).collect();
        assert_eq!(laid, [egg], "{variant}");
        let sequence = "minecraft:gameplay/chicken_lay";
        let mut untouched = crate::loot::random::RandomSequences::new(
            h.world.context().loot_sequences.world_seed(),
        );
        assert_eq!(
            h.world.context().loot_sequences.get(sequence).clone(),
            untouched.get(sequence).clone(),
            "{variant}: the roll drew"
        );
    }
}
