//! BR's tests for golem summoning (`m11e_br_golem_*`).

#![allow(clippy::float_cmp, reason = "test data")]

use plank_types::Vec3;

use super::{
    GOLEM_AGREEMENT, GOLEM_DETECTED_TTL, PANIC_AGREEMENT, TIME_SINCE_SLEEPING, golem_detected,
    panic_tick, spawn_golem_if_needed, wants_to_spawn_golem,
};
use crate::entity::EntityKind;
use crate::entity::ai::brain::Brain;
use crate::entity::ai::brain::memory::{Memories, MemoryId, MemoryValue};
use crate::entity::ai::test_support::Harness;
use crate::loot::random::RandomSource;
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;

/// Memories with `LAST_SLEPT` at `last_slept` (and the golem memories registered).
fn slept(last_slept: i64) -> Memories {
    let mut memories = Memories::default();
    for memory in [MemoryId::LastSlept, MemoryId::GolemDetectedRecently] {
        memories.register(memory);
    }
    memories.set(MemoryId::LastSlept, MemoryValue::Long(last_slept));
    memories
}

#[test]
fn m11e_br_golem_wants_needs_a_recent_sleep() {
    let mut h = Harness::new("minecraft:villager", Vec3::new(0.5, 64.0, 0.5));
    h.world.set_game_time(30_000);
    let mut memories = slept(30_000 - TIME_SINCE_SLEEPING + 1);
    assert!(h.run(|cx| wants_to_spawn_golem(cx, &memories)));
    // Exactly 24000 ticks later is outside the window (`< 24000`).
    memories.set(
        MemoryId::LastSlept,
        MemoryValue::Long(30_000 - TIME_SINCE_SLEEPING),
    );
    assert!(!h.run(|cx| wants_to_spawn_golem(cx, &memories)));
    // No sleep memory at all.
    memories.erase(MemoryId::LastSlept);
    assert!(!h.run(|cx| wants_to_spawn_golem(cx, &memories)));
    // A golem detected recently blocks it.
    let mut memories = slept(30_000);
    golem_detected(&mut memories);
    assert!(!h.run(|cx| wants_to_spawn_golem(cx, &memories)));
}

#[test]
fn m11e_br_golem_detected_lasts_599_ticks() {
    let mut memories = Memories::default();
    memories.register(MemoryId::GolemDetectedRecently);
    golem_detected(&mut memories);
    assert_eq!(
        memories.ttl(MemoryId::GolemDetectedRecently),
        Some(GOLEM_DETECTED_TTL)
    );
    for _ in 0..GOLEM_DETECTED_TTL {
        memories.forget_outdated();
    }
    assert!(memories.has(MemoryId::GolemDetectedRecently), "at 599");
    memories.forget_outdated();
    assert!(!memories.has(MemoryId::GolemDetectedRecently), "at 600");
}

/// Installs the neutral villager brain on `id`.
fn install_brain(h: &mut Harness, id: i32) {
    h.run(|cx| {
        cx.mob
            .with_other_ai(id, |ai, _| {
                ai.brain = Some(Box::new(Brain::new(
                    &crate::entity::ai::brain::villager::neutral_spec(false),
                    &mut JavaRandom::new(0),
                )));
            })
            .expect("an attached AI");
    });
}

/// Sets another villager's `LAST_SLEPT`.
fn set_last_slept(h: &mut Harness, id: i32, value: i64) {
    h.run(|cx| {
        cx.mob
            .with_other_ai(id, |ai, _| {
                let memories = &mut ai.brain.as_deref_mut().expect("a brain").memories;
                memories.register(MemoryId::LastSlept);
                memories.set(MemoryId::LastSlept, MemoryValue::Long(value));
            })
            .expect("an attached AI");
    });
}

/// Another villager's `GOLEM_DETECTED_RECENTLY` presence.
fn detected(h: &mut Harness, id: i32) -> bool {
    h.run(|cx| {
        cx.mob
            .with_other_ai(id, |ai, _| {
                ai.brain
                    .as_deref()
                    .is_some_and(|brain| brain.memories.has(MemoryId::GolemDetectedRecently))
            })
            .expect("an attached AI")
    })
}

/// A level with a stone floor at y 63 and `count` villagers wanting a golem: the harness mob
/// at 0.5,70,0.5 (the caller) and the rest in a row.
fn village(count: usize) -> Harness {
    let mut h = Harness::new("minecraft:villager", Vec3::new(0.5, 70.0, 0.5));
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    for x in -16..=16 {
        for z in -16..=16 {
            h.world.put(plank_types::BlockPos::new(x, 63, z), stone);
        }
    }
    h.world.set_game_time(10_000);
    for i in 1..count {
        let x = 2.0 * f64::from(i32::try_from(i).unwrap()) + 0.5;
        let id = h
            .world
            .add_mob("minecraft:villager", Vec3::new(x, 70.0, 0.5));
        install_brain(&mut h, id);
        set_last_slept(&mut h, id, 9_900);
    }
    h
}

