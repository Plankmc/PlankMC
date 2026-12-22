//! SN's focused tests (`m11d_sn`): the state codec and synched values, the brain's sensors
//! and activities, the sniff/dig/search behaviors, digging loot, breeding and the oracle
//! lines.

use plank_items::ItemId;
use plank_types::Vec3;

use super::*;
use crate::entity::ai::brain::memory::{Memories, MemoryId, MemoryValue};
use crate::entity::ai::goal::target::gl_test_support::{add_mob, seed_e};
use crate::entity::ai::test_support::Harness;
use crate::entity::data::{DataValue, SynchedData, index};
use crate::entity::mob::spawn::{self, SpawnGroupData};
use crate::entity::players::NoPlayers;
use crate::hooks::SpawnReason;
use crate::loot::random::{LegacyRandom, RandomSource};
use crate::world::memory::MemoryWorld;

const AT: Vec3 = Vec3::new(8.5, 64.0, 8.5);

fn sniffer_type() -> i32 {
    crate::entity::types::type_id("minecraft:sniffer").unwrap()
}

fn item(name: &str) -> ItemId {
    ItemId::from_name(name).unwrap()
}

fn harness() -> Harness {
    Harness::new("minecraft:sniffer", AT)
}

/// Runs `f` on the species data of mob `id`.
fn edit(h: &mut Harness, id: i32, f: impl FnOnce(&mut SnifferData)) {
    let entity = h.world.context().entities.get_mut(id).unwrap();
    let EntityKind::Mob(mob) = &mut entity.kind else {
        panic!("not a mob");
    };
    let Species::Sniffer(data) = &mut mob.species else {
        panic!("not a sniffer");
    };
    f(data);
}

/// `Sniffer.tick`'s digging case posts `entity_action` at the head block every ten ticks
/// (a sculk sensor of frequency 4 can hear it).
#[test]
fn m11d_sn_digging_posts_entity_action_every_ten_ticks() {
    let mut h = harness();
    let id = h.id;
    edit(&mut h, id, |data| data.state = SnifferState::Digging);
    h.world.listen(BlockPos::new(8, 64, 8), 16);
    h.mob(|cx| {
        cx.base_mut().tick_count = 10;
        <Hooks as super::super::d1::Hooks>::pre_tick(&Hooks, cx);
    });
    let posted = h.world.take_game_events();
    assert_eq!(
        posted
            .iter()
            .filter(|post| post.event == crate::world::game_event::events::GameEvent::ENTITY_ACTION)
            .count(),
        1
    );
    h.mob(|cx| {
        cx.base_mut().tick_count = 11;
        <Hooks as super::super::d1::Hooks>::pre_tick(&Hooks, cx);
    });
    assert!(h.world.take_game_events().is_empty());
}

#[test]
fn m11d_sn_state_ids_round_trip() {
    for (index, state) in SnifferState::ALL.into_iter().enumerate() {
        assert_eq!(state.id() as usize, index);
        assert_eq!(SnifferState::from_id(state.id()), state);
    }
    // An unknown id reads as idling (the id mapper's out-of-bounds strategy).
    assert_eq!(SnifferState::from_id(99), SnifferState::Idling);
    assert_eq!(SnifferData::default().state, SnifferState::Idling);
}

#[test]
fn m11d_sn_sync_writes_non_defaults() {
    let type_id = sniffer_type();
    let mut data = SynchedData::default();
    sync_data(type_id, &SnifferData::default(), &mut data);
    assert!(data.values().is_empty(), "the defaults stay unset");

    // The state is a varint of its id; the drop tick an int.
    let mut synched = SynchedData::default();
    sync_data(
        type_id,
        &SnifferData {
            state: SnifferState::Digging,
            drop_seed_at_tick: 130,
        },
        &mut synched,
    );
    let state_slot = index(type_id, "DATA_STATE").unwrap();
    assert_eq!(
        synched.get(state_slot),
        Some(&DataValue::Encoded(super::super::cat::varint(5)))
    );
    let drop_slot = index(type_id, "DATA_DROP_SEED_AT_TICK").unwrap();
    assert_eq!(synched.get(drop_slot), Some(&DataValue::Int(130)));

    // Back to the defaults: both slots are cleared.
    sync_data(type_id, &SnifferData::default(), &mut synched);
    assert_eq!(synched.get(state_slot), None);
    assert_eq!(synched.get(drop_slot), None);
}

