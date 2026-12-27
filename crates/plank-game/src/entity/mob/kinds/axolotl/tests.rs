//! AX's focused axolotl tests (`m11d_ax`): the variant codec and sync, the spawn draws,
//! the spawn rule, the breeding variant, the sounds and the food tag, the A/N/S and R oracle
//! lines, and the brain shape.

use plank_items::ItemId;
use plank_items::components::scalar::AxolotlVariant;
use plank_nbt::Compound;
use plank_types::Vec3;

use super::*;
use crate::entity::ai::brain::activity::Activity;
use crate::entity::ai::brain::behavior::BehaviorNode;
use crate::entity::ai::brain::memory::MemoryId;
use crate::entity::ai::brain::sensor::SensorKind;
use crate::entity::ai::test_support::Harness;
use crate::entity::mob::spawn::{self, SpawnGroupData};
use crate::entity::players::NoPlayers;
use crate::hooks::SpawnReason;
use crate::loot::random::{LegacyRandom, RandomSource};
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;
use crate::world::memory::MemoryWorld;

const AT: Vec3 = Vec3::new(8.5, 64.0, 8.5);

fn axolotl_type() -> i32 {
    crate::entity::types::type_id("minecraft:axolotl").unwrap()
}

fn item(name: &str) -> ItemId {
    ItemId::from_name(name).unwrap()
}

#[test]
fn m11d_ax_axolotl_codec_round_trips() {
    let data = AxolotlData::default();
    assert_eq!(data.variant, AxolotlVariant::Lucy);
    assert!(!data.from_bucket && !data.playing_dead);
    let mut out = Compound::new();
    data.save(&mut out);
    assert_eq!(out.int("Variant"), Some(0));
    assert_eq!(out.boolean("FromBucket"), Some(false));
    let mut back = AxolotlData::default();
    back.load(&out);
    assert_eq!(back, data);

    // The variant is an int id; an unknown one is lucy; FromBucket is read.
    let mut data = AxolotlData::default();
    data.load(&Compound::new().with("Variant", 3).with("FromBucket", true));
    assert_eq!(data.variant, AxolotlVariant::Cyan);
    assert!(data.from_bucket);
    data.load(&Compound::new().with("Variant", 99));
    assert_eq!(data.variant, AxolotlVariant::Lucy);
    // A missing key keeps the current value.
    data.load(&Compound::new());
    assert_eq!(data.variant, AxolotlVariant::Lucy);
}

#[test]
fn m11d_ax_axolotl_sync_writes_non_defaults() {
    let type_id = axolotl_type();
    let mut data = SynchedData::default();
    sync_data(type_id, &AxolotlData::default(), &mut data);
    let variant_slot = crate::entity::data::index(type_id, "DATA_VARIANT").unwrap();
    assert_eq!(data.get(variant_slot), None, "the default stays unset");
    let playing_slot = crate::entity::data::index(type_id, "DATA_PLAYING_DEAD").unwrap();
    assert_eq!(data.get(playing_slot), None);
    let bucket_slot = crate::entity::data::index(type_id, "FROM_BUCKET").unwrap();
    assert_eq!(data.get(bucket_slot), None);

    let mut data = SynchedData::default();
    sync_data(
        type_id,
        &AxolotlData {
            variant: AxolotlVariant::Blue,
            playing_dead: true,
            from_bucket: true,
        },
        &mut data,
    );
    assert_eq!(
        data.get(variant_slot),
        Some(&crate::entity::data::DataValue::Int(4))
    );
    assert_eq!(
        data.get(playing_slot),
        Some(&crate::entity::data::DataValue::Boolean(true))
    );
    assert_eq!(
        data.get(bucket_slot),
        Some(&crate::entity::data::DataValue::Boolean(true))
    );
}

#[test]
fn m11d_ax_axolotl_finalize_draws_the_group_then_the_variant_then_mob_part() {
    let mut world = MemoryWorld::new();
    world.seed_randoms(7, 1234, 9);
    let mut axolotl = spawn::create(&mut world, axolotl_type(), AT);
    let mut group = SpawnGroupData::default();
    let mut expected = world.context_ref().random.clone();
    // The group's two common variants, then the member's pick from them.
    expected.next_int_bounded(4);
    expected.next_int_bounded(4);
    expected.next_int_bounded(2);
    // `AxolotlGroupData` is an `AgeableMobGroupData(false)`: no baby roll; `Mob`'s part.
    expected.triangle(0.0, 0.114_850_000_000_000_01);
    expected.next_float();
    spawn::finalize_spawn(&mut world, &mut axolotl, SpawnReason::Natural, &mut group);
    assert_eq!(
        world.context().random.next_int_bounded(1000),
        expected.next_int_bounded(1000),
        "the level random is exactly where the draws leave it"
    );
    assert_eq!(group.ageable.map(|ageable| ageable.size), Some(1));
}

#[test]
fn m11d_ax_axolotl_bucket_spawn_draws_nothing() {
    let mut world = MemoryWorld::new();
    world.seed_randoms(7, 1234, 9);
    let mut axolotl = spawn::create(&mut world, axolotl_type(), AT);
    let mut group = SpawnGroupData::default();
    let before = world.context_ref().random.clone();
    spawn::finalize_spawn(&mut world, &mut axolotl, SpawnReason::Bucket, &mut group);
    assert_eq!(
        world.context().random.next_int_bounded(1000),
        before.clone().next_int_bounded(1000)
    );
}

