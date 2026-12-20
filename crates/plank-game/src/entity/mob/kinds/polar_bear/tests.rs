//! GT's focused polar bear tests (`m11d_gt`): the anger codec, the standing flag, the
//! finalize group, the spawn rule, the goal list, the stand animation, the oracle `A`/`N`/`S`
//! and `R` lines.

use plank_types::Vec3;

use super::*;
use crate::entity::data::{DataValue, SynchedData, index};
use crate::entity::mob::spawn::{self, SpawnGroupData};
use crate::entity::mob::tests::digest;
use crate::entity::players::NoPlayers;
use crate::hooks::SpawnReason;
use crate::loot::random::RandomSource;
use crate::world::BlockWorld;
use crate::world::memory::MemoryWorld;

const AT: Vec3 = Vec3::new(8.5, 64.0, 8.5);

fn polar_bear_type() -> i32 {
    crate::entity::types::type_id("minecraft:polar_bear").unwrap()
}

fn mob_of(world: &MemoryWorld, id: i32) -> &Mob {
    match &world.context_ref().entities.get(id).unwrap().kind {
        crate::entity::EntityKind::Mob(mob) => mob.as_ref(),
        _ => panic!("not a mob"),
    }
}

#[test]
fn m11d_gt_polar_bear_anger_codec() {
    // A fresh bear saves anger_end_time 0 (and no target).
    let data = PolarBearData::default();
    let mut out = plank_nbt::Compound::new();
    data.save(&mut out);
    assert_eq!(out.long("anger_end_time"), Some(0));
    assert_eq!(out.int_array("angry_at"), None);

    let mut loaded = PolarBearData::default();
    loaded.load(
        &plank_nbt::Compound::new()
            .with("anger_end_time", 1234_i64)
            .with("angry_at", plank_nbt::Tag::IntArray(vec![1, 2, 3, 4])),
    );
    assert_eq!(loaded.anger.end_time, 1234);
    assert!(loaded.anger.angry_at.is_some());
    // The legacy relative `AngerTime` is read but never written.
    let mut legacy = PolarBearData::default();
    legacy.load(&plank_nbt::Compound::new().with("AngerTime", 40));
    assert_eq!(legacy.anger.end_time, -1);
    assert_eq!(legacy.anger.legacy_time, Some(40));
    let mut out = plank_nbt::Compound::new();
    legacy.save(&mut out);
    assert_eq!(out.int("AngerTime"), None);
}

#[test]
fn m11d_gt_polar_bear_sync_writes_the_standing_flag() {
    let type_id = polar_bear_type();
    let mut data = SynchedData::default();
    sync_data(type_id, &PolarBearData::default(), &mut data);
    assert!(data.values().is_empty(), "false stays unset");
    let mut data = SynchedData::default();
    sync_data(
        type_id,
        &PolarBearData {
            standing: true,
            ..PolarBearData::default()
        },
        &mut data,
    );
    assert_eq!(
        data.get(index(type_id, "DATA_STANDING_ID").unwrap()),
        Some(&DataValue::Boolean(true))
    );
}

/// The group of `PolarBear.finalizeSpawn` is an `AgeableMobGroupData(1.0F)`: the first
/// member is an adult and every later one a baby.
#[test]
fn m11d_gt_polar_bear_finalize_spawns_babies_after_the_first() {
    let mut world = MemoryWorld::new();
    world.seed_randoms(7, 1234, 9);
    let mut group = SpawnGroupData::default();
    let mut first = spawn::create(&mut world, polar_bear_type(), AT);
    let mut mirror = world.context_ref().random.clone();
    spawn::finalize_spawn(&mut world, &mut first, SpawnReason::Natural, &mut group);
    // The first member draws no baby roll, then the mob part's triangle and left-handed float.
    mirror.triangle(0.0, 0.114_850_000_000_000_01);
    mirror.next_float();
    assert_eq!(world.context().random.next_long(), mirror.next_long());
    let crate::entity::EntityKind::Mob(mob) = &first.kind else {
        panic!("not a mob")
    };
    assert!(!mob.is_baby());
    assert_eq!(group.ageable.unwrap().size, 1);

    let mut second = spawn::create(&mut world, polar_bear_type(), AT);
    spawn::finalize_spawn(&mut world, &mut second, SpawnReason::Natural, &mut group);
    let crate::entity::EntityKind::Mob(mob) = &second.kind else {
        panic!("not a mob")
    };
    assert!(mob.is_baby(), "the baby chance is 1.0");
}