#[test]
fn m11d_sn_sounds_food_and_head_yaw() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:sniffer", AT);
    let EntityKind::Mob(mob) = &world.context_ref().entities.get(id).unwrap().kind else {
        panic!("not a mob");
    };
    let set = sounds(mob);
    assert_eq!(set.ambient, sound_id("minecraft:entity.sniffer.idle"));
    assert_eq!(set.hurt, sound_id("minecraft:entity.sniffer.hurt"));
    assert_eq!(set.death, sound_id("minecraft:entity.sniffer.death"));
    assert_eq!(set.step, sound_id("minecraft:entity.sniffer.step"));
    assert_eq!(super::super::max_head_yaw(mob), 50.0);
    // Digging and searching have no ambient sound.
    for state in [SnifferState::Digging, SnifferState::Searching] {
        let mut copy = mob.clone();
        if let Species::Sniffer(data) = &mut copy.species {
            data.state = state;
        }
        assert_eq!(sounds(&copy).ambient, None, "{state:?}");
    }

    assert!(is_food(item("minecraft:torchflower_seeds")));
    assert!(!is_food(item("minecraft:pitcher_pod")));
}

#[test]
fn m11d_sn_sensor_delays_match_the_oracle_h_line() {
    use crate::entity::ai::brain::Brain;
    use crate::util::java_random::JavaRandom;

    let spec = super::ai::brain_spec(sniffer_type());
    assert_eq!(
        spec.sensors,
        &[
            crate::entity::ai::brain::sensor::SensorKind::NearestLivingEntities,
            crate::entity::ai::brain::sensor::SensorKind::HurtBy,
            crate::entity::ai::brain::sensor::SensorKind::NearestPlayers,
            crate::entity::ai::brain::sensor::SensorKind::FoodTemptations,
        ]
    );
    let mut brain = Brain::new(&spec, &mut JavaRandom::new(0));
    // The oracle H line: nearest_living_entities:2,hurt_by:16,nearest_players:1,
    // food_temptations:13 from sseed 224.
    brain.delay_sensors(&mut JavaRandom::new(224));
    assert_eq!(
        brain
            .sensors()
            .iter()
            .map(|sensor| sensor.time_to_tick)
            .collect::<Vec<_>>(),
        [2, 16, 1, 13]
    );
}

#[test]
fn m11d_sn_brain_has_the_four_activities_and_one_shuffle() {
    use crate::entity::ai::brain::activity::Activity;

    let spec = super::ai::brain_spec(sniffer_type());
    let activities: Vec<Activity> = spec.activities.iter().map(|a| a.activity).collect();
    assert_eq!(
        activities,
        [
            Activity::Core,
            Activity::Idle,
            Activity::Sniff,
            Activity::Dig
        ]
    );
    assert_eq!(spec.core, Activity::Core);
    assert_eq!(spec.default, Activity::Idle);
}

#[test]
fn m11d_sn_can_sniff_follows_the_vanilla_conditions() {
    let mut h = harness();
    let mut memories = Memories::default();
    for memory in [
        MemoryId::TemptingPlayer,
        MemoryId::IsPanicking,
        MemoryId::IsInWater,
    ] {
        memories.register(memory);
    }
    h.run(|cx| {
        cx.mob.base_mut().on_ground = true;
        assert!(can_sniff(cx, &memories));
        cx.mob.base_mut().on_ground = false;
        assert!(!can_sniff(cx, &memories), "not on the ground");
        cx.mob.base_mut().on_ground = true;
        cx.mob.base_mut().physics.in_water = true;
        assert!(!can_sniff(cx, &memories), "in water");
        cx.mob.base_mut().physics.in_water = false;
        memories.set(
            MemoryId::TemptingPlayer,
            MemoryValue::Entity(crate::entity::EntityRef::Player(1)),
        );
        assert!(!can_sniff(cx, &memories), "tempted");
        memories.erase(MemoryId::TemptingPlayer);
        memories.set(MemoryId::IsPanicking, MemoryValue::Bool(true));
        assert!(!can_sniff(cx, &memories), "panicking");
    });
}

