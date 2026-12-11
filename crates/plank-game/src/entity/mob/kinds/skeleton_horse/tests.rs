//! HC's focused tests for the undead horses (`m11d_hc`): the skeleton horse keys and trap
//! (trigger, despawn), the zombie horse jockey and attributes, and the `mobdata_d` lines.

use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};

use super::*;
use crate::entity::mob::kinds::abstract_chested_horse::test_support::sorted_lists;
use crate::world::BlockWorld;
use crate::world::memory::MemoryWorld;

const AT: Vec3 = Vec3::new(8.5, 64.0, 8.5);
const PLAYER: i32 = 5;

fn type_of(name: &str) -> i32 {
    crate::entity::types::type_id(&format!("minecraft:{name}")).unwrap()
}

fn mob(world: &dyn crate::world::BlockWorld, id: i32) -> &crate::entity::mob::Mob {
    let entity = world.context_ref().entities.get(id).unwrap();
    let crate::entity::EntityKind::Mob(mob) = &entity.kind else {
        panic!("not a mob")
    };
    mob
}

fn skeleton_horse_of(world: &dyn crate::world::BlockWorld, id: i32) -> SkeletonHorseData {
    match &mob(world, id).species {
        crate::entity::mob::species::Species::SkeletonHorse(data) => data.clone(),
        _ => panic!("not a skeleton horse"),
    }
}

#[test]
fn m11d_hc_skeleton_horse_keys_round_trip() {
    let nbt = Compound::new()
        .with("Tame", true)
        .with("SkeletonTrap", true)
        .with("SkeletonTrapTime", 42);
    let mut data = SkeletonHorseData::default();
    data.load(&nbt);
    assert!(data.is_trap);
    assert_eq!(data.trap_time, 42);
    assert!(data.horse.is_tamed());
    let mut out = Compound::new();
    data.save(&mut out);
    assert_eq!(out.get("SkeletonTrap"), Some(&Tag::Byte(1)));
    assert_eq!(out.get("SkeletonTrapTime"), Some(&Tag::Int(42)));
    assert_eq!(
        out.get("ChestedHorse"),
        None,
        "no chest on a skeleton horse"
    );
}

#[test]
fn m11d_hc_skeleton_horse_attributes_draw_jump_only() {
    use crate::loot::random::RandomSource;
    let mut random = crate::loot::random::LegacyRandom::new(0);
    let mut untouched = crate::loot::random::LegacyRandom::new(0);
    let jump = abstract_horse::generate_jump_strength(&mut random);
    assert!((0.4..=1.0).contains(&jump));
    for _ in 0..3 {
        untouched.next_double();
    }
    assert_eq!(
        random.next_int_bounded(1000),
        untouched.next_int_bounded(1000),
        "three doubles"
    );
}

#[test]
fn m11d_hc_zombie_horse_attributes_draw_jump_then_speed() {
    use crate::loot::random::RandomSource;
    let mut random = crate::loot::random::LegacyRandom::new(5);
    let mut untouched = crate::loot::random::LegacyRandom::new(5);
    let jump = abstract_horse::generate_jump_strength(&mut random);
    let speed = abstract_horse::generate_speed(&mut random);
    assert!((0.5..0.5 + 3.0 * 0.066_666_666_666_666_67).contains(&jump));
    assert!(speed > 9.0 / 42.16 && speed < 12.0 / 42.16);
    for _ in 0..6 {
        untouched.next_double();
    }
    assert_eq!(
        random.next_int_bounded(1000),
        untouched.next_int_bounded(1000),
        "six doubles"
    );
}

#[test]
fn m11d_hc_zombie_horse_natural_spawn_brings_its_zombie() {
    use crate::hooks::SpawnReason;
    use crate::util::java_random::JavaRandom;
    let mut world = MemoryWorld::new();
    world.context().random = crate::loot::random::LegacyRandom::new(0);
    world.context().entity_random = JavaRandom::new(1000);
    let mut entity = crate::entity::mob::spawn::create(&mut world, type_of("zombie_horse"), AT);
    let local = crate::world::difficulty::DifficultyInstance::at(&world, BlockPos::new(8, 64, 8));
    crate::entity::mob::spawn::finalize_with(
        &mut world,
        &mut entity,
        SpawnReason::Natural,
        &mut crate::entity::mob::spawn::SpawnGroupData::default(),
        local,
    );
    let riders = &world.context_ref().mob_tick.jockey_riders;
    assert_eq!(riders.len(), 1, "one zombie jockey");
    let rider = &riders[0];
    assert_eq!(
        crate::entity::types::type_name(rider.base.type_id),
        Some("minecraft:zombie")
    );
    assert_eq!(rider.base.vehicle, Some(entity.base.id));
    assert!(entity.base.passenger_ids.contains(&rider.base.id));
    let crate::entity::EntityKind::Mob(zombie) = &rider.kind else {
        panic!()
    };
    assert_eq!(
        zombie
            .mob
            .equipment
            .get(plank_items::components::equippable::EquipmentSlot::Mainhand)
            .item()
            .name(),
        "minecraft:iron_spear"
    );
}