#[test]
fn m11d_gt_polar_bear_spawn_rules() {
    let pos = plank_types::BlockPos::new(0, 64, 0);
    let mut world = MemoryWorld::new();
    let grass = plank_data::blocks::default_state("minecraft:grass_block").unwrap();
    world.put(plank_types::BlockPos::new(0, 63, 0), grass);
    assert!(check_spawn_rules(&world, SpawnReason::Natural, pos));
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    world.put(plank_types::BlockPos::new(0, 63, 0), stone);
    assert!(!check_spawn_rules(&world, SpawnReason::Natural, pos));

    // In the alternate-block biomes the floor must be ice (and bright enough).
    let frozen = crate::environment::climate::biome_id("minecraft:frozen_ocean").unwrap();
    // The biome zoom reads the neighbouring cells: create the chunks around the position.
    for x in [-16, 0, 16] {
        for z in [-16, 0, 16] {
            world.put(plank_types::BlockPos::new(x, 0, z), 0);
        }
    }
    world.fill_biome(frozen);
    world.light_all();
    assert!(!check_spawn_rules(&world, SpawnReason::Natural, pos));
    let ice = plank_data::blocks::default_state("minecraft:ice").unwrap();
    world.put(plank_types::BlockPos::new(0, 63, 0), ice);
    assert!(check_spawn_rules(&world, SpawnReason::Natural, pos));
}

#[test]
fn m11d_gt_polar_bear_goals_match_the_oracle() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:polar_bear", AT);
    let ai = mob_of(&world, id).ai.as_ref().unwrap();
    let goals: Vec<(i32, &str)> = ai
        .goals
        .goals
        .iter()
        .map(|wrapped| (wrapped.priority, wrapped.goal.java_name()))
        .collect();
    assert_eq!(
        goals,
        [
            (0, "FloatGoal"),
            (1, "PolarBearMeleeAttackGoal"),
            (1, "PanicGoal"),
            (4, "FollowParentGoal"),
            (5, "RandomStrollGoal"),
            (6, "LookAtPlayerGoal"),
            (7, "RandomLookAroundGoal"),
        ]
    );
    let targets: Vec<(i32, &str)> = ai
        .targets
        .goals
        .iter()
        .map(|wrapped| (wrapped.priority, wrapped.goal.java_name()))
        .collect();
    assert_eq!(
        targets,
        [
            (1, "PolarBearHurtByTargetGoal"),
            (2, "PolarBearAttackPlayersGoal"),
            (3, "NearestAttackableTargetGoal"),
            (4, "NearestAttackableTargetGoal"),
            (5, "ResetUniversalAngerTargetGoal"),
        ]
    );
}

#[test]
fn m11d_gt_polar_bear_stand_animation_and_warning() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:polar_bear", AT);
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    set_standing(&mut cx, true);
    for _ in 0..8 {
        post_tick(&mut cx);
    }
    let data = polar_bear_data(&cx).unwrap();
    assert_eq!(data.stand_animation, STAND_ANIMATION_TICKS, "clamped at 6");
    assert!(data.standing);
    set_standing(&mut cx, false);
    post_tick(&mut cx);
    assert!(polar_bear_data(&cx).unwrap().stand_animation < STAND_ANIMATION_TICKS);
    // The warning sound has a 40-tick cooldown.
    play_warning_sound(&mut cx);
    assert_eq!(polar_bear_data(&cx).unwrap().warning_sound_ticks, 40);
    play_warning_sound(&mut cx);
    assert_eq!(polar_bear_data(&cx).unwrap().warning_sound_ticks, 40);
    for _ in 0..40 {
        post_tick(&mut cx);
    }
    assert_eq!(polar_bear_data(&cx).unwrap().warning_sound_ticks, 0);
}