#[test]
fn m11d_sn_dig_positions_need_the_diggable_tag_and_a_fresh_position() {
    let mut world = MemoryWorld::new();
    // A stone floor everywhere, a dirt patch below the head (yaw 0: 2.25 blocks south).
    for x in -8..8 {
        for z in -8..8 {
            world.put(
                BlockPos::new(x, 63, z),
                plank_data::blocks::default_state("minecraft:stone").unwrap(),
            );
        }
    }
    let id = world.add_mob("minecraft:sniffer", Vec3::new(0.5, 64.0, 0.5));
    world.seed_randoms(1, 2, 3);
    let type_id = sniffer_type();
    let mut nav = crate::entity::ai::navigation::PathNavigation::for_type(
        type_id,
        crate::entity::ai::navigation::base_follow_range(type_id),
    );
    let mut players = NoPlayers;
    let mut memories = Memories::default();
    memories.register(MemoryId::SnifferExploredPositions);
    let mut mob = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    mob.base_mut().yaw = 0.0;
    mob.base_mut().on_ground = true;
    let mut cx = crate::entity::ai::AiCx {
        mob: &mut mob,
        nav: &mut nav,
        moves: &mut crate::entity::ai::control::MoveControl::default(),
        look: &mut crate::entity::ai::control::LookControl::default(),
        jump: &mut crate::entity::ai::control::JumpControl::default(),
        sensing: &mut crate::entity::ai::sensing::Sensing::default(),
    };
    let head = head_block(&cx);
    assert_eq!(head, BlockPos::new(0, 64, 2));
    let below = BlockPos::new(head.x, head.y - 1, head.z);
    assert!(
        !can_dig_at(&mut cx, &memories, below),
        "stone is not diggable"
    );
    cx.mob.world.set_block_default(
        below,
        plank_data::blocks::default_state("minecraft:dirt").unwrap(),
        crate::world::flags::UpdateFlags::ALL,
    );
    let path = cx.nav.create_path_to_pos(cx.mob, below, 1);
    assert!(
        path.as_ref().is_some_and(|path| path.reached),
        "dirt reachable: path={path:?}"
    );
    assert!(can_dig_at(&mut cx, &memories, below), "dirt reachable");
    // An explored position is refused.
    memories.set(
        MemoryId::SnifferExploredPositions,
        MemoryValue::GlobalPositions(vec![(
            cx.mob.world.context_ref().environment.dimension.to_owned(),
            below,
        )]),
    );
    assert!(!can_dig_at(&mut cx, &memories, below), "explored");
    // Another dimension's position does not count.
    memories.set(
        MemoryId::SnifferExploredPositions,
        MemoryValue::GlobalPositions(vec![("minecraft:the_nether".to_owned(), below)]),
    );
    assert!(can_dig_at(&mut cx, &memories, below));
}