#[test]
fn m11e_br_golem_spawns_with_agreeing_villagers() {
    let mut h = village(usize::try_from(GOLEM_AGREEMENT).unwrap());
    let me = h.id;
    let mut others: Vec<i32> = h
        .world
        .context_ref()
        .entities
        .iter()
        .map(|entity| entity.base.id)
        .filter(|id| *id != me)
        .collect();
    others.sort_unstable();
    let mut memories = slept(9_900);
    let golem = h.run(|cx| spawn_golem_if_needed(cx, &mut memories, GOLEM_AGREEMENT));
    let golem = golem.expect("five agreed, a golem is summoned");
    let is_golem = {
        let entity = h.world.context_ref().entities.get(golem).expect("golem");
        crate::entity::types::type_name(entity.base.type_id) == Some("minecraft:iron_golem")
    };
    assert!(is_golem);
    // The golem stands on the floor at y 64, within the search ranges of the caller.
    let pos = h.world.context_ref().entities.get(golem).unwrap().base.pos;
    assert_eq!(pos.y, 64.0);
    assert!((pos.x - 0.5).abs() <= 8.5 && (pos.z - 0.5).abs() <= 8.5);
    // Every nearby villager, the caller included, remembers the golem.
    assert!(memories.has(MemoryId::GolemDetectedRecently));
    for id in others {
        assert!(detected(&mut h, id), "{id}");
    }
}

#[test]
fn m11e_br_golem_needs_the_agreement_and_draws_nothing_otherwise() {
    let mut h = Harness::new("minecraft:villager", Vec3::new(0.5, 70.0, 0.5));
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    for x in -16..=16 {
        for z in -16..=16 {
            h.world.put(plank_types::BlockPos::new(x, 63, z), stone);
        }
    }
    h.world.set_game_time(10_000);
    // Four want a golem: one short of five.
    for i in 1..GOLEM_AGREEMENT - 1 {
        let id = h.world.add_mob(
            "minecraft:villager",
            Vec3::new(2.0 * f64::from(i) + 0.5, 70.0, 0.5),
        );
        install_brain(&mut h, id);
        set_last_slept(&mut h, id, 9_900);
    }
    h.world.seed_randoms(1, 7, 3);
    let mut memories = slept(9_900);
    assert_eq!(
        h.run(|cx| spawn_golem_if_needed(cx, &mut memories, GOLEM_AGREEMENT)),
        None
    );
    // The level random was not drawn from.
    assert_eq!(
        h.world.context().random.next_long(),
        crate::loot::random::LegacyRandom::new(7).next_long()
    );
    assert!(
        h.world
            .context_ref()
            .entities
            .iter()
            .all(|entity| !matches!(&entity.kind, EntityKind::Mob(mob) if
                crate::entity::types::type_name(entity.base.type_id) == Some("minecraft:iron_golem")))
    );
}

#[test]
fn m11e_br_panic_tick_tries_every_100_ticks_with_three() {
    // Three agreeing villagers: the panic call site summons with its own count.
    let mut h = Harness::new("minecraft:villager", Vec3::new(0.5, 70.0, 0.5));
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    for x in -16..=16 {
        for z in -16..=16 {
            h.world.put(plank_types::BlockPos::new(x, 63, z), stone);
        }
    }
    h.world.set_game_time(10_000);
    for i in 1..PANIC_AGREEMENT {
        let id = h.world.add_mob(
            "minecraft:villager",
            Vec3::new(2.0 * f64::from(i) + 0.5, 70.0, 0.5),
        );
        install_brain(&mut h, id);
        set_last_slept(&mut h, id, 9_900);
    }
    h.world.seed_randoms(1, 7, 3);
    let mut memories = slept(9_900);
    // Not on a multiple of 100: nothing is drawn.
    h.run(|cx| panic_tick(cx, &mut memories, 99));
    assert_eq!(
        h.world.context().random.next_long(),
        crate::loot::random::LegacyRandom::new(7).next_long()
    );
    // On a multiple of 100: the spawn attempt draws the level random.
    h.run(|cx| panic_tick(cx, &mut memories, 100));
    assert_ne!(
        h.world.context().random.next_long(),
        crate::loot::random::LegacyRandom::new(7).next_long()
    );
}

/// Gates audit: 26.4 adds brittle ice to the floors a summoned iron golem refuses
/// (`SpawnUtil.Strategy.LEGACY_IRON_GOLEM`).
#[test]
fn gates_no_golem_is_summoned_on_brittle_ice() {
    plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
        let mut h = village(usize::try_from(GOLEM_AGREEMENT).unwrap());
        let ice = plank_data::blocks::default_state("minecraft:brittle_ice").unwrap();
        for x in -16..=16 {
            for z in -16..=16 {
                h.world.put(plank_types::BlockPos::new(x, 63, z), ice);
            }
        }
        let mut memories = slept(9_900);
        let golem = h.run(|cx| spawn_golem_if_needed(cx, &mut memories, GOLEM_AGREEMENT));
        assert_eq!(golem, None, "a golem stands on brittle ice");
    });
}