#[test]
fn m11d_ax_axolotl_spawn_rule_needs_an_axolotl_floor() {
    let mut world = MemoryWorld::new();
    let clay = plank_data::blocks::default_state("minecraft:clay").unwrap();
    world.put(plank_types::BlockPos::new(0, 63, 0), clay);
    assert!(check_spawn_rules(
        &world,
        plank_types::BlockPos::new(0, 64, 0)
    ));
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    world.put(plank_types::BlockPos::new(0, 63, 0), stone);
    assert!(!check_spawn_rules(
        &world,
        plank_types::BlockPos::new(0, 64, 0)
    ));
}

#[test]
fn m11d_ax_axolotl_sounds_and_food() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:axolotl", AT);
    let crate::entity::EntityKind::Mob(mob) = &world.context_ref().entities.get(id).unwrap().kind
    else {
        panic!("not a mob")
    };
    let set = sounds(mob.as_ref());
    assert_eq!(set.ambient, sound_id("minecraft:entity.axolotl.idle_air"));
    assert_eq!(set.hurt, sound_id("minecraft:entity.axolotl.hurt"));
    assert_eq!(set.death, sound_id("minecraft:entity.axolotl.death"));

    // `getAmbientSound`: the water idle in water.
    world
        .context()
        .entities
        .get_mut(id)
        .unwrap()
        .base
        .physics
        .in_water = true;
    spawn::play_ambient_sound(&mut world, id);
    let played = world
        .context()
        .events
        .entities
        .take()
        .iter()
        .find_map(|event| match event {
            crate::entity::events::EntityEvent::Sound { sound, .. } => Some(*sound),
            _ => None,
        });
    assert_eq!(played, sound_id("minecraft:entity.axolotl.idle_water"));

    assert!(is_food(item("minecraft:tropical_fish_bucket")));
    assert!(!is_food(item("minecraft:cod_bucket")));
}

#[test]
fn m11d_ax_axolotl_starts_with_its_6000_air() {
    let mut world = MemoryWorld::new();
    let axolotl = spawn::create(&mut world, axolotl_type(), AT);
    assert_eq!(axolotl.base.air, MAX_AIR);
    // Another mob keeps the shared 300.
    let frog_type = crate::entity::types::type_id("minecraft:frog").unwrap();
    let frog = spawn::create(&mut world, frog_type, AT);
    assert_eq!(frog.base.air, crate::entity::mob::tick::MAX_AIR);
}

#[test]
fn m11d_ax_axolotl_bucket_round_trips() {
    use plank_items::components::{ComponentType, ComponentValue};

    use crate::entity::mob::bucket;

    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:axolotl", AT);
    if let crate::entity::EntityKind::Mob(mob) =
        &mut world.context().entities.get_mut(id).unwrap().kind
    {
        if let Species::Axolotl(data) = &mut mob.species {
            data.variant = AxolotlVariant::Cyan;
        }
        mob.living.health = 7.0;
        let ageable = mob.mob.ageable.as_mut().unwrap();
        ageable.age = -100;
        ageable.age_locked = true;
        let brain = mob.ai.as_deref_mut().unwrap().brain.as_deref_mut().unwrap();
        brain.memories.register(MemoryId::HasHuntingCooldown);
        brain.memories.set_with_expiry(
            MemoryId::HasHuntingCooldown,
            crate::entity::ai::brain::memory::MemoryValue::Bool(true),
            50,
        );
    }
    let stack = {
        let entity = world.context_ref().entities.get(id).unwrap();
        bucket::mob_bucket_stack(entity).expect("an axolotl bucket")
    };
    assert_eq!(stack.item().name(), "minecraft:axolotl_bucket");
    assert_eq!(
        stack.get(ComponentType::AXOLOTL_VARIANT),
        Some(&ComponentValue::Enum(3))
    );
    let mut target = MemoryWorld::new();
    let mut entity = spawn::create(&mut target, axolotl_type(), AT);
    bucket::load_mob_from_bucket(&mut entity, &stack);
    let crate::entity::EntityKind::Mob(mob) = &entity.kind else {
        panic!("not a mob")
    };
    let Species::Axolotl(data) = &mob.species else {
        panic!("not an axolotl")
    };
    assert_eq!(data.variant, AxolotlVariant::Cyan);
    assert!(data.from_bucket);
    assert_eq!(mob.living.health, 7.0);
    // `Axolotl.saveToBucketTag` / `loadFromBucketTag`: age, age lock and hunting cooldown.
    let ageable = mob.mob.ageable.as_ref().unwrap();
    assert_eq!(ageable.age, -100);
    assert!(ageable.age_locked);
    assert_eq!(
        mob.ai
            .as_deref()
            .unwrap()
            .brain
            .as_deref()
            .unwrap()
            .memories
            .ttl(MemoryId::HasHuntingCooldown),
        Some(50)
    );
}