#[test]
fn m11d_sn_digging_drops_the_gift_at_the_recorded_tick() {
    let mut h = harness();
    let id = h.id;
    let tick = h
        .world
        .context_ref()
        .entities
        .get(id)
        .unwrap()
        .base
        .tick_count;
    edit(&mut h, id, |data| {
        data.state = SnifferState::Digging;
        data.drop_seed_at_tick = tick;
    });
    h.mob(drop_seed);
    let items: Vec<String> = h
        .world
        .context_ref()
        .entities
        .iter()
        .filter_map(|entity| match &entity.kind {
            EntityKind::Item(item) => Some(item.stack().item().name().to_owned()),
            _ => None,
        })
        .collect();
    assert_eq!(items.len(), 1, "{items:?}");
    assert!(
        items[0] == "minecraft:torchflower_seeds" || items[0] == "minecraft:pitcher_pod",
        "{items:?}"
    );
    let seeds = crate::entity::mob::sounds::sound_id("minecraft:entity.sniffer.drop_seed").unwrap();
    assert!(
        h.world
            .context_ref()
            .events
            .entities
            .events()
            .iter()
            .any(|event| matches!(event, crate::entity::events::EntityEvent::Sound { sound, .. } if *sound == seeds))
    );

    // Another tick drops nothing.
    edit(&mut h, id, |data| data.drop_seed_at_tick = tick + 1);
    h.mob(drop_seed);
    assert_eq!(
        h.world
            .context_ref()
            .entities
            .iter()
            .filter(|entity| matches!(entity.kind, EntityKind::Item(_)))
            .count(),
        1
    );
}

#[test]
fn m11d_sn_digging_start_records_the_drop_tick_and_the_state() {
    let mut h = harness();
    let id = h.id;
    let tick = h
        .world
        .context_ref()
        .entities
        .get(id)
        .unwrap()
        .base
        .tick_count;
    h.mob(|mob| transition(mob, SnifferState::Digging));
    let entity = h.world.context_ref().entities.get(id).unwrap();
    let EntityKind::Mob(mob) = &entity.kind else {
        panic!("not a mob");
    };
    let Species::Sniffer(data) = &mob.species else {
        panic!("not a sniffer");
    };
    assert_eq!(data.state, SnifferState::Digging);
    assert_eq!(data.drop_seed_at_tick, tick + DIGGING_DROP_SEED_OFFSET);
    let slot = index(sniffer_type(), "DATA_STATE").unwrap();
    assert_eq!(
        entity.base.data.get(slot),
        Some(&DataValue::Encoded(super::super::cat::varint(5)))
    );
}

#[test]
fn m11d_sn_breeding_lays_an_egg_item_and_ages_both_parents() {
    use crate::entity::mob::breeding;

    let mut h = harness();
    let me = h.id;
    let partner = add_mob(&mut h, "sniffer", Vec3::new(9.5, 64.0, 8.5));
    for id in [me, partner] {
        let entity = h.world.context().entities.get_mut(id).unwrap();
        let EntityKind::Mob(mob) = &mut entity.kind else {
            panic!("not a mob");
        };
        mob.mob.ageable.as_mut().unwrap().in_love = 600;
    }
    seed_e(&mut h, 12);
    assert_eq!(h.mob(|mob| breeding::spawn_child(mob, partner)), None);
    for id in [me, partner] {
        let entity = h.world.context_ref().entities.get(id).unwrap();
        let EntityKind::Mob(mob) = &entity.kind else {
            panic!("not a mob");
        };
        let ageable = mob.mob.ageable.unwrap();
        assert_eq!((ageable.age, ageable.in_love), (6000, 0));
    }
    let names: Vec<String> = h
        .world
        .context_ref()
        .entities
        .iter()
        .filter_map(|entity| match &entity.kind {
            EntityKind::Item(item) => Some(item.stack().item().name().to_owned()),
            _ => None,
        })
        .collect();
    assert_eq!(names, ["minecraft:sniffer_egg"]);
    assert!(
        h.world
            .context_ref()
            .entities
            .iter()
            .any(|entity| matches!(entity.kind, EntityKind::ExperienceOrb(_)))
    );
    let plop = crate::entity::mob::sounds::sound_id("minecraft:block.sniffer_egg.plop").unwrap();
    assert!(
        h.world
            .context_ref()
            .events
            .entities
            .events()
            .iter()
            .any(|event| matches!(event, crate::entity::events::EntityEvent::Sound { sound, .. } if *sound == plop))
    );
}