#[test]
fn m11d_hc_skeleton_trap_hook_can_cancel() {
    use std::sync::Arc;

    use crate::hooks::HookId;
    use crate::hooks::recording::{Answer, RecordingHooks};
    let mut world = MemoryWorld::new();
    world.add_player(crate::world::PlayerFacts::standing(PLAYER, AT));
    let id = world.add_mob("minecraft:skeleton_horse", AT);
    let hooks = Arc::new(RecordingHooks::new());
    hooks.answer(HookId::SkeletonHorseTrap, Answer::Cancel);
    world.context().hooks = hooks;
    let mut players = world.memory_players().clone();
    let mut cx = crate::entity::mob::MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    trap::set_trap(&mut cx, true);
    trap::tick(&mut cx);
    assert!(trap::is_trap(cx.mob()), "a cancel leaves it trapped");
    assert!(
        cx.world
            .context_ref()
            .entities
            .iter()
            .all(|entity| !matches!(&entity.kind, crate::entity::EntityKind::Lightning(_))),
        "no bolt"
    );
}

#[test]
fn m11d_hc_skeleton_horse_never_ages_and_slows_less_in_water() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:skeleton_horse", AT);
    let skeleton = mob(&world, id);
    assert_eq!(
        crate::entity::mob::kinds::water_slow_down(skeleton),
        0.96_f32
    );
    assert!(!crate::entity::mob::kinds::can_age_up(skeleton));
    let donkey = world.add_mob("minecraft:donkey", AT);
    let donkey = mob(&world, donkey);
    assert_eq!(crate::entity::mob::kinds::water_slow_down(donkey), 0.8_f32);
    assert!(crate::entity::mob::kinds::can_age_up(donkey));
}

/// The jockey is built on a scratch entity random (vanilla's unseeded rider random): a
/// zombie horse leaves `E` exactly where a donkey with the same seed leaves it.
#[test]
fn m11d_hc_zombie_horse_jockey_leaves_the_entity_random_alone() {
    use crate::hooks::SpawnReason;
    use crate::util::java_random::JavaRandom;
    fn final_long(name: &str, seed: i64) -> i64 {
        let mut world = MemoryWorld::new();
        world.context().random = crate::loot::random::LegacyRandom::new(seed);
        world.context().entity_random = JavaRandom::new(seed + 1000);
        let mut entity = crate::entity::mob::spawn::create(&mut world, type_of(name), AT);
        let local =
            crate::world::difficulty::DifficultyInstance::at(&world, BlockPos::new(8, 64, 8));
        crate::entity::mob::spawn::finalize_with(
            &mut world,
            &mut entity,
            SpawnReason::Natural,
            &mut crate::entity::mob::spawn::SpawnGroupData::default(),
            local,
        );
        world.context().entity_random.next_long()
    }
    assert_eq!(final_long("zombie_horse", 0), final_long("donkey", 0));
    assert_eq!(final_long("zombie_horse", 3), final_long("donkey", 3));
}