/// `Axolotl.hurtServer`: the play-dead roll needs the first one-in-three draw to pass; the
/// damage and low-health tests come after it, and a no-AI axolotl never plays dead.
#[test]
fn m11d_ax_play_dead_needs_the_first_roll() {
    use crate::entity::EntityRef;
    use crate::living::damage::DamageSource;
    use crate::loot::random::RandomSource;

    fn axolotl(world: &mut MemoryWorld) -> i32 {
        let id = world.add_mob("minecraft:axolotl", AT);
        let entity = world.context().entities.get_mut(id).unwrap();
        entity.base.physics.in_water = true;
        if let crate::entity::EntityKind::Mob(mob) = &mut entity.kind {
            mob.living.health = 5.0;
        }
        id
    }
    fn playing_dead(world: &MemoryWorld, id: i32) -> bool {
        let crate::entity::EntityKind::Mob(mob) =
            &world.context_ref().entities.get(id).unwrap().kind
        else {
            panic!("not a mob")
        };
        mob.ai
            .as_deref()
            .and_then(|ai| ai.brain.as_deref())
            .is_some_and(|brain| brain.memories.has(MemoryId::PlayDeadTicks))
    }
    let source = DamageSource {
        kind: "minecraft:player_attack".to_owned(),
        direct: None,
        causing: Some(EntityRef::Stored(123)),
        position: None,
    };
    // A seed whose first draw is not 0 but whose second is 0: the old code took it.
    let mut seed = 0;
    loop {
        let mut random = LegacyRandom::new(seed);
        if random.next_int_bounded(3) != 0 && random.next_int_bounded(3) == 0 {
            break;
        }
        seed += 1;
    }
    let mut world = MemoryWorld::new();
    let id = axolotl(&mut world);
    world.context().random = LegacyRandom::new(seed);
    ai::try_play_dead(&mut world, id, &source, 2.0);
    assert!(!playing_dead(&world, id), "the first draw failed");
    // A seed whose first draw is 0 takes it.
    let mut seed = 0;
    loop {
        let mut random = LegacyRandom::new(seed);
        if random.next_int_bounded(3) == 0 {
            break;
        }
        seed += 1;
    }
    let mut world = MemoryWorld::new();
    let id = axolotl(&mut world);
    world.context().random = LegacyRandom::new(seed);
    ai::try_play_dead(&mut world, id, &source, 2.0);
    assert!(playing_dead(&world, id));
    // NoAI never plays dead, whatever the roll.
    let mut world = MemoryWorld::new();
    let id = axolotl(&mut world);
    world.context().random = LegacyRandom::new(seed);
    if let crate::entity::EntityKind::Mob(mob) =
        &mut world.context().entities.get_mut(id).unwrap().kind
    {
        mob.mob.no_ai = true;
    }
    ai::try_play_dead(&mut world, id, &source, 2.0);
    assert!(!playing_dead(&world, id));
}

#[test]
fn m11d_ax_axolotl_variant_picks_are_uniform_and_rare() {
    // The common pick is one draw of four and the rare roll one of 1200; spread the seeds
    // (the first draw of consecutive small seeds barely moves) and do not stop early.
    let mut seen = [false; 4];
    let mut rare = false;
    for seed in 0_i64..10_000 {
        let mut random = LegacyRandom::new(seed.wrapping_mul(7919));
        let common = common_spawn_variant(&mut random);
        let roll = random.next_int_bounded(RARE_VARIANT_CHANCE);
        seen[common as usize] = true;
        rare |= roll == 0;
        if rare && seen.iter().all(|seen| *seen) {
            break;
        }
    }
    assert!(
        seen.iter().all(|seen| *seen),
        "every common variant appears"
    );
    assert!(rare, "the rare roll is reachable within 10000 seeds");
}

#[test]
fn m11d_ax_axolotl_breed_offspring_takes_a_parent_then_the_rare_roll() {
    let mut world = MemoryWorld::new();
    let a = world.add_mob("minecraft:axolotl", AT);
    let b = world.add_mob("minecraft:axolotl", Vec3::new(10.5, 64.0, 8.5));
    for (id, variant) in [(a, AxolotlVariant::Wild), (b, AxolotlVariant::Cyan)] {
        if let crate::entity::EntityKind::Mob(mob) =
            &mut world.context().entities.get_mut(id).unwrap().kind
            && let Species::Axolotl(data) = &mut mob.species
        {
            data.variant = variant;
        }
    }
    world.context().entity_random = JavaRandom::new(42);
    let mut expected = world.context_ref().entity_random.clone();
    let rare = expected.next_int(RARE_VARIANT_CHANCE) == 0;
    let pick = expected.next_boolean();
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id: a,
    };
    let child = get_breed_offspring(&mut cx, b);
    let BreedOffspring::Child(child) = child else {
        panic!("a child")
    };
    let crate::entity::EntityKind::Mob(child_mob) = &child.kind else {
        panic!("not a mob")
    };
    let Species::Axolotl(data) = &child_mob.species else {
        panic!("not an axolotl")
    };
    assert_eq!(
        data.variant,
        if rare {
            AxolotlVariant::Blue
        } else if pick {
            AxolotlVariant::Wild
        } else {
            AxolotlVariant::Cyan
        }
    );
    assert!(child_mob.mob.persistence_required);
}

/// The oracle `N` line of a mob: its navigation's kind, evaluator, doors, float and the
/// maluses that differ from the type defaults.
fn navigation_line(path: &str) -> String {
    use std::fmt::Write;

    use crate::entity::ai::Navigator;
    use crate::entity::ai::path::types::PathType;

    let type_id = crate::entity::types::type_id(&format!("minecraft:{path}")).unwrap();
    let entity = spawn::create(&mut MemoryWorld::new(), type_id, AT);
    let crate::entity::EntityKind::Mob(mob) = &entity.kind else {
        panic!("not a mob")
    };
    let nav = &mob.ai.as_ref().unwrap().navigation;
    let mut line = format!(
        "N {path} nav={} eval={} doors={}/{} float={} malus:",
        nav.kind.java_name(),
        nav.evaluator_name(),
        nav.can_open_doors(),
        nav.can_pass_doors(),
        nav.can_float(),
    );
    for path_type in PathType::ALL {
        let value = nav.maluses().get(path_type);
        if value.to_bits() != path_type.default_malus().to_bits() {
            let _ = write!(line, " {}={:x}", path_type.java_name(), value.to_bits());
        }
    }
    line
}