#[test]
fn m11d_sn_mating_needs_both_idle_states() {
    use crate::entity::mob::breeding;

    let mut h = harness();
    let me = h.id;
    let partner = add_mob(&mut h, "sniffer", Vec3::new(9.5, 64.0, 8.5));
    for id in [me, partner] {
        let entity = h.world.context().entities.get_mut(id).unwrap();
        let EntityKind::Mob(mob) = &mut entity.kind else {
            panic!("not a mob");
        };
        mob.mob.ageable.as_mut().unwrap().in_love = 600;
    }
    assert!(h.mob(|mob| breeding::can_mate(mob, partner)));
    // Both states must be idling, scenting or feeling happy.
    edit(&mut h, partner, |data| data.state = SnifferState::Sniffing);
    assert!(!h.mob(|mob| breeding::can_mate(mob, partner)));
    edit(&mut h, partner, |data| data.state = SnifferState::Scenting);
    assert!(h.mob(|mob| breeding::can_mate(mob, partner)));
    edit(&mut h, me, |data| data.state = SnifferState::Digging);
    assert!(!h.mob(|mob| breeding::can_mate(mob, partner)));
}

#[test]
fn m11d_sn_finalize_ages_and_draws_the_spawn_bonus() {
    let mut world = MemoryWorld::new();
    let plains = crate::environment::climate::biome_id("minecraft:plains").unwrap_or(0);
    world.fill_biome(plains);
    let mut entity = crate::entity::mob::tests::oracle_mob(&mut world, "sniffer");
    world.context().random = LegacyRandom::new(7);
    world.context().entity_random = crate::util::java_random::JavaRandom::new(1007);
    spawn::finalize_spawn(
        &mut world,
        &mut entity,
        SpawnReason::Natural,
        &mut SpawnGroupData::default(),
    );
    let EntityKind::Mob(mob) = &entity.kind else {
        panic!("not a mob");
    };
    assert_eq!(mob.mob.ageable.unwrap().age, 0);
    assert!(
        mob.living
            .attributes
            .has_modifier("minecraft:follow_range", "minecraft:random_spawn_bonus")
    );
}

// =============================================================================================
// The oracle lines
// =============================================================================================