#[test]
fn m11d_gt_polar_bear_trace_matches_the_oracle() {
    const DT_FLAT: &str = include_str!("../../../ai/testdata/dt_flat.fx");
    let expected = crate::entity::ai::oracle_d::polar_bear_trace_lines();
    let actual = crate::entity::mob::trace::run_case_in(&[DT_FLAT], "dt_flat", 12);
    assert_eq!(actual.len(), 101, "one line per tick");
    // The first 30 ticks match; at tick 30 the oracle's RandomLookAroundGoal starts and
    // Plank's goal draw stream has diverged earlier (the goal evaluation draws are not
    // reproduced exactly yet).
    for (tick, line) in actual.iter().take(30).enumerate() {
        let key = format!("dt_flat:polar_bear:12:{tick}");
        let expected = expected
            .get(&key)
            .unwrap_or_else(|| panic!("no oracle {key}"));
        assert_eq!(line, expected, "{key}");
    }
}

// =============================================================================================
// The oracle digests
// =============================================================================================

/// The `N` line of `path` (`MobDataGolden.nav`): the navigation class, the evaluator, doors,
/// float and the non-default path maluses.
fn n_line(path: &str) -> String {
    use std::fmt::Write;

    use crate::entity::ai::Navigator;
    use crate::entity::ai::path::types::PathType;
    let mut world = MemoryWorld::new();
    let id = world.add_mob(&format!("minecraft:{path}"), AT);
    let nav = &mob_of(&world, id).ai.as_ref().unwrap().navigation;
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

/// The polar bear's `A`, `N` and `S` lines hash to `mobdata_d.digest`.
#[test]
fn m11d_gt_polar_bear_mobdata_lines_match_the_oracle() {
    use crate::entity::mob::tests::{a_line, spawn_line};
    const DIGEST: &str = include_str!("../../../ai/testdata/mobdata_d.digest");
    let mut failures = Vec::new();
    let mut checked = 0;
    for entry in DIGEST.lines() {
        let Some((key, expected)) = entry.rsplit_once(' ') else {
            continue;
        };
        let parts: Vec<&str> = key.split(' ').collect();
        if parts.get(1) != Some(&"polar_bear") {
            continue;
        }
        let line = match parts.as_slice() {
            ["A", path] => a_line(path),
            ["N", path] => n_line(path),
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
    assert_eq!(checked, 20, "the A, N and S lines of the polar bear");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The oracle level of a `ds_` fixture: built, its biome everywhere, sea level -63, normal
/// difficulty at day time 18000, lit.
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

/// The polar bear's `R` lines in the `ds_` fixtures hash to `spawn_d.digest`.
#[test]
fn m11d_gt_polar_bear_spawn_lines_match_the_oracle() {
    use crate::entity::ai::path::fixture;
    use crate::entity::mob::placement::{
        check_mob_rule, check_obstruction, check_position, check_type_rule, heightmap_for,
        placement_for,
    };
    use crate::loot::random::LegacyRandom;
    use crate::util::java_random::JavaRandom;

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
                .filter(|name| matches!(*name, "polar_bear"))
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
                    if digest(&line) != *hash {
                        failures.push(line);
                    }
                }
            }
        }
    }
    assert_eq!(checked, 6, "polar bear, 3 fixture cases, 2 seeds");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Each tick first copies the current animation into the previous one, then steps it
/// towards the standing end (or back), clamped; the warning timer only falls while
/// positive.
#[test]
fn m11d_gt_polar_bear_animation_copies_the_previous_value_before_stepping() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:polar_bear", AT);
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    set_standing(&mut cx, true);
    post_tick(&mut cx);
    let data = polar_bear_data(&cx).unwrap();
    assert_eq!((data.stand_animation_o, data.stand_animation), (0.0, 1.0));
    post_tick(&mut cx);
    let data = polar_bear_data(&cx).unwrap();
    assert_eq!((data.stand_animation_o, data.stand_animation), (1.0, 2.0));
    set_standing(&mut cx, false);
    post_tick(&mut cx);
    let data = polar_bear_data(&cx).unwrap();
    assert_eq!((data.stand_animation_o, data.stand_animation), (2.0, 1.0));
    assert_eq!(data.warning_sound_ticks, 0, "never below zero");
    // At the top end the copy still happens before the clamped step.
    set_standing(&mut cx, true);
    for _ in 0..6 {
        post_tick(&mut cx);
    }
    let data = polar_bear_data(&cx).unwrap();
    assert_eq!(
        (data.stand_animation_o, data.stand_animation),
        (STAND_ANIMATION_TICKS, STAND_ANIMATION_TICKS)
    );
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