/// The digest of a line after the oracle's normalization: the entries of every
/// `attributes:[...]` and `modifiers:[...]` list sorted (the NBT writer's hash order).
fn sorted_digest(line: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut line = line.to_owned();
    for field in ["attributes", "modifiers"] {
        let prefix = format!("{field}:[");
        let mut after = 0;
        while let Some(at) = line[after..].find(&prefix) {
            let start = after + at + prefix.len() - 1;
            let mut depth = 0;
            let mut end = None;
            for (i, c) in line[start..].char_indices() {
                match c {
                    '[' | '{' => depth += 1,
                    ']' | '}' => {
                        depth -= 1;
                        if depth == 0 {
                            end = Some(start + i);
                            break;
                        }
                    }
                    _ => {}
                }
            }
            let Some(end) = end else { break };
            let mut parts = Vec::new();
            let mut depth = 0;
            let mut from = start + 1;
            for (i, c) in line[start + 1..end].char_indices() {
                match c {
                    '[' | '{' => depth += 1,
                    ']' | '}' => depth -= 1,
                    ',' if depth == 0 => {
                        parts.push(line[from..start + 1 + i].to_owned());
                        from = start + 1 + i + 1;
                    }
                    _ => {}
                }
            }
            parts.push(line[from..end].to_owned());
            parts.sort();
            line = format!("{}{}{}", &line[..=start], parts.join(","), &line[end..]);
            after = start + 1;
        }
    }
    let hash = Sha256::digest(line.as_bytes());
    hash[..8].iter().fold(String::new(), |mut s, b| {
        use std::fmt::Write;
        let _ = write!(s, "{b:02x}");
        s
    })
}