#[test]
fn m11d_hc_skeleton_trap_triggers_near_a_player() {
    let mut world = MemoryWorld::new();
    world.add_player(crate::world::PlayerFacts::standing(PLAYER, AT));
    let id = world.add_mob("minecraft:skeleton_horse", AT);
    let mut players = world.memory_players().clone();
    let mut cx = crate::entity::mob::MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    trap::set_trap(&mut cx, true);
    trap::tick(&mut cx);
    let data = skeleton_horse_of(&*cx.world, id);
    assert!(!data.is_trap, "the trap fired once");
    assert!(data.horse.is_tamed(), "the trap tames the horse");
    let passengers = cx
        .world
        .context_ref()
        .entities
        .get(id)
        .map(|entity| entity.base.passenger_ids.len());
    assert_eq!(passengers, Some(1), "a skeleton rides it");
    let horses = cx
        .world
        .context_ref()
        .entities
        .iter()
        .filter(|entity| {
            matches!(&entity.kind, crate::entity::EntityKind::Mob(m)
                if matches!(m.species, crate::entity::mob::species::Species::SkeletonHorse(_)))
        })
        .count();
    assert_eq!(horses, 1 + usize::try_from(trap::EXTRA_HORSES).unwrap());
    let bolts = cx
        .world
        .context_ref()
        .entities
        .iter()
        .filter(|entity| matches!(&entity.kind, crate::entity::EntityKind::Lightning(_)))
        .count();
    assert_eq!(bolts, 1);
}

#[test]
fn m11d_hc_trap_horse_despawns_after_its_life() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:skeleton_horse", AT);
    {
        let crate::entity::EntityKind::Mob(mob) =
            &mut world.context().entities.get_mut(id).unwrap().kind
        else {
            panic!()
        };
        let crate::entity::mob::species::Species::SkeletonHorse(data) = &mut mob.species else {
            panic!()
        };
        data.is_trap = true;
        data.trap_time = trap::TRAP_MAX_LIFE - 1;
    }
    let mut players = world.memory_players().clone();
    let mut cx = crate::entity::mob::MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    ai_step(&mut cx);
    assert!(
        cx.world.context_ref().entities.get(id).is_none(),
        "discarded at 18000"
    );
}

#[test]
fn m11d_hc_weather_trap_spawns_the_skeleton_horse() {
    use crate::entity::EntityKind;
    use crate::entity::mob::species::Species;
    let mut world = MemoryWorld::new();
    let pos = Vec3::new(8.5, 64.0, 8.5);
    let bolt = crate::entity::lightning::strike(
        &mut world,
        pos,
        true,
        None,
        crate::hooks::LightningCause::Weather,
    );
    assert!(bolt.is_some(), "the visual bolt is added too");
    let horses: Vec<i32> = world
        .context_ref()
        .entities
        .iter()
        .filter_map(|entity| match &entity.kind {
            EntityKind::Mob(m) if matches!(m.species, Species::SkeletonHorse(_)) => {
                Some(entity.base.id)
            }
            _ => None,
        })
        .collect();
    assert_eq!(horses.len(), 1, "the trap horse");
    assert!(trap::is_trap(mob(&world, horses[0])));
    // A normal strike spawns no horse.
    let mut world = MemoryWorld::new();
    crate::entity::lightning::strike(
        &mut world,
        pos,
        false,
        None,
        crate::hooks::LightningCause::Weather,
    );
    assert!(!world.context_ref().entities.iter().any(|entity| {
        matches!(&entity.kind, EntityKind::Mob(m)
            if matches!(m.species, Species::SkeletonHorse(_)))
    }));
}

/// The skeleton horse's `A` and `S` lines hash to `mobdata_d.digest`.
#[test]
fn m11d_hc_skeleton_horse_mobdata_lines_match_the_oracle() {
    use crate::entity::mob::tests::{digest, spawn_line};
    use crate::hooks::SpawnReason;
    const DIGEST: &str = include_str!("../../../ai/testdata/mobdata_d.digest");
    let mut failures = Vec::new();
    let mut checked = 0;
    for entry in DIGEST.lines() {
        let Some((key, expected)) = entry.rsplit_once(' ') else {
            continue;
        };
        let parts: Vec<&str> = key.split(' ').collect();
        if parts.get(1).copied() != Some("skeleton_horse") {
            continue;
        }
        let line = match parts.as_slice() {
            ["A", path] => crate::entity::mob::tests::a_line(path),
            ["S", path, difficulty, seed] => {
                let level = match *difficulty {
                    "easy" => 1,
                    "normal" => 2,
                    _ => 3,
                };
                spawn_line(
                    "S",
                    path,
                    (difficulty, level),
                    seed.parse().unwrap(),
                    SpawnReason::Natural,
                )
            }
            _ => continue,
        };
        checked += 1;
        if digest(&sorted_lists(&line)) != expected {
            failures.push(format!("{key}\n  plank: {line}"));
        }
    }
    assert!(
        checked >= 19,
        "the skeleton horse A and S lines ({checked})"
    );
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