/// The oracle `N <name>` line of the mob `id`: its navigation kind and evaluator, door
/// flags, float flag and every non-default path-type malus.
fn navigation_line(world: &dyn crate::world::BlockWorld, id: i32, name: &str) -> String {
    use std::fmt::Write;

    use crate::entity::ai::Navigator;
    use crate::entity::ai::path::types::PathType;

    let entity = world.context_ref().entities.get(id).unwrap();
    let EntityKind::Mob(mob) = &entity.kind else {
        panic!("not a mob")
    };
    let nav = &mob.ai.as_ref().unwrap().navigation;
    let mut line = format!(
        "N {name} nav={} eval={} doors={}/{} float={} malus:",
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

/// The sniffer's `A`, `N` and `S` lines hash to `mobdata_d.digest`.
#[test]
fn m11d_sn_mobdata_lines_match_the_oracle() {
    use crate::entity::mob::tests::{a_line, digest, spawn_line};

    const DIGEST: &str = include_str!("../../../ai/testdata/mobdata_d.digest");
    let mut failures = Vec::new();
    let mut checked = 0;
    for entry in DIGEST.lines() {
        let Some((key, expected)) = entry.rsplit_once(' ') else {
            continue;
        };
        let parts: Vec<&str> = key.split(' ').collect();
        if parts.get(1) != Some(&"sniffer") {
            continue;
        }
        let line = match parts.as_slice() {
            ["A", path] => a_line(path),
            ["N", name] => {
                let mut world = MemoryWorld::new();
                let id = world.add_mob("minecraft:sniffer", AT);
                navigation_line(&world, id, name)
            }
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
        if digest(&line) != expected {
            failures.push(format!("{key}\n  plank: {line}"));
        }
    }
    assert_eq!(checked, 20, "A, N and six S lines");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

fn ty(name: &str) -> i32 {
    crate::entity::types::type_id(&format!("minecraft:{name}")).unwrap()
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

/// The oracle level of a `ds_` fixture: the fixture built, its biome everywhere, the flat
/// level's sea level -63, normal difficulty at day time 18000, lit.
fn spawn_world(f: &crate::entity::ai::path::fixture::Fixture) -> MemoryWorld {
    use crate::world::BlockWorld;

    let mut world = f.world();
    let biome = f.biome.as_deref().unwrap_or("plains");
    let id = crate::environment::climate::biome_id(&format!("minecraft:{biome}")).unwrap();
    for x in (0..=192).step_by(16) {
        for z in (0..=160).step_by(16) {
            let pos = BlockPos::new(x, 0, z);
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

/// The `R` line of `name` at fixture cell `cell` with `seed`.
fn r_line(
    world: &mut MemoryWorld,
    (fx, idx): (&str, usize),
    name: &str,
    seed: i64,
    cell: (i32, i32, i32),
) -> String {
    use crate::entity::mob::placement::{
        check_mob_rule, check_obstruction, check_position, check_type_rule, heightmap_for,
        placement_for,
    };
    use crate::world::BlockWorld;

    let pos = BlockPos::new(64 + cell.0, 64 + cell.1, 64 + cell.2);
    let type_id = ty(name);
    let entity = crate::entity::mob::spawn::create(
        world,
        type_id,
        Vec3::new(
            f64::from(pos.x) + 0.5,
            f64::from(pos.y),
            f64::from(pos.z) + 0.5,
        ),
    );
    world.context().random = crate::loot::random::LegacyRandom::new(seed);
    world.context().entity_random = crate::util::java_random::JavaRandom::new(seed + 1000);
    let placement = placement_for(type_id);
    let position = check_position(world, type_id, placement, pos);
    let mut l = std::mem::replace(
        &mut world.context().random,
        crate::loot::random::LegacyRandom::new(0),
    );
    let type_rule = check_type_rule(world, type_id, SpawnReason::Natural, pos, &mut l);
    let mob_rule = check_mob_rule(world, &entity, SpawnReason::Natural, &mut l);
    world.context().random = l;
    let obstruction = check_obstruction(world, &entity);
    format!(
        "R {fx} {idx} {name} {seed} pos={},{},{} place={} height={} ok={position}/{type_rule}/{mob_rule}/{obstruction} lr={:x} mr={:x}",
        cell.0,
        cell.1,
        cell.2,
        placement_name(placement),
        heightmap_name(heightmap_for(type_id, placement)),
        world.context().random.next_long(),
        world.context().entity_random.next_long()
    )
}

/// The sniffer's `R` placement lines in every `ds_` fixture hash to `spawn_d.digest`.
#[test]
fn m11d_sn_spawn_placement_lines_match_the_oracle() {
    use crate::entity::ai::path::fixture;

    const SCRIPT: &str = include_str!("../../../ai/testdata/d_spawn.fx");
    let expected = crate::entity::ai::oracle_d::spawn_digest();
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
            if !options["types"].split(',').any(|name| name == "sniffer") {
                continue;
            }
            for seed in options["seeds"].split(',') {
                let seed: i64 = seed.parse().unwrap();
                let line = r_line(&mut world, (&f.name, idx), "sniffer", seed, cell);
                let key = line.split(' ').take(5).collect::<Vec<_>>().join(" ");
                checked += 1;
                if expected.get(&key) != Some(&crate::entity::mob::tests::digest(&line)) {
                    failures.push(format!("{key}\n  {line}"));
                }
            }
        }
    }
    assert!(checked >= 6, "{checked} lines checked");
    assert!(
        failures.is_empty(),
        "{} differ:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// The brain trace case against the oracle's hashed `T` lines: the whole 201-tick case
/// matches (the H line's sensor delays from `sseed`, the idle shuffle, the stroll and the
/// unreachable walk target).
#[test]
fn m11d_sn_brain_trace_matches_the_oracle() {
    use crate::entity::ai::path::fixture;

    const FX: &str = include_str!("../../../ai/testdata/d_brain.fx");
    const DIGEST: &str = include_str!("../../../ai/testdata/trace_d.digest");
    let expected: std::collections::HashMap<&str, &str> = DIGEST
        .lines()
        .filter_map(|line| line.rsplit_once(' '))
        .collect();
    let actual = crate::entity::mob::trace::run_case_in(&[FX], "dt_brain", 1);
    assert_eq!(actual.len(), 201);
    let mut matched = 0;
    for (tick, line) in actual.iter().enumerate() {
        let key = format!("dt_brain:sniffer:1:{tick}");
        match expected.get(key.as_str()) {
            Some(wanted) if *wanted == fixture::sha16(line) => matched += 1,
            _ => break,
        }
    }
    assert_eq!(
        matched,
        201,
        "first divergence at tick {matched}: {:?}",
        actual.get(matched)
    );
}

// =============================================================================================
// The breed records
// =============================================================================================

/// One sniffer breed case of the oracle text.
#[derive(Debug, Default)]
struct BreedCase {
    /// The parent A, parent B and level random seeds of the breed phase.
    seeds: [i64; 3],
    /// The two `P` lines' NBT text.
    parents: [String; 2],
    /// The `O` line.
    outcome: String,
    /// The `E` lines of experience orbs.
    orbs: Vec<String>,
    /// The `E` lines of items.
    items: Vec<String>,
    /// The two `Q` lines.
    states: [String; 2],
}

/// The 64 sniffer breed cases of the copied oracle text, by case seed.
fn breed_cases() -> std::collections::BTreeMap<i64, BreedCase> {
    const TEXT: &str = include_str!("../../../ai/testdata/breed_d_sniffer.txt");
    let mut cases: std::collections::BTreeMap<i64, BreedCase> = std::collections::BTreeMap::new();
    for line in TEXT.lines() {
        let fields: Vec<&str> = line.splitn(4, ' ').collect();
        let [tag, _species, seed, rest] = fields.as_slice() else {
            continue;
        };
        let Ok(seed) = seed.parse::<i64>() else {
            continue;
        };
        let case = cases.entry(seed).or_default();
        match *tag {
            "B" => {
                for part in rest.split(' ') {
                    let Some((key, value)) = part.split_once('=') else {
                        continue;
                    };
                    let slot = match key {
                        "pa" => 0,
                        "pb" => 1,
                        "pl" => 2,
                        _ => continue,
                    };
                    if let Ok(value) = u64::from_str_radix(value, 16) {
                        case.seeds[slot] = value.cast_signed();
                    }
                }
            }
            "P" => {
                let side = usize::from(rest.starts_with('B'));
                if let Some((_, nbt)) = rest.split_once('{') {
                    case.parents[side] = format!("{{{nbt}");
                }
            }
            "O" => case.outcome = (*rest).to_owned(),
            "E" => {
                if rest.contains("Value:") {
                    case.orbs.push((*rest).to_owned());
                } else {
                    case.items.push((*rest).to_owned());
                }
            }
            "Q" => {
                let side = usize::from(rest.starts_with('B'));
                case.states[side] = (*rest).to_owned();
            }
            _ => {}
        }
    }
    cases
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

/// A field `key` of an oracle text fragment up to the next `,` or `}`.
fn field<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let rest = line.split_once(key)?.1;
    let end = rest.find([',', '}']).unwrap_or(rest.len());
    Some(rest[..end].trim_matches('"'))
}

/// The 64 sniffer breed cases: the pre-breed parents (the `P` lines' full NBT), then the
/// egg item, the experience orb and both parents' state (the `O`, `E` and `Q` lines), every
/// field but the `R` line.
#[test]
#[allow(clippy::too_many_lines, reason = "the whole breed record per case")]
fn m11d_sn_breed_fields_match_the_oracle_except_r() {
    use crate::entity::mob::breeding;
    use crate::entity::mob::tests::{canon_compound, vanilla_save};
    use crate::util::java_random::JavaRandom;

    let cases = breed_cases();
    assert_eq!(cases.len(), 64);
    for (seed, case) in &cases {
        let mut world = MemoryWorld::new();
        world.context().random = LegacyRandom::new(mix(*seed, 4));
        let mut parents = Vec::new();
        for (index, side) in [0_i64, 1].into_iter().enumerate() {
            let position = Vec3::new(
                72.5 + 2.0 * f64::from(u32::try_from(index).unwrap()),
                64.0,
                72.5,
            );
            let mut entity = spawn::create(&mut world, sniffer_type(), position);
            entity.base.yaw = 0.0;
            entity.base.old_yaw = 0.0;
            if let EntityKind::Mob(mob) = &mut entity.kind {
                mob.mob.body.head_yaw = 0.0;
                mob.mob.body.old_head_yaw = 0.0;
                mob.mob.body.body_yaw = 0.0;
                mob.mob.body.old_body_yaw = 0.0;
            }
            world.context().entity_random = JavaRandom::new(mix(*seed, side + 1));
            let mut group = SpawnGroupData::default();
            spawn::finalize_spawn(&mut world, &mut entity, SpawnReason::Breeding, &mut group);
            if let EntityKind::Mob(mob) = &mut entity.kind {
                let ageable = mob.mob.ageable.as_mut().unwrap();
                ageable.age = 0;
                ageable.in_love = 600;
            }
            let saved = canon_compound(&vanilla_save(&entity));
            assert_eq!(saved, case.parents[index], "seed {seed} P line {index}");
            parents.push(crate::entity::add_fresh_entity(&mut world, entity));
        }
        let (a, b) = (parents[0], parents[1]);
        // The breed: the same randoms reseeded, the vanilla path.
        world.context().random = LegacyRandom::new(case.seeds[2]);
        world.context().entity_random = JavaRandom::new(case.seeds[0]);
        let mut players = NoPlayers;
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id: a,
        };
        assert_eq!(
            breeding::spawn_child(&mut cx, b),
            None,
            "seed {seed}: no child"
        );
        assert!(
            case.outcome.contains("outcome=egg_item"),
            "seed {seed}: {}",
            case.outcome
        );
        assert!(case.outcome.contains("extras=experience_orb,item"));
        // Both parents aged out of love.
        for (id, state) in [(a, &case.states[0]), (b, &case.states[1])] {
            let entity = world.context_ref().entities.get(id).unwrap();
            let EntityKind::Mob(mob) = &entity.kind else {
                panic!("not a mob")
            };
            let ageable = mob.mob.ageable.unwrap();
            assert_eq!(ageable.age, 6000, "seed {seed}: {state}");
            assert_eq!(ageable.in_love, 0, "seed {seed}: {state}");
        }
        // The experience orb and the egg item, as the E lines say.
        let orb = world
            .context_ref()
            .entities
            .iter()
            .find_map(|entity| match &entity.kind {
                crate::entity::EntityKind::ExperienceOrb(orb) => Some(orb.value),
                _ => None,
            })
            .expect("an orb");
        assert_eq!(case.orbs.len(), 1);
        let oracle_value = field(&case.orbs[0], "Value:")
            .and_then(|v| v.trim_end_matches('s').parse::<i16>().ok())
            .map(i32::from)
            .expect("the orb value");
        assert_eq!(orb, oracle_value, "seed {seed}: the orb value");
        let item = world
            .context_ref()
            .entities
            .iter()
            .find_map(|entity| match &entity.kind {
                crate::entity::EntityKind::Item(item) => Some(item),
                _ => None,
            })
            .expect("an item");
        assert_eq!(case.items.len(), 1);
        let text = &case.items[0];
        assert_eq!(
            item.stack().item().name(),
            field(text, "id:").unwrap_or(""),
            "seed {seed}: the item"
        );
        assert_eq!(item.stack().count(), 1);
        assert_eq!(
            Some(item.pickup_delay),
            field(text, "PickupDelay:").and_then(|v| v.trim_end_matches('s').parse().ok()),
            "seed {seed}: the pickup delay"
        );
    }
}