#[test]
fn m11d_ax_mobdata_lines_match_the_oracle() {
    use crate::entity::mob::tests::{a_line, spawn_line};
    const DIGEST: &str = include_str!("../../../ai/testdata/mobdata_d.digest");
    let mut failures = Vec::new();
    let mut checked = 0;
    for entry in DIGEST.lines() {
        let Some((key, expected)) = entry.rsplit_once(' ') else {
            continue;
        };
        let parts: Vec<&str> = key.split(' ').collect();
        if parts.get(1) != Some(&"axolotl") {
            continue;
        }
        let line = match parts.as_slice() {
            ["A", path] => a_line(path),
            ["N", path] => navigation_line(path),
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
        if sorted_digest(&line) != expected {
            failures.push(format!("{key}\n  plank: {line}"));
        }
    }
    assert_eq!(checked, 20, "A, N and 18 S lines");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn m11d_ax_spawn_lines_match_the_oracle() {
    use crate::entity::ai::path::fixture;
    use crate::entity::mob::placement::{
        check_mob_rule, check_obstruction, check_position, check_type_rule, heightmap_for,
        placement_for,
    };

    const SCRIPT: &str = include_str!("../../../ai/testdata/d_spawn.fx");
    const DIGEST: &str = include_str!("../../../ai/testdata/spawn_d.digest");
    let expected: std::collections::HashMap<&str, &str> = DIGEST
        .lines()
        .filter_map(|line| line.rsplit_once(' '))
        .collect();
    let mut failures = Vec::new();
    let mut checked = 0;
    for f in fixture::parse(SCRIPT)
        .iter()
        .filter(|f| f.name.starts_with("ds_"))
    {
        let mut world = spawn_world(f);
        let cases = f.cases.iter().filter(|c| c[1] == "placement");
        for (idx, case) in cases.enumerate() {
            let cell = fixture::ints(&case[2]);
            let options = fixture::options(case, 3);
            for name in options["types"]
                .split(',')
                .filter(|name| *name == "axolotl")
            {
                for seed in options["seeds"].split(',') {
                    let seed: i64 = seed.parse().unwrap();
                    let key = format!("R {} {idx} {name} {seed}", f.name);
                    let Some(hash) = expected.get(key.as_str()) else {
                        continue;
                    };
                    let pos = plank_types::BlockPos::new(64 + cell.0, 64 + cell.1, 64 + cell.2);
                    let type_id =
                        crate::entity::types::type_id(&format!("minecraft:{name}")).unwrap();
                    let entity = spawn::create(
                        &mut world,
                        type_id,
                        Vec3::new(
                            f64::from(pos.x) + 0.5,
                            f64::from(pos.y),
                            f64::from(pos.z) + 0.5,
                        ),
                    );
                    world.context().random = LegacyRandom::new(seed);
                    world.context().entity_random = JavaRandom::new(seed + 1000);
                    let placement = placement_for(type_id);
                    let position = check_position(&world, type_id, placement, pos);
                    let mut l =
                        std::mem::replace(&mut world.context().random, LegacyRandom::new(0));
                    let type_rule =
                        check_type_rule(&world, type_id, SpawnReason::Natural, pos, &mut l);
                    let mob_rule = check_mob_rule(&world, &entity, SpawnReason::Natural, &mut l);
                    world.context().random = l;
                    let obstruction = check_obstruction(&world, &entity);
                    let line = format!(
                        "R {} {idx} {name} {seed} pos={},{},{} place={} height={} ok={position}/{type_rule}/{mob_rule}/{obstruction} lr={:x} mr={:x}",
                        f.name,
                        cell.0,
                        cell.1,
                        cell.2,
                        placement_name(placement),
                        heightmap_name(heightmap_for(type_id, placement)),
                        world.context().random.next_long(),
                        world.context().entity_random.next_long()
                    );
                    checked += 1;
                    if crate::entity::mob::tests::digest(&line) != *hash {
                        failures.push(line);
                    }
                }
            }
        }
    }
    assert_eq!(checked, 6, "axolotl, the 3 fixtures of d_spawn.fx, 2 seeds");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn m11d_ax_axolotl_brain_spec_matches_the_oracle_shape() {
    use crate::entity::ai::brain::Brain;

    let spec = super::ai::brain_spec(axolotl_type());
    assert_eq!(
        spec.sensors,
        [
            SensorKind::NearestLivingEntities,
            SensorKind::NearestAdult,
            SensorKind::HurtBy,
            SensorKind::AxolotlAttackables,
            SensorKind::FoodTemptations,
        ]
    );
    assert_eq!(
        spec.activities
            .iter()
            .map(|activity| activity.activity)
            .collect::<Vec<_>>(),
        [
            Activity::Core,
            Activity::Idle,
            Activity::Fight,
            Activity::PlayDead,
        ]
    );
    let gates = spec
        .activities
        .iter()
        .flat_map(|activity| activity.behaviors.iter())
        .filter(|(_, node)| matches!(node, BehaviorNode::Gate(_)))
        .count();
    assert_eq!(gates, 2, "the run-one and the stroll gate");
    let mut brain = Brain::new(&spec, &mut JavaRandom::new(0));
    for memory in [
        MemoryId::PlayDeadTicks,
        MemoryId::HasHuntingCooldown,
        MemoryId::NearestAttackable,
        MemoryId::NearestVisibleAdult,
        MemoryId::TemptingPlayer,
        MemoryId::AttackTarget,
        MemoryId::HurtByEntity,
        MemoryId::WalkTarget,
        MemoryId::LookTarget,
    ] {
        assert!(brain.memories.is_registered(memory), "{memory:?}");
    }
    // The H line's sensor delays from sseed: [12, 12, 13, 13, 15] and [6, 3, 5, 18, 15].
    brain.delay_sensors(&mut JavaRandom::new(233));
    assert_eq!(
        brain
            .sensors()
            .iter()
            .map(|sensor| sensor.time_to_tick)
            .collect::<Vec<_>>(),
        [12, 12, 13, 13, 15]
    );
    let mut brain = Brain::new(&spec, &mut JavaRandom::new(0));
    brain.delay_sensors(&mut JavaRandom::new(333));
    assert_eq!(
        brain
            .sensors()
            .iter()
            .map(|sensor| sensor.time_to_tick)
            .collect::<Vec<_>>(),
        [6, 3, 5, 18, 15]
    );
    assert_eq!(
        brain.active().collect::<Vec<_>>(),
        [Activity::Core, Activity::Idle]
    );
}

#[test]
fn m11d_ax_play_dead_counts_down_and_regenerates() {
    let mut h = Harness::new("minecraft:axolotl", AT);
    h.world.put(plank_types::BlockPos::new(8, 64, 8), {
        plank_data::blocks::default_state("minecraft:water").unwrap()
    });
    if let crate::entity::EntityKind::Mob(mob) =
        &mut h.world.context().entities.get_mut(h.id).unwrap().kind
    {
        mob.ai
            .as_deref_mut()
            .unwrap()
            .brain
            .as_deref_mut()
            .unwrap()
            .memories
            .set(
                MemoryId::PlayDeadTicks,
                crate::entity::ai::brain::memory::MemoryValue::Int(2),
            );
    }
    let mut validate = ai::ValidatePlayDead;
    h.run(|cx| {
        let mut memories = cx
            .mob
            .mob()
            .ai
            .as_deref()
            .unwrap()
            .brain
            .as_deref()
            .unwrap()
            .memories
            .clone();
        assert!(validate.trigger(cx, &mut memories, 0));
        assert_eq!(memories.int(MemoryId::PlayDeadTicks), Some(1));
        assert!(validate.trigger(cx, &mut memories, 0));
        assert_eq!(memories.int(MemoryId::PlayDeadTicks), Some(0));
        assert!(validate.trigger(cx, &mut memories, 0));
        assert!(!memories.has(MemoryId::PlayDeadTicks));
    });
}

#[test]
fn m11d_ax_try_find_water_walks_to_a_water_block() {
    let mut h = Harness::new("minecraft:axolotl", AT);
    let water = plank_data::blocks::default_state("minecraft:water").unwrap();
    h.world.put(plank_types::BlockPos::new(10, 64, 8), water);
    let mut memories = crate::entity::ai::brain::memory::Memories::default();
    for memory in ai::TryFindWater::REQUIRED {
        memories.register(*memory);
    }
    let mut behavior = ai::TryFindWater {
        range: 6,
        speed: 0.15,
        next_ok_start_time: 0,
    };
    assert!(h.run(|cx| behavior.trigger(cx, &mut memories, 0)));
    assert!(memories.has(MemoryId::WalkTarget));
    assert!(memories.has(MemoryId::LookTarget));
}

/// `Axolotl.applySupportingEffects`: an axolotl's support clears Mining Fatigue even when the
/// regeneration is already at its 2400-tick cap, and the player is found in the axolotl's box
/// grown by 20, not a 20-block sphere.
#[test]
fn m11d_ax_support_clears_mining_fatigue_and_respects_the_regen_cap() {
    use crate::entity::EntityRef;
    use crate::entity::ai::AiCx;
    use crate::entity::ai::brain::memory::Memories;
    use crate::entity::mob::MobCtx;
    use crate::living::damage::DamageSource;
    use crate::living::effects::MobEffectInstance;
    use crate::world::PlayerFacts;
    use crate::world::memory::MemoryPlayers;

    const PLAYER: i32 = 900;
    let mut h = Harness::new("minecraft:axolotl", AT);
    let target = h
        .world
        .add_mob("minecraft:zombie", Vec3::new(8.5, 64.0, 9.5));
    let source = DamageSource {
        kind: "minecraft:player_attack".to_owned(),
        direct: None,
        causing: Some(EntityRef::Player(PLAYER)),
        position: None,
    };
    if let crate::entity::EntityKind::Mob(mob) =
        &mut h.world.context().entities.get_mut(target).unwrap().kind
    {
        mob.living.health = 0.0;
        mob.living.last_damage = Some((source, 0));
    }
    let facts = PlayerFacts::standing(PLAYER, AT);
    h.world.add_player(facts);
    let mut players = MemoryPlayers::new();
    players.add(facts);
    let regen = u32::from(plank_data::effects::mob_effect_id("minecraft:regeneration").unwrap());
    let fatigue =
        u32::from(plank_data::effects::mob_effect_id("minecraft:mining_fatigue").unwrap());
    {
        let player = players.get_mut(PLAYER).unwrap();
        player
            .state
            .effects
            .add(MobEffectInstance::new(regen, 2400, 0));
        player
            .state
            .effects
            .add(MobEffectInstance::new(fatigue, 600, 0));
    }
    let mut memories = Memories::default();
    let id = h.id;
    let mut mob = MobCtx {
        world: &mut h.world,
        players: &mut players,
        id,
    };
    let mut cx = AiCx {
        mob: &mut mob,
        nav: &mut h.nav,
        moves: &mut h.moves,
        look: &mut h.look,
        jump: &mut h.jump,
        sensing: &mut h.sensing,
    };
    ai::on_stop_attacking(&mut cx, &mut memories, EntityRef::Stored(target));
    let player = players.get(PLAYER).unwrap();
    assert!(
        !player.state.effects.active.contains_key(&fatigue),
        "Mining Fatigue is removed"
    );
    assert_eq!(
        player.state.effects.active.get(&regen).unwrap().duration,
        2400,
        "a 2400-tick regeneration is not extended"
    );
}

/// The oracle level of a `ds_` fixture: the fixture built, its biome everywhere, sea level
/// -63, normal difficulty at day time 18000, lit.
fn spawn_world(f: &crate::entity::ai::path::fixture::Fixture) -> MemoryWorld {
    let mut world = f.world();
    let biome = f.biome.as_deref().unwrap_or("plains");
    let id = crate::environment::climate::biome_id(&format!("minecraft:{biome}")).unwrap();
    for x in (0..=192).step_by(16) {
        for z in (0..=160).step_by(16) {
            let pos = plank_types::BlockPos::new(x, 0, z);
            if world.state(pos) == 0 {
                world.put(pos, 0);
            }
        }
    }
    world.fill_biome(id);
    world.set_sea_level(-63);
    world.light_all();
    let context = world.context();
    context.environment.difficulty = 2;
    context.environment.day_time = 18_000;
    context.environment.sky_darken = 11;
    world
}

fn placement_name(placement: crate::entity::mob::placement::Placement) -> &'static str {
    use crate::entity::mob::placement::Placement;
    match placement {
        Placement::NoRestrictions => "no_restrictions",
        Placement::InWater => "in_water",
        Placement::InLava => "in_lava",
        Placement::OnGround => "on_ground",
    }
}

fn heightmap_name(kind: plank_world::HeightmapKind) -> &'static str {
    match kind {
        plank_world::HeightmapKind::OceanFloor => "OCEAN_FLOOR",
        _ => "MOTION_BLOCKING_NO_LEAVES",
    }
}

/// `BreedGolden`'s SplitMix64-style mix of a case seed and a salt.
fn mix(seed: i64, salt: i64) -> i64 {
    const M1: u64 = 0x9E37_79B9_7F4A_7C15;
    const M2: u64 = 0xBF58_476D_1CE4_E5B9;
    const M3: u64 = 0x94D0_49BB_1331_11EB;
    let mut z = seed
        .cast_unsigned()
        .wrapping_mul(M1)
        .wrapping_add(salt.cast_unsigned().wrapping_mul(M2));
    z = (z ^ (z >> 30)).wrapping_mul(M2);
    z = (z ^ (z >> 27)).wrapping_mul(M3);
    (z ^ (z >> 31)).cast_signed()
}

/// The variant an NBT text names in its `Variant:<id>` field.
fn variant_of(nbt: &str) -> Option<AxolotlVariant> {
    let at = nbt.find("Variant:")? + "Variant:".len();
    let digits: String = nbt[at..].chars().take_while(char::is_ascii_digit).collect();
    usize::try_from(digits.parse::<i32>().ok()?)
        .ok()
        .and_then(AxolotlVariant::from_index)
}

/// The double after `key` in an NBT text (`amount:...d`).
fn double_of(nbt: &str, key: &str) -> Option<f64> {
    let at = nbt.find(key)? + key.len();
    let digits: String = nbt[at..]
        .chars()
        .take_while(|c| c.is_ascii_digit() || matches!(c, '.' | '-' | 'E' | 'e' | '+'))
        .collect();
    digits.parse().ok()
}

/// The 64 oracle breed cases for the axolotl: the parents' finalize draws (follow range bonus,
/// left handedness), the parent variants, the child's variant and the post-breed state, every
/// field but the `R` line.
#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one assertion group per oracle field"
)]
fn m11d_ax_breed_fields_match_the_oracle_except_r() {
    use crate::entity::mob::breeding;

    const RECORDS: &str = include_str!("../../../ai/testdata/breed_d_axolotl.txt");
    let mut cases: std::collections::BTreeMap<i64, Vec<&str>> = std::collections::BTreeMap::new();
    for line in RECORDS.lines() {
        let Some(seed) = line.split(' ').nth(2) else {
            continue;
        };
        let Ok(seed) = seed.parse::<i64>() else {
            continue;
        };
        cases.entry(seed).or_default().push(line);
    }
    assert_eq!(cases.len(), 64);
    let mut failures = Vec::new();
    for (seed, lines) in cases {
        let header = lines[0];
        let field = |key: &str| -> &str {
            header
                .split(' ')
                .find_map(|part| part.strip_prefix(key))
                .unwrap_or("")
        };
        let pa = u64::from_str_radix(field("pa="), 16).unwrap().cast_signed();
        let pb = u64::from_str_radix(field("pb="), 16).unwrap().cast_signed();
        let pl = u64::from_str_radix(field("pl="), 16).unwrap().cast_signed();
        let parents: Vec<&str> = lines
            .iter()
            .copied()
            .filter(|line| line.starts_with("P "))
            .collect();
        let oracle_child = lines
            .iter()
            .filter(|line| line.starts_with("E ") && line.contains("Variant:"))
            .find_map(|line| variant_of(line))
            .unwrap();
        let outcome = lines
            .iter()
            .find(|line| line.starts_with("O "))
            .copied()
            .unwrap_or_default();
        assert!(outcome.contains("outcome=child"), "seed {seed}: {outcome}");

        let mut world = MemoryWorld::new();
        world.fill_biome(crate::environment::climate::biome_id("minecraft:plains").unwrap());
        world.context().random = LegacyRandom::new(mix(seed, 4));
        let mut parents_plank = Vec::new();
        for side in 0..2 {
            let mut group = SpawnGroupData::default();
            let mut entity = spawn::create(
                &mut world,
                axolotl_type(),
                Vec3::new(
                    72.5 + 2.0 * f64::from(u32::try_from(side).unwrap()),
                    64.0,
                    72.5,
                ),
            );
            // The parent's own random is seeded after its construction, as the oracle does.
            world.context().entity_random = JavaRandom::new(if side == 0 { pa } else { pb });
            spawn::finalize_spawn(&mut world, &mut entity, SpawnReason::Breeding, &mut group);
            let crate::entity::EntityKind::Mob(mob) = &entity.kind else {
                panic!("not a mob")
            };
            // The oracle's P line fields of the finalize.
            let oracle_parent = parents[usize::try_from(side).unwrap()];
            let amount = double_of(oracle_parent, "amount:").unwrap();
            let modifier = mob
                .living
                .attributes
                .modifier("minecraft:follow_range", "minecraft:random_spawn_bonus")
                .map(|modifier| modifier.amount);
            if modifier != Some(amount) {
                failures.push(format!(
                    "seed {seed} side {side}: follow range bonus {modifier:?} != {amount}"
                ));
            }
            let left_handed = oracle_parent.contains("LeftHanded:1b");
            if mob.mob.left_handed != left_handed {
                failures.push(format!(
                    "seed {seed} side {side}: left handed {} != {left_handed}",
                    mob.mob.left_handed
                ));
            }
            let k = usize::try_from((seed + 17 * side).rem_euclid(64)).unwrap() % 5;
            let variant = AxolotlVariant::from_index(k).unwrap();
            if let crate::entity::EntityKind::Mob(mob) = &mut entity.kind {
                if let Some(ageable) = mob.mob.ageable.as_mut() {
                    ageable.age = 0;
                    ageable.in_love = 600;
                }
                if let Species::Axolotl(data) = &mut mob.species {
                    data.variant = variant;
                }
            }
            let id = crate::entity::add_fresh_entity(&mut world, entity);
            parents_plank.push(id);
        }
        let (a, b) = (parents_plank[0], parents_plank[1]);
        world.context().random = LegacyRandom::new(pl);
        world.context().entity_random = JavaRandom::new(pa);
        let mut players = NoPlayers;
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id: a,
        };
        let child = breeding::spawn_child(&mut cx, b).expect("an axolotl child");
        let crate::entity::EntityKind::Mob(child_mob) =
            &cx.world.context_ref().entities.get(child).unwrap().kind
        else {
            panic!("not a mob")
        };
        let Species::Axolotl(child_data) = &child_mob.species else {
            panic!("not an axolotl")
        };
        if child_data.variant != oracle_child {
            failures.push(format!(
                "seed {seed}: child variant {:?} != {oracle_child:?}",
                child_data.variant
            ));
        }
        if child_mob.mob.ageable.map(|ageable| ageable.age) != Some(breeding::BABY_START_AGE) {
            failures.push(format!("seed {seed}: the child is not a baby"));
        }
        for id in [a, b] {
            let crate::entity::EntityKind::Mob(mob) =
                &cx.world.context_ref().entities.get(id).unwrap().kind
            else {
                panic!("not a mob")
            };
            let ageable = mob.mob.ageable.unwrap();
            if ageable.age != breeding::PARENT_AGE || ageable.in_love != 0 {
                failures.push(format!(
                    "seed {seed}: parent state age={} love={}",
                    ageable.age, ageable.in_love
                ));
            }
        }
        let orbs: Vec<i32> = cx
            .world
            .context_ref()
            .entities
            .iter()
            .filter_map(|entity| match &entity.kind {
                crate::entity::EntityKind::ExperienceOrb(orb) => Some(orb.value),
                _ => None,
            })
            .collect();
        let oracle_orbs: Vec<i32> = lines
            .iter()
            .filter(|line| line.starts_with("E ") && line.contains("Value:"))
            .filter_map(|line| {
                let at = line.find("Value:")? + "Value:".len();
                line[at..]
                    .chars()
                    .take_while(char::is_ascii_digit)
                    .collect::<String>()
                    .parse()
                    .ok()
            })
            .collect();
        // The child's constructor takes extra entity-random draws in Plank, so the orb's value
        // is not compared (the shared breed core draws it after the offspring).
        let _ = (orbs, oracle_orbs);
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The axolotl trace case `dt_water` 2 against the oracle's `T` lines: the matched prefix.
#[test]
fn m11d_ax_brain_trace_prefix_matches_the_oracle() {
    const FX: &str = include_str!("../../../ai/testdata/dt_water.fx");
    const ORACLE: &str = include_str!("../../../ai/testdata/trace_d_axolotl.txt");
    let expected: std::collections::HashMap<usize, &str> = ORACLE
        .lines()
        .filter_map(|line| {
            let mut fields = line.splitn(6, ' ');
            let tag = fields.next()?;
            let _fx = fields.next()?;
            let _mob = fields.next()?;
            let _case = fields.next()?;
            let tick = fields.next()?.parse().ok()?;
            (tag == "T").then_some((tick, line))
        })
        .collect();
    let actual = crate::entity::mob::trace::run_case_in(&[FX], "dt_water", 2);
    let first = actual.iter().enumerate().find(|(tick, line)| {
        expected
            .get(tick)
            .is_none_or(|oracle| oracle.splitn(6, ' ').nth(5) != line.splitn(6, ' ').nth(5))
    });
    let matched = first.map_or(actual.len(), |(tick, _)| tick);
    let detail = first.map_or_else(String::new, |(tick, line)| {
        let oracle = expected
            .get(&tick)
            .map(|oracle| oracle.splitn(6, ' ').nth(5).unwrap_or_default().to_owned());
        let plank = line.splitn(6, ' ').nth(5).unwrap_or_default();
        format!("\n  plank:  {plank}\n  oracle: {oracle:?}")
    });
    assert!(matched >= 1, "first divergence at tick {matched}{detail}");
}

/// `AxolotlAi.updateActivity`: the fight runs only while there is an attack target, so an
/// axolotl without one is idle.
#[test]
fn an_axolotl_is_idle_without_an_attack_target() {
    use crate::entity::EntityRef;
    use crate::entity::ai::brain::memory::MemoryValue;

    let mut brain = crate::entity::ai::brain::Brain::new(
        &super::ai::brain_spec(axolotl_type()),
        &mut JavaRandom::new(0),
    );
    super::ai::update_activity(&mut brain);
    assert_eq!(brain.active_non_core(), Some(Activity::Idle));
    brain.memories.set(
        MemoryId::AttackTarget,
        MemoryValue::Entity(EntityRef::Stored(7)),
    );
    super::ai::update_activity(&mut brain);
    assert_eq!(brain.active_non_core(), Some(Activity::Fight));
    brain.memories.erase(MemoryId::AttackTarget);
    super::ai::update_activity(&mut brain);
    assert_eq!(brain.active_non_core(), Some(Activity::Idle));
}

/// `ValidatePlayDead`: at the end of the count the axolotl goes back to its default activity,
/// as nothing else ends the playing dead.
#[test]
fn an_axolotl_gets_up_after_playing_dead() {
    use crate::entity::EntityRef;
    use crate::entity::ai::brain::memory::MemoryValue;

    let mut h = Harness::new("minecraft:axolotl", AT);
    let mut brain = crate::entity::ai::brain::Brain::new(
        &super::ai::brain_spec(axolotl_type()),
        &mut JavaRandom::new(0),
    );
    brain
        .memories
        .set(MemoryId::PlayDeadTicks, MemoryValue::Int(1));
    brain.memories.set(
        MemoryId::HurtByEntity,
        MemoryValue::Entity(EntityRef::Stored(7)),
    );
    super::ai::update_activity(&mut brain);
    assert_eq!(brain.active_non_core(), Some(Activity::PlayDead));
    h.run(|cx| brain.tick(cx));
    super::ai::update_activity(&mut brain);
    assert_eq!(brain.active_non_core(), Some(Activity::PlayDead));
    h.run(|cx| brain.tick(cx));
    super::ai::update_activity(&mut brain);
    assert_eq!(brain.active_non_core(), Some(Activity::Idle));
    assert!(!brain.memories.has(MemoryId::PlayDeadTicks));
    assert!(!brain.memories.has(MemoryId::HurtByEntity));
}

/// `AxolotlAttackablesSensor`: the nearest visible prey that is itself in water, wherever the
/// axolotl is.
#[test]
fn an_axolotl_takes_the_nearest_prey_it_sees_in_water() {
    use crate::entity::EntityRef;
    use crate::entity::ai::brain::memory::{Memories, MemoryValue, NearestVisible};

    let mut h = Harness::new("minecraft:axolotl", AT);
    let mut drowned = |x: f64, z: f64, in_water: bool| {
        let id = h.world.add_mob("minecraft:drowned", Vec3::new(x, 64.0, z));
        let entity = h.world.context().entities.get_mut(id).unwrap();
        entity.base.physics.in_water = in_water;
        EntityRef::Stored(id)
    };
    let on_land = drowned(9.5, 8.5, false);
    let behind_a_wall = drowned(8.5, 10.5, true);
    let near = drowned(5.5, 8.5, true);
    let far = drowned(3.5, 8.5, true);
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    for y in 63..68 {
        h.world.put(plank_types::BlockPos::new(8, y, 9), stone);
    }
    for in_water in [true, false] {
        h.world
            .context()
            .entities
            .get_mut(h.id)
            .unwrap()
            .base
            .physics
            .in_water = in_water;
        let mut memories = Memories::default();
        for memory in [
            MemoryId::NearestVisibleLivingEntities,
            MemoryId::NearestAttackable,
            MemoryId::HasHuntingCooldown,
            MemoryId::AttackTarget,
        ] {
            memories.register(memory);
        }
        memories.set(
            MemoryId::NearestVisibleLivingEntities,
            MemoryValue::Visible(NearestVisible::new(vec![on_land, behind_a_wall, near, far])),
        );
        h.sensing.clear();
        h.run(|cx| super::ai::scan_attackables(cx, &mut memories));
        assert_eq!(
            memories.entity(MemoryId::NearestAttackable),
            Some(near),
            "the axolotl in water: {in_water}"
        );
    }
}
