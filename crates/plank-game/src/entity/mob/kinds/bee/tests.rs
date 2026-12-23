//! BE's bee tests: the record codec, the synched flags, the goal set and the `mobdata_d`
//! lines.

#![allow(clippy::unwrap_used, reason = "test data")]

use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};

use super::*;
use crate::entity::EntityKind;
use crate::entity::ai::test_support::Harness;
use crate::entity::data::{DataValue, index};
use crate::entity::mob::tests::{a_line, digest, spawn_line};
use crate::hooks::SpawnReason;
use crate::loot::random::RandomSource;
use crate::world::BlockWorld;

/// The committed M11d mob data digest.
const MOBDATA_D: &str = include_str!("../../../ai/testdata/mobdata_d.digest");

fn harness() -> Harness {
    Harness::new("minecraft:bee", Vec3::new(0.5, 64.0, 0.5))
}

#[test]
fn m11d_be_nbt_round_trips_the_vanilla_keys() {
    let nbt = Compound::new()
        .with("hive_pos", Tag::IntArray(vec![1, 2, 3]))
        .with("flower_pos", Tag::IntArray(vec![-1, 64, 7]))
        .with("HasNectar", true)
        .with("HasStung", true)
        .with("TicksSincePollination", 12)
        .with("CannotEnterHiveTicks", 34)
        .with("CropsGrownSincePollination", 5)
        .with("anger_end_time", Tag::Long(99));
    let mut data = BeeData::default();
    data.load(&nbt);
    assert_eq!(data.hive_pos, Some(BlockPos::new(1, 2, 3)));
    assert_eq!(data.flower_pos, Some(BlockPos::new(-1, 64, 7)));
    assert!(data.has_nectar);
    assert!(data.has_stung);
    assert_eq!(data.ticks_without_nectar_since_exiting_hive, 12);
    assert_eq!(data.stay_out_of_hive_countdown, 34);
    assert_eq!(data.crops_grown_since_pollination, 5);
    assert_eq!(data.anger.end_time, 99);
    let mut out = Compound::new();
    data.save(&mut out);
    assert_eq!(out, nbt);
}

#[test]
fn m11d_be_nbt_defaults() {
    let mut data = BeeData::default();
    data.load(&Compound::new());
    assert_eq!(data.hive_pos, None);
    assert_eq!(data.flower_pos, None);
    assert!(!data.has_nectar);
    assert!(!data.has_stung);
    let mut out = Compound::new();
    data.save(&mut out);
    assert_eq!(
        out.get("hive_pos"),
        None,
        "an unset position is not written"
    );
    assert_eq!(out.boolean("HasNectar"), Some(false));
    assert_eq!(out.boolean("HasStung"), Some(false));
    assert_eq!(out.int("TicksSincePollination"), Some(0));
    assert_eq!(out.int("CannotEnterHiveTicks"), Some(0));
    assert_eq!(out.int("CropsGrownSincePollination"), Some(0));
}

/// `setHasNectar(true)` resets the no-nectar counter, as vanilla's flag setter does.
#[test]
fn m11d_be_nectar_resets_the_counter() {
    let mut data = BeeData {
        ticks_without_nectar_since_exiting_hive: 50,
        ..BeeData::default()
    };
    data.set_has_nectar(true);
    assert_eq!(data.ticks_without_nectar_since_exiting_hive, 0);
    data.ticks_without_nectar_since_exiting_hive = 50;
    data.drop_off_nectar();
    assert_eq!(data.ticks_without_nectar_since_exiting_hive, 50);
    assert_eq!(data.crops_grown_since_pollination, 0);
    assert!(!data.has_nectar);
}

#[test]
fn m11d_be_syncs_its_metadata() {
    let h = harness();
    let type_id = h
        .world
        .context_ref()
        .entities
        .get(h.id)
        .unwrap()
        .base
        .type_id;
    let mut data = BeeData::default();
    let mut synched = crate::entity::data::SynchedData::default();
    sync_data(type_id, &data, &mut synched);
    for name in ["DATA_FLAGS_ID", "DATA_ANGER_END_TIME"] {
        assert_eq!(synched.get(index(type_id, name).unwrap()), None, "{name}");
    }
    data.rolling = true;
    data.has_stung = true;
    data.has_nectar = true;
    data.anger.end_time = 0x0102_0304_0506_0708;
    sync_data(type_id, &data, &mut synched);
    assert_eq!(
        synched.get(index(type_id, "DATA_FLAGS_ID").unwrap()),
        Some(&DataValue::Byte(2 | 4 | 8))
    );
    assert_eq!(
        synched.get(index(type_id, "DATA_ANGER_END_TIME").unwrap()),
        Some(&DataValue::Encoded(
            0x0102_0304_0506_0708_i64.to_be_bytes().to_vec()
        ))
    );
}

/// The goal set in selector order is the one the trace oracle lists.
#[test]
fn m11d_be_goal_set_matches_the_trace_oracle() {
    let h = harness();
    let entity = h.world.context_ref().entities.get(h.id).unwrap();
    let crate::entity::EntityKind::Mob(mob) = &entity.kind else {
        panic!("not a mob");
    };
    let ai = mob.ai.as_deref().unwrap();
    let names = |selector: &crate::entity::ai::goal::selector::GoalSelector| {
        selector
            .goals
            .iter()
            .map(|wrapped| format!("{}:{}", wrapped.priority, wrapped.goal.java_name()))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        names(&ai.goals),
        [
            "0:BeeAttackGoal",
            "1:BeeEnterHiveGoal",
            "2:BreedGoal",
            "3:TemptGoal",
            "3:ValidateHiveGoal",
            "3:ValidateFlowerGoal",
            "4:BeePollinateGoal",
            "5:FollowParentGoal",
            "5:BeeLocateHiveGoal",
            "5:BeeGoToHiveGoal",
            "6:BeeGoToKnownFlowerGoal",
            "7:BeeGrowCropGoal",
            "8:BeeWanderGoal",
            "9:FloatGoal",
        ]
    );
    assert_eq!(
        names(&ai.targets),
        [
            "1:BeeHurtByOtherGoal",
            "2:BeeBecomeAngryTargetGoal",
            "3:ResetUniversalAngerTargetGoal",
        ]
    );
}

/// The bee's `A` and `S` lines hash to `mobdata_d.digest`.
#[test]
fn m11d_be_mobdata_lines_match_the_oracle() {
    let mut failures = Vec::new();
    let mut checked = 0;
    for entry in MOBDATA_D.lines() {
        let Some((key, expected)) = entry.rsplit_once(' ') else {
            continue;
        };
        let parts: Vec<&str> = key.split(' ').collect();
        if parts.get(1) != Some(&"bee") {
            continue;
        }
        let line = match parts.as_slice() {
            ["A", path] => a_line(path),
            [tag @ ("S" | "P"), path, difficulty, seed] => {
                let level = match *difficulty {
                    "easy" => 1,
                    "normal" => 2,
                    _ => 3,
                };
                spawn_line(
                    tag,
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
    assert!(checked >= 19, "the A and S lines ({checked})");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The bee `canuse` case's `U` lines, hashed like the trace digest: every goal of both
/// selectors, the mob random reset to the case seed before each `canUse`, the next int
/// printed.
#[test]
fn m11d_be_canuse_lines_match_the_oracle() {
    const DT_BRAIN: &str = include_str!("../../../ai/testdata/d_brain.fx");
    let expected = crate::entity::ai::oracle_d::trace_digest();
    let actual = canuse_lines(DT_BRAIN, "dt_brain", 4);
    let mut matched = 0;
    let mut failures = Vec::new();
    for line in &actual {
        let fields: Vec<&str> = line.splitn(7, ' ').collect();
        let ["U", fx, mob, case, label, priority, rest] = fields.as_slice() else {
            continue;
        };
        let goal = rest.split(' ').next().unwrap_or("");
        let priority = priority.strip_prefix("p=").unwrap_or(priority);
        let key = format!("{fx}:{mob}:{case}:U:{label}:{priority}:{goal}#1");
        match expected.get(&key) {
            Some(want) if *want == digest(line) => matched += 1,
            Some(want) => failures.push(format!(
                "{key}\n  plank:  {line} ({})\n  oracle: {want}",
                digest(line)
            )),
            None => failures.push(format!("{key}\n  plank:  {line}\n  oracle: (missing key)")),
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} U lines differ:\n{}",
        failures.len(),
        actual.len(),
        failures.join("\n")
    );
    assert!(matched >= 17, "matched {matched} U lines");
}

/// The `U` lines of the `canuse` case `idx` of fixture `fx`, in the oracle's order (both
/// selectors, priorities ascending within each).
#[allow(
    clippy::too_many_lines,
    reason = "the fixture replay and the U-line formatting"
)]
fn canuse_lines(script: &str, fx: &str, idx: usize) -> Vec<String> {
    use crate::entity::ai::path::fixture::{self, Bench, ORIGIN};
    use crate::entity::players::NoPlayers;

    // Build the fixture (the oracle's work area) with the shared level accounting.
    let mut bench = Bench::new();
    let mut world = None;
    let mut elapsed = 0_i64;
    let mut created = 0_u32;
    for fixture in fixture::parse(script) {
        bench.build(&fixture);
        if fixture.name == fx {
            let cases = fixture
                .cases
                .iter()
                .filter(|c| c[1] == "trace" || c[1] == "canuse");
            for case in cases.take(idx) {
                let options = fixture::options(case, 4);
                if case[1] == "trace" {
                    elapsed += options
                        .get("ticks")
                        .map_or(60, |t| t.parse::<i64>().unwrap());
                }
                created += 1 + u32::from(options.contains_key("target"));
            }
            world = Some(std::mem::take(&mut bench.world));
            break;
        }
        for case in fixture
            .cases
            .iter()
            .filter(|c| c[1] == "trace" || c[1] == "canuse")
        {
            let options = fixture::options(case, 4);
            if case[1] == "trace" {
                elapsed += options
                    .get("ticks")
                    .map_or(60, |t| t.parse::<i64>().unwrap());
            }
            created += 1 + u32::from(options.contains_key("target"));
        }
    }
    let mut world = world.expect("the fixture");
    world.set_game_time(11 + elapsed);
    for _ in 0..created {
        world.context_ref().entity_ids.next();
    }
    let fixture = fixture::parse(script)
        .into_iter()
        .find(|f| f.name == fx)
        .unwrap();
    let case = fixture
        .cases
        .iter()
        .filter(|c| c[1] == "trace" || c[1] == "canuse")
        .nth(idx)
        .unwrap();
    let options = fixture::options(case, 4);
    let seed: i64 = options.get("seed").map_or(0, |s| s.parse().unwrap());
    world.context().environment.difficulty = 2;
    world.context().environment.day_time = 18_000;
    world.context().environment.sky_darken = 11;
    let (x, y, z) = fixture::ints(&case[3]);
    let pos = Vec3::new(
        f64::from(ORIGIN.x + x) + 0.5,
        f64::from(ORIGIN.y + y),
        f64::from(ORIGIN.z + z) + 0.5,
    );
    let type_id = crate::entity::types::type_id("minecraft:bee").unwrap();
    let mut entity = crate::entity::mob::spawn::create(&mut world, type_id, pos);
    entity.base.yaw = 0.0;
    entity.base.old_yaw = 0.0;
    if let EntityKind::Mob(mob) = &mut entity.kind {
        mob.mob.body.head_yaw = 0.0;
        mob.mob.body.old_head_yaw = 0.0;
        mob.mob.body.body_yaw = 0.0;
        mob.mob.body.old_body_yaw = 0.0;
        mob.mob.persistence_required = true;
    }
    crate::entity::mob::spawn::sync_data(&mut entity);
    let bee = crate::entity::add_fresh_entity(&mut world, entity);
    crate::entity::mob::spawn::on_added(&mut world, bee);
    let mut players = NoPlayers;
    let mut lines = Vec::new();
    let mut ai = world
        .context()
        .entities
        .get_mut(bee)
        .and_then(|e| match &mut e.kind {
            EntityKind::Mob(mob) => mob.ai.take(),
            _ => None,
        })
        .unwrap_or_default();
    {
        let (goals, targets, _brain, parts) = ai.split();
        for (label, selector) in [("goal", goals), ("target", targets)] {
            for wrapped in &mut selector.goals {
                world.context().entity_random.set_seed(seed);
                let mut mob_cx = crate::entity::mob::MobCtx {
                    world: &mut world,
                    players: &mut players,
                    id: bee,
                };
                let mut ai_cx = crate::entity::ai::AiCx {
                    mob: &mut mob_cx,
                    nav: &mut *parts.navigation,
                    moves: &mut *parts.moves,
                    look: &mut *parts.look,
                    jump: &mut *parts.jump,
                    sensing: &mut *parts.sensing,
                };
                let can = wrapped.goal.can_use(&mut ai_cx);
                let next = ai_cx.mob.world.context().entity_random.next_int_unbounded();
                lines.push(format!(
                    "U {fx} bee {idx} {label} p={} {} flags={} canUse={} next={:x}",
                    wrapped.priority,
                    wrapped.goal.java_name(),
                    flags_text(wrapped.goal.flags()),
                    can,
                    next
                ));
            }
        }
    }
    if let EntityKind::Mob(mob) = &mut world.context().entities.get_mut(bee).unwrap().kind {
        mob.ai = Some(ai);
    }
    lines
}

/// The oracle's `[MOVE, LOOK]` flag text.
fn flags_text(flags: crate::entity::ai::goal::Flags) -> String {
    use crate::entity::ai::goal::{JUMP, LOOK, MOVE, TARGET};
    let mut names = Vec::new();
    if flags & MOVE != 0 {
        names.push("MOVE");
    }
    if flags & LOOK != 0 {
        names.push("LOOK");
    }
    if flags & JUMP != 0 {
        names.push("JUMP");
    }
    if flags & TARGET != 0 {
        names.push("TARGET");
    }
    format!("[{}]", names.join(", "))
}

// =============================================================================================
// The spawn_d R lines
// =============================================================================================

/// The `ds_` fixtures of the M11d spawn oracle.
const SPAWN_D_SCRIPT: &str = include_str!("../../../ai/testdata/d_spawn.fx");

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
/// level's sea level -63, normal difficulty at day time 18000, lit by the light engine.
fn spawn_world(f: &crate::entity::ai::path::fixture::Fixture) -> crate::world::memory::MemoryWorld {
    use crate::entity::ai::path::fixture;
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
    let _ = fixture::ORIGIN;
    world
}

/// The `R` line of `name` at fixture cell `cell` with `seed` (`SpawnGolden`'s placement case).
fn r_line(
    world: &mut crate::world::memory::MemoryWorld,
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

/// The bee's `R` placement lines in every `ds_` fixture hash to `spawn_d.digest` (the
/// placement gate, the type rule with its `L` draws, the mob rule and the obstruction).
#[test]
fn m11d_be_spawn_placement_lines_match_the_oracle() {
    use crate::entity::ai::path::fixture;
    let expected = crate::entity::ai::oracle_d::spawn_digest();
    let mut failures = Vec::new();
    let mut checked = 0;
    for f in fixture::parse(SPAWN_D_SCRIPT)
        .iter()
        .filter(|f| f.name.starts_with("ds_"))
    {
        let mut world = spawn_world(f);
        let cases = f.cases.iter().filter(|c| c[1] == "placement");
        for (idx, case) in cases.enumerate() {
            let cell = fixture::ints(&case[2]);
            let options = fixture::options(case, 3);
            if !options["types"].split(',').any(|name| name == "bee") {
                continue;
            }
            for seed in options["seeds"].split(',') {
                let seed: i64 = seed.parse().unwrap();
                let line = r_line(&mut world, (&f.name, idx), "bee", seed, cell);
                let key = line.split(' ').take(5).collect::<Vec<_>>().join(" ");
                checked += 1;
                if expected.get(&key) != Some(&digest(&line)) {
                    failures.push(format!("{key}\n  {line}"));
                }
            }
        }
    }
    // The committed fixture script holds three of the ds_ fixtures: six lines.
    assert!(checked >= 6, "{checked} lines checked");
    assert!(
        failures.is_empty(),
        "{} differ:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// A bee beside a nest and a flower field fills the nest: the hive entry, the stay and the
/// honey increment on release work end to end.
#[test]
fn m11d_be_a_bee_fills_its_nest() {
    use crate::world::flags::UpdateFlags;
    use crate::world::memory::MemoryWorld;

    let mut world = MemoryWorld::new();
    let grass = plank_data::blocks::default_state("minecraft:grass_block").unwrap();
    let flower = plank_data::blocks::default_state("minecraft:oxeye_daisy").unwrap();
    for x in -6..=6 {
        for z in -6..=6 {
            world.put(BlockPos::new(x, 63, z), grass);
        }
    }
    for x in -4..=4 {
        for z in 3..=6 {
            world.put(BlockPos::new(x, 64, z), flower);
        }
    }
    let nest_pos = BlockPos::new(0, 64, 0);
    let nest = plank_data::blocks::block("minecraft:bee_nest")
        .unwrap()
        .state_with(&[("facing", "north"), ("honey_level", "0")])
        .unwrap();
    world.set_block_default(nest_pos, nest, UpdateFlags::ALL);
    world.context().environment.day_time = 6000;
    world.seed_randoms(5, 5, 5);
    let bee = world.add_mob("minecraft:bee", Vec3::new(0.5, 64.0, 2.5));
    if let EntityKind::Mob(mob) = &mut world.context().entities.get_mut(bee).unwrap().kind
        && let crate::entity::mob::species::Species::Bee(data) = &mut mob.species
    {
        data.hive_pos = Some(nest_pos);
    }
    crate::entity::mob::spawn::on_added(&mut world, bee);
    let mut honey = 0;
    for _ in 0..4500 {
        world.step(1);
        honey = crate::blocks::families::state::get_int(world.state(nest_pos), "honey_level")
            .unwrap_or(0);
        if honey > 0 {
            break;
        }
    }
    let stored = world.block_entity(nest_pos).map_or(0, |entity| {
        crate::block_entity::beehive::BeehiveLive::decode(&entity.nbt)
            .stored
            .len()
    });
    let state = world
        .context_ref()
        .entities
        .get(bee)
        .and_then(|entity| match &entity.kind {
            EntityKind::Mob(mob) => match &mob.species {
                crate::entity::mob::species::Species::Bee(data) => Some(data.clone()),
                _ => None,
            },
            _ => None,
        });
    assert!(
        honey > 0,
        "the bee never delivered nectar (honey {honey}, stored {stored}, bee {state:?})"
    );
}

/// The bee's flying navigation reaches a flower beside it: `findNearbyFlower` only takes a
/// flower whose `createPath(flower, 1)` can reach.
#[test]
fn m11d_be_navigation_reaches_a_flower() {
    use crate::entity::ai::Navigator;

    let mut h = harness();
    let grass = plank_data::blocks::default_state("minecraft:grass_block").unwrap();
    let flower = plank_data::blocks::default_state("minecraft:oxeye_daisy").unwrap();
    for x in 0..=4 {
        h.world.put(BlockPos::new(x, 63, 0), grass);
    }
    h.world.put(BlockPos::new(3, 64, 0), flower);
    let type_id = crate::entity::types::type_id("minecraft:bee").unwrap();
    let mut nav = crate::entity::ai::navigation::PathNavigation::for_type(type_id, 16.0);
    let path = h.mob(|cx| nav.create_path_to_pos(cx, BlockPos::new(3, 64, 0), 1));
    let reached = path.as_ref().is_some_and(|path| path.reached);
    assert!(reached, "the flower path must reach: {path:?}");
}

/// One grow-crop tick with the one-in-fifteen roll at zero (seed 0 draws 0 first), so both
/// blocks below are tried.
fn grow_crop_tick(h: &mut Harness) {
    h.world.context().entity_random = crate::util::java_random::JavaRandom::new(0);
    let mut goal = goals::GrowCropGoal;
    h.run(|cx| goal.tick(cx));
}

/// The bee's grown-crop counter.
fn crops_grown(h: &Harness) -> i32 {
    h.world
        .context_ref()
        .entities
        .get(h.id)
        .and_then(|entity| match &entity.kind {
            EntityKind::Mob(mob) => match &mob.species {
                crate::entity::mob::species::Species::Bee(data) => {
                    Some(data.crops_grown_since_pollination)
                }
                _ => None,
            },
            _ => None,
        })
        .unwrap_or(0)
}

/// `BeeGrowCropGoal` checks the `#bee_growables` tag and the block's class: pitcher crops are
/// tagged but are double plants (not `CropBlock`), so the bee leaves both halves alone
/// (vanilla `Bee.java` `BeeGrowCropGoal.tick`; `PitcherCropBlock`).
#[test]
fn m11d_be_grow_crop_skips_pitcher_crops() {
    use crate::redstone::interact::testing::sw;

    let mut h = harness();
    let lower = BlockPos::new(0, 62, 0);
    let upper = BlockPos::new(0, 63, 0);
    let young = |half: &str| sw("pitcher_crop", &[("half", half), ("age", "2")]);
    h.world.put(lower, young("lower"));
    h.world.put(upper, young("upper"));
    grow_crop_tick(&mut h);
    assert_eq!(h.world.state(lower), young("lower"), "the lower half");
    assert_eq!(h.world.state(upper), young("upper"), "the upper half");
    assert_eq!(crops_grown(&h), 0, "no growth is counted");
}

/// `CropBlock.getStateForAge` on a torchflower crop: its last step (age 1 to 2) is the
/// torchflower block itself (TorchflowerCropBlock.getStateForAge; the bee grows a crop
/// through the same conversion).
#[test]
fn m11d_be_grow_crop_completes_torchflower() {
    use crate::redstone::interact::testing::sw;

    let mut h = harness();
    let pos = BlockPos::new(0, 63, 0);
    h.world.put(pos, sw("torchflower_crop", &[("age", "1")]));
    grow_crop_tick(&mut h);
    assert_eq!(
        h.world.state(pos),
        plank_data::blocks::default_state("minecraft:torchflower").unwrap()
    );
    assert_eq!(crops_grown(&h), 1, "the growth is counted");
}

/// The bee bone-meals cave vines (head or body) through the block's own `performBonemeal`:
/// a berryless body gets berries (CaveVinesPlantBlock.performBonemeal), with the level event
/// and the counter.
#[test]
fn m11d_be_grow_crop_adds_glow_berries() {
    use crate::redstone::interact::testing::sw;

    let mut h = harness();
    let pos = BlockPos::new(0, 63, 0);
    h.world
        .put(pos, sw("cave_vines_plant", &[("berries", "false")]));
    grow_crop_tick(&mut h);
    assert_eq!(
        h.world.state(pos),
        sw("cave_vines_plant", &[("berries", "true")])
    );
    assert_eq!(crops_grown(&h), 1, "the growth is counted");
    assert!(
        h.world
            .context_ref()
            .events
            .events()
            .iter()
            .any(|event| matches!(
                event,
                crate::world::events::WorldEvent::LevelEvent { event: 2011, .. }
            )),
        "the grow particle level event"
    );
}

/// The path requests the navigator recorded so far.
fn path_requests(h: &Harness) -> usize {
    h.nav
        .requests
        .iter()
        .filter(|request| {
            matches!(
                request,
                crate::entity::ai::NavRequest::CreatePathToPos { .. }
            )
        })
        .count()
}

/// One pollinate search at game time `at` with the locate wait cleared first.
fn pollinate_search(h: &mut Harness, goal: &mut goals::PollinateGoal, at: i64) -> bool {
    h.world.set_game_time(at);
    h.mob(|cx| {
        set_bee_fields(cx, |data| {
            data.remaining_cooldown_before_locating_new_flower = 0;
        });
    });
    h.run(|cx| goal.can_use(cx))
}

/// `BeePollinateGoal.findNearbyFlower` remembers an unreachable flower for 600 ticks: a
/// retry is skipped inside that window, happens at its expiry, and a later search that does
/// not meet the flower drops the entry (the official code replaces the cache each search).
#[test]
fn m11d_be_unreachable_flower_is_cached_for_six_hundred_ticks() {
    let mut h = harness();
    let flower = BlockPos::new(1, 64, 0);
    let daisy = plank_data::blocks::default_state("minecraft:oxeye_daisy").unwrap();
    let air = plank_data::blocks::default_state("minecraft:air").unwrap();
    h.world.put(flower, daisy);
    let mut goal = goals::PollinateGoal::default();
    assert!(
        !pollinate_search(&mut h, &mut goal, 100),
        "no path reaches the flower"
    );
    assert_eq!(path_requests(&h), 1, "the first search tries the flower");
    assert!(!pollinate_search(&mut h, &mut goal, 699));
    assert_eq!(
        path_requests(&h),
        1,
        "inside 600 ticks the flower is not retried"
    );
    assert!(!pollinate_search(&mut h, &mut goal, 700));
    assert_eq!(
        path_requests(&h),
        2,
        "at 600 ticks the memory expired and it is retried"
    );
    h.world.put(flower, air);
    assert!(
        !pollinate_search(&mut h, &mut goal, 701),
        "no flower is left"
    );
    h.world.put(flower, daisy);
    assert!(!pollinate_search(&mut h, &mut goal, 702));
    assert_eq!(
        path_requests(&h),
        3,
        "the search without the flower dropped its entry"
    );
}

/// `findNearbyFlower` scans the whole box around the bee (each axis within five), not only
/// the blocks within a Manhattan distance of five: a flower at (5, 5, 0) is found.
#[test]
fn m11d_be_flower_search_scans_the_whole_box() {
    let mut h = harness();
    let daisy = plank_data::blocks::default_state("minecraft:oxeye_daisy").unwrap();
    let flower = BlockPos::new(5, 69, 0);
    h.world.put(flower, daisy);
    h.nav.path = Some(crate::entity::ai::path::path::Path::new(
        Vec::new(),
        flower,
        true,
    ));
    let mut goal = goals::PollinateGoal::default();
    assert!(
        pollinate_search(&mut h, &mut goal, 100),
        "a flower at Manhattan distance 10 is inside the scanned box"
    );
    let saved = h.mob(|cx| bee_data(cx).expect("the bee").flower_pos);
    assert_eq!(saved, Some(flower));
}

/// The box is visited in the official order (Manhattan depth, then x, then y, the positive z
/// before the negative), not by nearest Euclidean distance: (0, 0, 2) comes before (1, 1, 0).
#[test]
fn m11d_be_flower_search_follows_the_manhattan_order() {
    let mut h = harness();
    let daisy = plank_data::blocks::default_state("minecraft:oxeye_daisy").unwrap();
    let first = BlockPos::new(0, 64, 2);
    let nearer = BlockPos::new(1, 65, 0);
    h.world.put(first, daisy);
    h.world.put(nearer, daisy);
    h.nav.path = Some(crate::entity::ai::path::path::Path::new(
        Vec::new(),
        first,
        true,
    ));
    let mut goal = goals::PollinateGoal::default();
    assert!(pollinate_search(&mut h, &mut goal, 100));
    let saved = h.mob(|cx| bee_data(cx).expect("the bee").flower_pos);
    assert_eq!(
        saved,
        Some(first),
        "the official scan order, not the nearest flower"
    );
}

/// `Bee.getWalkTargetValue`: an air block is worth 10 whatever the light, any other block 0
/// (it overrides the animal's grass-and-light value).
#[test]
fn m11d_be_walk_target_prefers_air() {
    let mut h = harness();
    let air = BlockPos::new(1, 64, 1);
    assert_eq!(h.mob(|cx| walk_target_value(cx, air)), Some(10.0));
    // A block in the same level (the harness mob's floor is not there, so place one).
    let solid = BlockPos::new(2, 63, 1);
    h.world.put(
        solid,
        plank_data::blocks::default_state("minecraft:stone").unwrap(),
    );
    assert_eq!(h.mob(|cx| walk_target_value(cx, solid)), Some(0.0));
}

/// `Bee.createNavigation` is a `FlyingPathNavigation` (the fly evaluator), not the ground one.
#[test]
fn m11d_be_navigation_is_flying() {
    let type_id = crate::entity::types::type_id("minecraft:bee").unwrap();
    let nav = crate::entity::ai::navigation::PathNavigation::for_type(type_id, 16.0);
    assert_eq!(nav.evaluator_name(), "FlyNodeEvaluator");
}

/// `Bee.omnidirectionalAirMover` is true (its vertical air friction is the horizontal one);
/// another animal keeps the default.
#[test]
fn m11d_be_is_an_omnidirectional_air_mover() {
    assert!(Species::Bee(BeeData::default()).is_omnidirectional_air_mover());
    let cow = crate::entity::types::type_id("minecraft:cow").unwrap();
    assert!(!Species::for_type(cow).is_omnidirectional_air_mover());
}

/// The flying move control: a wanted position turns the bee, sets its flying speed and
/// vertical input, consumes the operation and keeps gravity off; a wait clears the inputs.
#[test]
fn m11d_be_flying_move_control() {
    use crate::entity::ai::control::MoveOperation;
    use crate::entity::players::NoPlayers;

    let mut h = harness();
    h.moves.set_wanted_position(3.0, 70.0, 0.5, 2.0);
    let mut players = NoPlayers;
    let mut cx = crate::entity::mob::MobCtx {
        world: &mut h.world,
        players: &mut players,
        id: h.id,
    };
    let ran = move_control_tick(&mut cx, &mut h.moves, &mut h.jump, false);
    assert!(ran);
    assert_eq!(
        h.moves.operation,
        MoveOperation::Wait,
        "the operation is consumed"
    );
    assert!(cx.base().no_gravity, "a moving flying mob has no gravity");
    let body = cx.mob_mut().mob.body;
    assert!(body.speed > 0.0, "the flying speed drives it");
    assert!(body.zza > 0.0, "Mob.setSpeed also sets the forward impulse");
    assert!(body.yya > 0.0, "the target above pulls it up");
    assert!(cx.base().yaw != 0.0, "it turns toward the target");
    // Waiting: the inputs are cleared, the gravity untouched.
    let ran = move_control_tick(&mut cx, &mut h.moves, &mut h.jump, false);
    assert!(ran);
    assert_eq!(cx.mob().mob.body.yya, 0.0);
    assert_eq!(cx.mob().mob.body.zza, 0.0);
}

/// On the ground the pace comes from the walking attribute and a target below takes the
/// negative vertical input; a target at the bee's own position consumes the operation,
/// sets flight gravity and clears the inputs without touching pace or yaw; the idle tick
/// afterwards leaves gravity as it is.
#[test]
#[allow(
    clippy::cast_possible_truncation,
    reason = "expected pace narrows the same way"
)]
fn m11d_be_flying_move_control_ground_pace_tiny_and_idle_gravity() {
    use crate::entity::ai::control::{JumpControl, MoveControl};

    let mut h = harness();
    let walk = h.mob(|cx| cx.attribute("minecraft:movement_speed"));
    h.mob(|cx| {
        cx.base_mut().on_ground = true;
    });
    let mut moves = MoveControl::default();
    let mut jump = JumpControl::default();
    moves.set_wanted_position(0.5, 60.0, 0.5, 2.0);
    let ran = h.mob(|cx| move_control_tick(cx, &mut moves, &mut jump, false));
    assert!(ran);
    let pace = (2.0 * walk) as f32;
    let body = h.mob(|cx| cx.mob().mob.body);
    assert_eq!(
        body.speed.to_bits(),
        pace.to_bits(),
        "the ground pace drives it"
    );
    assert_eq!(body.zza.to_bits(), pace.to_bits());
    assert_eq!(
        body.yya.to_bits(),
        (-pace).to_bits(),
        "below takes the negative input"
    );
    h.mob(|cx| {
        cx.base_mut().yaw = 12.0;
        cx.base_mut().no_gravity = false;
        let body = &mut cx.mob_mut().mob.body;
        body.speed = 0.77;
        body.zza = 0.55;
        body.yya = 0.44;
    });
    moves.set_wanted_position(0.5, 64.0, 0.5, 3.0);
    let ran = h.mob(|cx| move_control_tick(cx, &mut moves, &mut jump, false));
    assert!(ran);
    let state = h.mob(|cx| {
        (
            cx.base().yaw,
            cx.base().no_gravity,
            cx.mob().mob.body.speed,
            cx.mob().mob.body.zza,
            cx.mob().mob.body.yya,
        )
    });
    assert_eq!(
        state.0.to_bits(),
        12.0_f32.to_bits(),
        "the yaw is untouched"
    );
    assert!(state.1, "gravity is set before the tiny-target exit");
    assert_eq!(
        state.2.to_bits(),
        0.77_f32.to_bits(),
        "the pace is untouched"
    );
    assert_eq!(state.3, 0.0);
    assert_eq!(state.4, 0.0);
    // Idle now (the operation was consumed): the inputs stay clear, gravity untouched.
    let ran = h.mob(|cx| move_control_tick(cx, &mut moves, &mut jump, false));
    assert!(ran);
    assert!(
        h.mob(|cx| cx.base().no_gravity),
        "the idle tick keeps gravity"
    );
    assert_eq!(
        h.mob(|cx| cx.mob().mob.body.speed).to_bits(),
        0.77_f32.to_bits()
    );
}

// =============================================================================================
// The flower-locate cooldown, in ticks
// =============================================================================================
//
// The official bee keeps one locate cooldown on the bee itself: the bee step counts it
// down by one every tick, the pollinate goal only reads it, a search that finds no flower
// draws a fresh wait of 20..60 ticks into it, forgetting a flower draws a fresh 20..60,
// and the goal's stop and give-up paths set 200. The goal selector asks `canUse` only on
// its full ticks (every other tick). These tests replay that tick order (goal selection
// first, then the bee step) in an empty level, where every search finds nothing and so
// draws: a search is the tick on which the entity random advances inside `canUse`.

/// The first full-selector tick at or after `threshold`.
fn first_full_tick_at_or_after(id: i32, threshold: i32) -> i32 {
    let mut tick = threshold;
    while !crate::entity::ai::goal::selector::is_full_tick(tick, id) {
        tick += 1;
    }
    tick
}

/// Replays ticks after `from`: on full ticks the pollinate goal is asked, and every tick
/// ends with the bee step. Returns the tick of the next flower search (the entity random
/// advanced inside `canUse`, and no flower exists to find) and the 20..60 wait that search
/// drew, or `None` within `limit` ticks.
fn ticks_until_flower_search(
    h: &mut Harness,
    goal: &mut goals::PollinateGoal,
    from: i32,
    limit: i32,
) -> Option<(i32, i32)> {
    for tick in from + 1..=from + limit {
        h.mob(|cx| cx.base_mut().tick_count = tick);
        let mut search = None;
        if crate::entity::ai::goal::selector::is_full_tick(tick, h.id) {
            let mut before = h.world.context_ref().entity_random.clone();
            let state_before = before.state();
            let drawn = MIN_FIND_FLOWER_RETRY_COOLDOWN + before.next_int(41);
            let can = h.run(|cx| goal.can_use(cx));
            if h.world.context_ref().entity_random.state() != state_before {
                assert!(!can, "an empty level has no flower to navigate to");
                search = Some((tick, drawn));
            }
        }
        h.mob(ai_step);
        if search.is_some() {
            return search;
        }
    }
    None
}

/// (a) No flower found: the wait drawn by one search lasts that many bee steps, so the
/// next search is the first full tick at least that many ticks later (the search tick's
/// own bee step already counts down).
#[test]
fn m11d_be_flower_search_retry_waits_the_drawn_ticks() {
    let mut h = harness();
    h.world.context().entity_random.set_seed(42);
    let mut goal = goals::PollinateGoal::default();
    let (first, drawn) =
        ticks_until_flower_search(&mut h, &mut goal, 10, 300).expect("a first flower search");
    let (second, _) =
        ticks_until_flower_search(&mut h, &mut goal, first, 300).expect("a second flower search");
    let expected = first_full_tick_at_or_after(h.id, first + drawn);
    assert_eq!(
        second, expected,
        "the retry drawn at tick {first} was {drawn} ticks: the next search belongs at \
         tick {expected}, not {second}"
    );
}

/// (b) Forgetting a flower through the validate path draws a 20..60 wait, and the next
/// search waits exactly that long (counted up from the following tick, on a full tick).
#[test]
fn m11d_be_validate_flower_drop_waits_the_drawn_ticks() {
    let mut h = harness();
    h.world.context().entity_random.set_seed(7);
    let mut drawn_rng = h.world.context_ref().entity_random.clone();
    let expected_wait = MIN_FIND_FLOWER_RETRY_COOLDOWN + drawn_rng.next_int(41);
    h.mob(|cx| {
        set_bee_fields(cx, |data| {
            data.flower_pos = Some(BlockPos::new(0, 64, 0));
        });
    });
    let mut validate = goals::ValidateFlowerGoal::default();
    h.run(|cx| validate.start(cx));
    let flower = h.mob(|cx| bee_data(cx).expect("the bee").flower_pos);
    assert_eq!(flower, None, "the validate path forgets the stale flower");
    let mut goal = goals::PollinateGoal::default();
    let (search, _) =
        ticks_until_flower_search(&mut h, &mut goal, 10, 300).expect("the next flower search");
    let expected = first_full_tick_at_or_after(h.id, 10 + expected_wait + 1);
    assert_eq!(
        search, expected,
        "forgetting the flower drew a {expected_wait}-tick wait: the next search belongs \
         at tick {expected}, not {search}"
    );
}

/// (c) The pollinate goal's stop sets the 200-tick wait (here after long enough
/// pollinating to earn nectar; the nectar is then cleared so the search itself is
/// observable, which does not touch the wait).
#[test]
fn m11d_be_pollinate_stop_waits_two_hundred_ticks() {
    let mut h = harness();
    h.mob(|cx| {
        set_bee_fields(cx, |data| {
            data.successful_pollinating_ticks = 401;
            data.pollinating = true;
        });
    });
    let mut goal = goals::PollinateGoal::default();
    h.run(|cx| goal.stop(cx));
    h.mob(|cx| {
        set_bee_fields(cx, |data| data.has_nectar = false);
    });
    let (search, _) =
        ticks_until_flower_search(&mut h, &mut goal, 10, 600).expect("the next flower search");
    let expected = first_full_tick_at_or_after(h.id, 10 + COOLDOWN_BEFORE_LOCATING_NEW_FLOWER + 1);
    assert_eq!(
        search, expected,
        "stopping the pollinate goal sets a {COOLDOWN_BEFORE_LOCATING_NEW_FLOWER}-tick \
         wait: the next search belongs at tick {expected}, not {search}"
    );
}

/// Hurting a pollinating bee stops the pollination (`Bee.hurtServer`'s
/// `stopPollinating`, Paper's form: only when the hurt lands). A hurt that does
/// not land (an invulnerable bee) leaves it pollinating.
#[test]
fn m11d_be_a_landed_hurt_stops_pollinating() {
    let mut h = harness();
    h.mob(|cx| {
        set_bee_fields(cx, |data| data.pollinating = true);
    });
    let source = crate::living::damage::DamageSource::of("minecraft:cactus");
    let outcome = crate::entity::mob::living::hurt_stored(&mut h.world, h.id, &source, 1.0);
    assert!(outcome.hurt, "the cactus hurt lands");
    assert!(
        !h.mob(|cx| bee_data(cx).expect("the bee").pollinating),
        "pollinating stopped"
    );

    // Invulnerable: the hurt is refused and pollinating stands (Paper's gate).
    let mut h = harness();
    h.mob(|cx| {
        set_bee_fields(cx, |data| data.pollinating = true);
        cx.base_mut().invulnerable = true;
    });
    let outcome = crate::entity::mob::living::hurt_stored(&mut h.world, h.id, &source, 1.0);
    assert!(!outcome.hurt, "an invulnerable bee is not hurt");
    assert!(
        h.mob(|cx| bee_data(cx).expect("the bee").pollinating),
        "pollinating stands when the hurt does not land"
    );
}

/// (c) The pollinate goal giving up after too many ticks forgets the flower (one 20..60
/// draw, still consumed) and then sets the 200-tick wait.
#[test]
fn m11d_be_pollinate_give_up_waits_two_hundred_ticks() {
    let mut h = harness();
    h.world.context().entity_random.set_seed(99);
    let mut expect_rng = crate::util::java_random::JavaRandom::new(99);
    expect_rng.next_int(41);
    h.mob(|cx| {
        set_bee_fields(cx, |data| {
            data.pollinating_ticks = 600;
            data.flower_pos = Some(BlockPos::new(0, 64, 0));
            data.pollinating = true;
        });
    });
    let mut goal = goals::PollinateGoal::default();
    h.run(|cx| goal.tick(cx));
    assert_eq!(
        h.world.context_ref().entity_random.state(),
        expect_rng.state(),
        "giving up still consumes the forget-flower draw before the long wait is set"
    );
    h.mob(|cx| {
        set_bee_fields(cx, |data| data.has_nectar = false);
    });
    let (search, _) =
        ticks_until_flower_search(&mut h, &mut goal, 10, 600).expect("the next flower search");
    let expected = first_full_tick_at_or_after(h.id, 10 + COOLDOWN_BEFORE_LOCATING_NEW_FLOWER + 1);
    assert_eq!(
        search, expected,
        "giving up sets a {COOLDOWN_BEFORE_LOCATING_NEW_FLOWER}-tick wait: the next search \
         belongs at tick {expected}, not {search}"
    );
}

/// The pollinate tick that picks a new hover position around the flower draws the x offset
/// and then the z offset as two separate floats, and afterwards the sound-chance float:
/// one int and three floats in all. A seeded bee random shows that both offsets are
/// consecutive draws, that x and z use different ones, and that the tick consumes exactly
/// those draws.
#[test]
fn m11d_be_pollinate_hover_offsets_are_two_draws() {
    // The goal's position-change chance and hover offset.
    const POSITION_CHANGE_CHANCE: i32 = 25;
    const HOVER_POS_OFFSET: f32 = 0.333_333_34;
    // Seed 18: the position-change int is 0 and the two floats differ.
    const SEED: i64 = 18;
    let mut h = harness();
    h.world.context().entity_random.set_seed(SEED);
    let flower = BlockPos::new(0, 64, 0);
    let flower_center = Vec3::new(0.5, 64.6, 0.5);
    h.mob(|cx| {
        cx.base_mut().pos = flower_center;
        set_bee_fields(cx, |data| {
            data.flower_pos = Some(flower);
            data.hover_pos = Some(flower_center);
            data.pollinating = true;
        });
    });
    let mut expected = crate::util::java_random::JavaRandom::new(SEED);
    assert_eq!(
        expected.next_int(POSITION_CHANGE_CHANCE),
        0,
        "the seeded tick picks a new hover position"
    );
    let offset_x = (expected.next_float() * 2.0 - 1.0) * HOVER_POS_OFFSET;
    let offset_z = (expected.next_float() * 2.0 - 1.0) * HOVER_POS_OFFSET;
    expected.next_float(); // the sound chance
    assert_ne!(offset_x, offset_z, "the two draws differ");
    let mut goal = goals::PollinateGoal::default();
    h.run(|cx| goal.tick(cx));
    let hover = h
        .mob(|cx| bee_data(cx).expect("the bee").hover_pos)
        .expect("a hover position");
    assert_eq!(hover.x, flower_center.x + f64::from(offset_x));
    assert_eq!(hover.y, flower_center.y);
    assert_eq!(hover.z, flower_center.z + f64::from(offset_z));
    assert_eq!(
        h.world.context_ref().entity_random.state(),
        expected.state(),
        "the tick draws one int and three floats"
    );
}

// =============================================================================================
// Pinned orders for the hive trip, the known-flower trip, the hive validation, the
// server step, the bee step and the pollinate hover: each case sets the counters so
// the branch taken shows which test ran first.
// =============================================================================================

/// At the travel cap the hive is dropped and blacklisted before any navigation
/// question; below the cap a busy navigation only lets the counter advance.
#[test]
fn m11d_be_go_to_hive_cap_before_navigation_busy_check() {
    let mut h = harness();
    let hive = BlockPos::new(0, 64, 0);
    h.mob(|cx| {
        set_bee_fields(cx, |data| {
            data.hive_pos = Some(hive);
            data.go_to_hive_travelling_ticks = 1200;
        });
    });
    let mut goal = goals::GoToHiveGoal;
    h.run(|cx| goal.tick(cx));
    let data = h.mob(|cx| bee_data(cx).expect("the bee"));
    assert_eq!(
        data.go_to_hive_travelling_ticks, 1201,
        "the counter advances first"
    );
    assert_eq!(data.hive_pos, None, "the capped hive is dropped");
    assert_eq!(data.blacklisted_hives, [hive], "and blacklisted");
    assert_eq!(
        data.remaining_cooldown_before_locating_new_hive,
        COOLDOWN_BEFORE_LOCATING_NEW_HIVE
    );
    h.mob(|cx| {
        set_bee_fields(cx, |data| {
            data.hive_pos = Some(hive);
            data.go_to_hive_travelling_ticks = 0;
            data.blacklisted_hives.clear();
            data.remaining_cooldown_before_locating_new_hive = 0;
        });
    });
    h.nav.done = false;
    h.run(|cx| goal.tick(cx));
    let data = h.mob(|cx| bee_data(cx).expect("the bee"));
    assert_eq!(data.go_to_hive_travelling_ticks, 1);
    assert_eq!(
        data.hive_pos,
        Some(hive),
        "a busy navigation keeps the hive"
    );
    assert!(data.blacklisted_hives.is_empty());
    assert!(h.nav.requests.is_empty(), "no path is asked while busy");
}

/// A far hive beyond the too-far line is dropped without blacklisting; a close
/// hive whose direct path fails is dropped and blacklisted.
#[test]
fn m11d_be_go_to_hive_far_drop_vs_close_failure_blacklist() {
    let mut h = harness();
    h.nav.done = true;
    let far_hive = BlockPos::new(48, 64, 0);
    h.mob(|cx| {
        set_bee_fields(cx, |data| data.hive_pos = Some(far_hive));
    });
    let mut goal = goals::GoToHiveGoal;
    h.run(|cx| goal.tick(cx));
    let data = h.mob(|cx| bee_data(cx).expect("the bee"));
    assert_eq!(data.hive_pos, None, "the too-far hive is forgotten");
    assert!(data.blacklisted_hives.is_empty(), "but not blacklisted");
    assert_eq!(
        data.remaining_cooldown_before_locating_new_hive,
        COOLDOWN_BEFORE_LOCATING_NEW_HIVE
    );
    assert!(h.nav.requests.is_empty(), "no random step is asked");
    let close_hive = BlockPos::new(2, 64, 0);
    h.mob(|cx| {
        set_bee_fields(cx, |data| {
            data.hive_pos = Some(close_hive);
            data.remaining_cooldown_before_locating_new_hive = 0;
        });
    });
    h.run(|cx| goal.tick(cx));
    let data = h.mob(|cx| bee_data(cx).expect("the bee"));
    assert_eq!(
        data.hive_pos, None,
        "the unreachable close hive is forgotten"
    );
    assert_eq!(data.blacklisted_hives, [close_hive], "and blacklisted");
}

/// After a direct path lands, the same finished path is remembered; repeating it
/// past sixty stuck ticks drops the hive (without blacklisting) and resets.
#[test]
fn m11d_be_go_to_hive_stuck_watch_after_direct_path() {
    use crate::entity::ai::path::path::Path;

    let mut h = harness();
    let hive = BlockPos::new(2, 64, 0);
    h.nav.done = true;
    h.nav.path = Some(Path::new(Vec::new(), hive, true));
    h.mob(|cx| {
        set_bee_fields(cx, |data| {
            data.hive_pos = Some(hive);
            data.go_to_hive_ticks_stuck = 5;
        });
    });
    let mut goal = goals::GoToHiveGoal;
    h.run(|cx| goal.tick(cx));
    let data = h.mob(|cx| bee_data(cx).expect("the bee"));
    assert_eq!(
        data.go_to_hive_ticks_stuck, 5,
        "a first sighting is not stuck yet"
    );
    assert_eq!(data.go_to_hive_last_path, Some((hive, true)));
    assert_eq!(data.hive_pos, Some(hive));
    h.mob(|cx| {
        set_bee_fields(cx, |data| data.go_to_hive_ticks_stuck = 60);
    });
    h.run(|cx| goal.tick(cx));
    let data = h.mob(|cx| bee_data(cx).expect("the bee"));
    assert_eq!(data.hive_pos, None, "the stuck hive is dropped");
    assert_eq!(
        data.go_to_hive_ticks_stuck, 0,
        "and the stuck counter resets"
    );
    assert!(
        data.blacklisted_hives.is_empty(),
        "stuck drops do not blacklist"
    );
}

/// The known-flower trip: the counter advances before the cap test, the cap
/// pre-empts the navigation question (and spends the forget-flower draw), a busy
/// navigation does nothing else, and too far forgets the flower.
#[test]
fn m11d_be_go_to_known_flower_cap_busy_and_too_far() {
    let mut h = harness();
    h.world.context().entity_random.set_seed(7);
    let mut expected = crate::util::java_random::JavaRandom::new(7);
    let expected_wait = MIN_FIND_FLOWER_RETRY_COOLDOWN + expected.next_int(41);
    let flower = BlockPos::new(0, 64, 0);
    h.mob(|cx| {
        set_bee_fields(cx, |data| {
            data.flower_pos = Some(flower);
            data.go_to_flower_travelling_ticks = 1200;
        });
    });
    h.nav.done = true;
    let mut goal = goals::GoToKnownFlowerGoal;
    h.run(|cx| goal.tick(cx));
    let data = h.mob(|cx| bee_data(cx).expect("the bee"));
    assert_eq!(data.go_to_flower_travelling_ticks, 1201);
    assert_eq!(data.flower_pos, None, "the capped flower is forgotten");
    assert_eq!(
        data.remaining_cooldown_before_locating_new_flower,
        expected_wait
    );
    assert_eq!(
        h.world.context_ref().entity_random.state(),
        expected.state(),
        "forgetting spends exactly one draw"
    );
    assert!(h.nav.requests.is_empty(), "the cap pre-empts pathing");
    h.mob(|cx| {
        set_bee_fields(cx, |data| {
            data.flower_pos = Some(flower);
            data.go_to_flower_travelling_ticks = 0;
            data.remaining_cooldown_before_locating_new_flower = 0;
        });
    });
    h.nav.done = false;
    let before = h.world.context_ref().entity_random.clone();
    h.run(|cx| goal.tick(cx));
    let data = h.mob(|cx| bee_data(cx).expect("the bee"));
    assert_eq!(data.go_to_flower_travelling_ticks, 1);
    assert_eq!(
        data.flower_pos,
        Some(flower),
        "a busy navigation keeps the flower"
    );
    assert_eq!(h.world.context_ref().entity_random.state(), before.state());
    assert!(h.nav.requests.is_empty());
    h.world.context().entity_random.set_seed(9);
    let mut expected = crate::util::java_random::JavaRandom::new(9);
    let expected_wait = MIN_FIND_FLOWER_RETRY_COOLDOWN + expected.next_int(41);
    h.mob(|cx| {
        set_bee_fields(cx, |data| {
            data.flower_pos = Some(BlockPos::new(48, 64, 0));
            data.go_to_flower_travelling_ticks = 0;
        });
    });
    h.nav.done = true;
    h.run(|cx| goal.tick(cx));
    let data = h.mob(|cx| bee_data(cx).expect("the bee"));
    assert_eq!(data.flower_pos, None, "a too-far flower is forgotten");
    assert_eq!(
        data.remaining_cooldown_before_locating_new_flower,
        expected_wait
    );
    assert!(
        h.nav.requests.is_empty(),
        "no random step is asked for a too-far flower"
    );
}

/// Hive validation: a loaded but invalid hive is dropped, an unloaded one is not
/// even checked, and the validation stamp is taken either way, last.
#[test]
fn m11d_be_validate_hive_loaded_guard_then_timestamp() {
    let mut h = harness();
    h.world.set_game_time(1234);
    let loaded = BlockPos::new(0, 64, 0);
    h.mob(|cx| {
        set_bee_fields(cx, |data| data.hive_pos = Some(loaded));
    });
    let mut goal = goals::ValidateHiveGoal::default();
    h.run(|cx| goal.start(cx));
    let data = h.mob(|cx| bee_data(cx).expect("the bee"));
    assert_eq!(data.hive_pos, None, "an invalid loaded hive is dropped");
    assert_eq!(
        data.remaining_cooldown_before_locating_new_hive,
        COOLDOWN_BEFORE_LOCATING_NEW_HIVE
    );
    assert_eq!(goal.last_validate_tick, 1234);
    h.world.set_game_time(2000);
    let unloaded = BlockPos::new(32, 64, 0);
    h.world.unload(unloaded.chunk());
    h.mob(|cx| {
        set_bee_fields(cx, |data| {
            data.hive_pos = Some(unloaded);
            data.remaining_cooldown_before_locating_new_hive = 0;
        });
    });
    h.run(|cx| goal.start(cx));
    let data = h.mob(|cx| bee_data(cx).expect("the bee"));
    assert_eq!(
        data.hive_pos,
        Some(unloaded),
        "an unloaded hive is left alone"
    );
    assert_eq!(data.remaining_cooldown_before_locating_new_hive, 0);
    assert_eq!(goal.last_validate_tick, 2000, "the stamp is still taken");
}

/// The server step: underwater ticks advance before the drowning test, dry ticks
/// reset; the sting counter advances before its every-fifth draw; the nectarless
/// counter advances only without nectar.
#[test]
fn m11d_be_server_step_underwater_sting_and_nectar_pins() {
    let mut h = harness();
    h.mob(|cx| {
        cx.base_mut().physics.in_water = true;
        set_bee_fields(cx, |data| data.under_water_ticks = 20);
    });
    let health_before = h.mob(|cx| cx.mob().living.health);
    h.run(custom_server_ai_step);
    let data = h.mob(|cx| bee_data(cx).expect("the bee"));
    assert_eq!(
        data.under_water_ticks, 21,
        "the increment lands before the test"
    );
    assert!(
        h.mob(|cx| cx.mob().living.health) < health_before,
        "past twenty ticks the bee drowns"
    );
    h.mob(|cx| {
        cx.base_mut().physics.in_water = false;
        set_bee_fields(cx, |data| data.under_water_ticks = 20);
    });
    let health_before = h.mob(|cx| cx.mob().living.health);
    h.run(custom_server_ai_step);
    let data = h.mob(|cx| bee_data(cx).expect("the bee"));
    assert_eq!(data.under_water_ticks, 0, "dry resets the counter");
    assert_eq!(h.mob(|cx| cx.mob().living.health), health_before);
    // Sting: off the fifth tick no draw is spent; on it exactly one int is.
    h.world.context().entity_random.set_seed(5);
    let before = h.world.context_ref().entity_random.clone();
    h.mob(|cx| {
        set_bee_fields(cx, |data| {
            data.has_stung = true;
            data.time_since_sting = 3;
            data.has_nectar = true;
        });
    });
    h.run(custom_server_ai_step);
    let data = h.mob(|cx| bee_data(cx).expect("the bee"));
    assert_eq!(data.time_since_sting, 4);
    assert_eq!(
        h.world.context_ref().entity_random.state(),
        before.state(),
        "no draw before the fifth sting tick"
    );
    let mut seed = 0_i64;
    while {
        let mut probe = crate::util::java_random::JavaRandom::new(seed);
        probe.next_int(1195) != 0
    } {
        seed += 1;
    }
    h.world.context().entity_random.set_seed(seed);
    let mut expected = crate::util::java_random::JavaRandom::new(seed);
    expected.next_int(1195);
    h.mob(|cx| {
        set_bee_fields(cx, |data| data.time_since_sting = 4);
    });
    h.run(custom_server_ai_step);
    let data = h.mob(|cx| bee_data(cx).expect("the bee"));
    assert_eq!(data.time_since_sting, 5);
    assert_eq!(
        h.world.context_ref().entity_random.state(),
        expected.state(),
        "the fifth sting tick spends its one draw"
    );
    // Nectarless counting.
    h.mob(|cx| {
        set_bee_fields(cx, |data| {
            data.has_stung = false;
            data.has_nectar = false;
            data.ticks_without_nectar_since_exiting_hive = 41;
        });
    });
    h.run(custom_server_ai_step);
    assert_eq!(
        h.mob(|cx| bee_data(cx)
            .expect("the bee")
            .ticks_without_nectar_since_exiting_hive),
        42
    );
    h.mob(|cx| {
        set_bee_fields(cx, |data| {
            data.has_nectar = true;
            data.ticks_without_nectar_since_exiting_hive = 41;
        });
    });
    h.run(custom_server_ai_step);
    assert_eq!(
        h.mob(|cx| bee_data(cx)
            .expect("the bee")
            .ticks_without_nectar_since_exiting_hive),
        41,
        "with nectar the counter holds"
    );
}

/// The bee step: the three countdowns ease by one (never below zero), the rolling
/// flag needs anger, no sting and a close target, and the hive is only dropped by
/// the every-twentieth-tick check.
#[test]
fn m11d_be_ai_step_counters_rolling_and_periodic_hive_check() {
    let mut h = harness();
    h.mob(|cx| {
        set_bee_fields(cx, |data| {
            data.stay_out_of_hive_countdown = 3;
            data.remaining_cooldown_before_locating_new_hive = 1;
            data.remaining_cooldown_before_locating_new_flower = 0;
        });
        cx.base_mut().tick_count = 1;
    });
    h.mob(ai_step);
    let data = h.mob(|cx| bee_data(cx).expect("the bee"));
    assert_eq!(data.stay_out_of_hive_countdown, 2);
    assert_eq!(data.remaining_cooldown_before_locating_new_hive, 0);
    assert_eq!(data.remaining_cooldown_before_locating_new_flower, 0);
    let cow = h.world.add_mob("minecraft:cow", Vec3::new(1.5, 64.0, 0.5));
    if let EntityKind::Mob(mob) = &mut h.world.context().entities.get_mut(h.id).unwrap().kind {
        mob.mob.target = Some(crate::entity::EntityRef::Stored(cow));
    }
    h.world.set_game_time(100);
    h.mob(|cx| {
        set_bee_fields(cx, |data| data.anger.end_time = 1100);
    });
    h.mob(ai_step);
    assert!(
        h.mob(|cx| bee_data(cx).expect("the bee").rolling),
        "angry, unstung and close rolls"
    );
    h.mob(|cx| {
        set_bee_fields(cx, |data| data.has_stung = true);
    });
    h.mob(ai_step);
    assert!(
        !h.mob(|cx| bee_data(cx).expect("the bee").rolling),
        "a spent sting stops the roll"
    );
    h.mob(|cx| {
        set_bee_fields(cx, |data| data.has_stung = false);
        cx.base_mut().pos = Vec3::new(20.5, 64.0, 0.5);
    });
    h.mob(ai_step);
    assert!(
        !h.mob(|cx| bee_data(cx).expect("the bee").rolling),
        "a far target stops the roll"
    );
    h.mob(|cx| {
        cx.base_mut().pos = Vec3::new(0.5, 64.0, 0.5);
        cx.base_mut().tick_count = 21;
        set_bee_fields(cx, |data| data.hive_pos = Some(BlockPos::new(1, 64, 0)));
    });
    h.mob(ai_step);
    assert_eq!(
        h.mob(|cx| bee_data(cx).expect("the bee").hive_pos),
        Some(BlockPos::new(1, 64, 0)),
        "off the twentieth tick the hive stands"
    );
    h.mob(|cx| {
        cx.base_mut().tick_count = 20;
    });
    h.mob(ai_step);
    assert_eq!(
        h.mob(|cx| bee_data(cx).expect("the bee").hive_pos),
        None,
        "on the twentieth tick the invalid hive is dropped"
    );
}

/// `Bee.tick`'s falling nectar: a nectar bee under the crop limit draws one of its
/// floats; a passing draw sheds one or two `falling_nectar` drips at its middle
/// height, each placed by two level doubles. At the crop limit nothing is drawn.
#[test]
fn m11d_be_falling_nectar_particles_draw_from_both_randoms() {
    use crate::world::events::{Particle, WorldEvent};

    let seed = (0..1_000_000)
        .find(|seed| crate::util::java_random::JavaRandom::new(*seed).next_float() < 0.05)
        .expect("a passing float seed");
    let mut h = harness();
    h.world.context().entity_random.set_seed(seed);
    h.mob(|cx| {
        set_bee_fields(cx, |data| {
            data.has_nectar = true;
            data.crops_grown_since_pollination = 0;
        });
    });
    let height = h.mob(|cx| cx.base().height);
    let base = h.mob(|cx| cx.base().pos);
    h.mob(post_tick);
    let falling = plank_data::registry::static_registry("minecraft:particle_type")
        .and_then(|registry| registry.id_of("minecraft:falling_nectar"))
        .unwrap();
    let sent: Vec<(Particle, [f64; 3], i32)> = h
        .world
        .context_ref()
        .events
        .events()
        .iter()
        .filter_map(|event| match event {
            WorldEvent::Particles {
                particle,
                pos,
                count,
                ..
            } => Some((*particle, *pos, *count)),
            _ => None,
        })
        .collect();
    assert!((1..=2).contains(&sent.len()), "one or two drips: {sent:?}");
    for (particle, pos, count) in &sent {
        assert_eq!(*particle, Particle::Simple(falling));
        assert_eq!(*count, 1);
        assert!((pos[0] - base.x).abs() <= 0.3, "x within the bee: {pos:?}");
        assert!((pos[2] - base.z).abs() <= 0.3, "z within the bee: {pos:?}");
        assert_eq!(pos[1], base.y + f64::from(height) * 0.5);
    }

    // At ten grown crops the draw itself is skipped.
    let mut h = harness();
    h.world.context().entity_random.set_seed(seed);
    h.mob(|cx| {
        set_bee_fields(cx, |data| {
            data.has_nectar = true;
            data.crops_grown_since_pollination = 10;
        });
    });
    h.mob(post_tick);
    assert!(
        h.world
            .context_ref()
            .events
            .events()
            .iter()
            .all(|event| !matches!(event, WorldEvent::Particles { .. })),
        "no drip at the crop limit"
    );
}

/// Pollinate far from the flower: the tick counts, aims and returns before any
/// draw or success; close in, the sound draw is spent but the stamp only moves
/// past the sixty-tick spacing.
#[test]
fn m11d_be_pollinate_far_return_and_sound_spacing() {
    let mut h = harness();
    let flower = BlockPos::new(4, 64, 0);
    let flower_pos = Vec3::new(4.5, 64.6, 0.5);
    h.world.context().entity_random.set_seed(3);
    let before = h.world.context_ref().entity_random.clone();
    h.mob(|cx| {
        set_bee_fields(cx, |data| {
            data.flower_pos = Some(flower);
            data.hover_pos = Some(Vec3::new(9.0, 9.0, 9.0));
            data.pollinating_ticks = 5;
            data.successful_pollinating_ticks = 7;
        });
    });
    let mut goal = goals::PollinateGoal::default();
    h.run(|cx| goal.tick(cx));
    let data = h.mob(|cx| bee_data(cx).expect("the bee"));
    assert_eq!(
        data.pollinating_ticks, 6,
        "the tick counts before the far return"
    );
    assert_eq!(data.hover_pos, Some(flower_pos));
    assert_eq!(
        data.successful_pollinating_ticks, 7,
        "no success is counted from far"
    );
    assert_eq!(h.moves.wanted, flower_pos);
    assert_eq!(h.moves.speed_modifier, 0.35);
    assert_eq!(
        h.world.context_ref().entity_random.state(),
        before.state(),
        "the far return spends no draw"
    );
    // Sound spacing: a seed whose hover int holds and whose float passes.
    let mut seed = 0_i64;
    while {
        let mut probe = crate::util::java_random::JavaRandom::new(seed);
        probe.next_int(25) == 0 || probe.next_float() >= 0.05
    } {
        seed += 1;
    }
    let centre = Vec3::new(0.5, 64.6, 0.5);
    h.world.context().entity_random.set_seed(seed);
    let mut expected = crate::util::java_random::JavaRandom::new(seed);
    expected.next_int(25);
    expected.next_float();
    h.mob(|cx| {
        cx.base_mut().pos = centre;
        set_bee_fields(cx, |data| {
            data.flower_pos = Some(BlockPos::new(0, 64, 0));
            data.hover_pos = Some(centre);
            data.pollinating_ticks = 0;
            data.successful_pollinating_ticks = 10;
            data.last_sound_played_tick = 0;
        });
    });
    h.run(|cx| goal.tick(cx));
    let data = h.mob(|cx| bee_data(cx).expect("the bee"));
    assert_eq!(data.successful_pollinating_ticks, 11);
    assert_eq!(
        data.last_sound_played_tick, 0,
        "inside sixty ticks no stamp moves"
    );
    assert_eq!(
        h.world.context_ref().entity_random.state(),
        expected.state(),
        "the sound float is still drawn"
    );
    h.mob(|cx| {
        set_bee_fields(cx, |data| {
            data.pollinating_ticks = 0;
            data.successful_pollinating_ticks = 100;
            data.last_sound_played_tick = 0;
        });
    });
    h.world.context().entity_random.set_seed(seed);
    h.run(|cx| goal.tick(cx));
    let data = h.mob(|cx| bee_data(cx).expect("the bee"));
    assert_eq!(data.successful_pollinating_ticks, 101);
    assert_eq!(
        data.last_sound_played_tick, 101,
        "past the spacing the stamp moves"
    );
}

/// The random stepping search from the known-flower goal: a close target halves
/// both reaches, a far one takes the defaults, and the height shift only kicks
/// in past two blocks of vertical gap. Each seeded case lands on one exact air
/// step at speed 1 and spends the same draws.
#[test]
fn m11d_be_random_step_reach_and_height_shift() {
    use crate::entity::ai::NavRequest;

    let mut h = harness();
    let mut goal = goals::GoToKnownFlowerGoal;
    h.nav.done = true;
    let cases = [
        (BlockPos::new(2, 64, 0), Vec3::new(0.5, 65.0, 0.5)),
        (BlockPos::new(20, 70, 0), Vec3::new(1.5, 72.0, 0.5)),
        (BlockPos::new(2, 66, 0), Vec3::new(0.5, 66.0, 0.5)),
        (BlockPos::new(2, 67, 0), Vec3::new(0.5, 70.0, 0.5)),
        (BlockPos::new(2, 62, 0), Vec3::new(0.5, 66.0, 0.5)),
        (BlockPos::new(2, 61, 0), Vec3::new(0.5, 62.0, 0.5)),
    ];
    for (target, landed) in cases {
        h.world.context().entity_random.set_seed(42);
        h.nav.requests.clear();
        h.mob(|cx| {
            set_bee_fields(cx, |data| data.flower_pos = Some(target));
        });
        h.run(|cx| goal.tick(cx));
        assert_eq!(
            h.nav.requests,
            [NavRequest::MoveToPos {
                x: landed.x,
                y: landed.y,
                z: landed.z,
                speed: 1.0,
            }],
            "target {target:?} steps to {landed:?}"
        );
        assert_eq!(
            h.world.context_ref().entity_random.state(),
            232_488_726_305_936,
            "target {target:?} spends the same search draws"
        );
    }
}

/// `Bee.doHurtTarget`: the `sting` damage type, one more stinger in the victim, the stung
/// flag; on a mob and on a player.
#[test]
fn a_sting_is_sting_damage_and_leaves_a_stinger() {
    use crate::entity::EntityRef;
    use crate::entity::mob::MobCtx;
    use crate::entity::mob::attack::do_hurt_target;
    use crate::world::PlayerFacts;
    use crate::world::memory::MemoryPlayers;

    let mut h = harness();
    h.world.context().environment.difficulty = 2;
    let cow = h.world.add_mob("minecraft:cow", Vec3::new(1.0, 64.0, 0.5));
    assert!(h.mob(|cx| do_hurt_target(cx, EntityRef::Stored(cow))));
    let EntityKind::Mob(mob) = &h.world.context_ref().entities.get(cow).unwrap().kind else {
        unreachable!()
    };
    let (source, _) = mob.living.last_damage.as_ref().unwrap();
    assert_eq!(source.kind, "minecraft:sting");
    assert_eq!(mob.living.stinger_count, 1);
    let entity = h.world.context_ref().entities.get(cow).unwrap();
    let slot = index(entity.base.type_id, "DATA_STINGER_COUNT_ID").unwrap();
    assert_eq!(slot, 13);
    assert_eq!(entity.base.data.get(slot), Some(&DataValue::Int(1)));

    let mut h = harness();
    h.world.context().environment.difficulty = 2;
    let facts = PlayerFacts::standing(5, Vec3::new(1.0, 64.0, 0.5));
    h.world.add_player(facts);
    let mut players = MemoryPlayers::new();
    players.add(facts);
    let mut cx = MobCtx {
        world: &mut h.world,
        players: &mut players,
        id: h.id,
    };
    assert!(do_hurt_target(&mut cx, EntityRef::Player(5)));
    assert!(bee_data(&cx).unwrap().has_stung);
    let victim = &players.get(5).unwrap().state;
    let (source, _) = victim.last_damage.as_ref().unwrap();
    assert_eq!(source.kind, "minecraft:sting");
    assert_eq!(source.causing, Some(EntityRef::Stored(h.id)));
    assert_eq!(victim.stinger_count, 1);
}

/// A mob's stuck arrows and stingers fall out as it lives, and only a count that changed is
/// sent: a count back at 0 is the default again, so a new viewer gets neither.
#[test]
fn a_mob_loses_its_stingers_and_arrows_over_time() {
    for (stingers, arrows) in [(1, 1), (1, 0), (0, 1)] {
        let mut h = harness();
        // A player nearby keeps the cow inside its activation range.
        h.world.add_player(crate::world::PlayerFacts::standing(
            5,
            Vec3::new(4.5, 64.0, 0.5),
        ));
        let cow = h.world.add_mob("minecraft:cow", Vec3::new(2.5, 64.0, 0.5));
        let entity = h.world.context().entities.get_mut(cow).unwrap();
        let type_id = entity.base.type_id;
        let arrow_slot = index(type_id, "DATA_ARROW_COUNT_ID").unwrap();
        let stinger_slot = index(type_id, "DATA_STINGER_COUNT_ID").unwrap();
        let EntityKind::Mob(mob) = &mut entity.kind else {
            panic!("not a mob");
        };
        mob.living.stinger_count = stingers;
        mob.living.remove_stinger_time = 2;
        mob.living.arrow_count = arrows;
        mob.living.remove_arrow_time = 2;
        // As the hits would have synched them.
        for (slot, count) in [(arrow_slot, arrows), (stinger_slot, stingers)] {
            if count != 0 {
                entity.base.data.set(slot, DataValue::Int(count));
            }
        }
        entity.base.data.pack_dirty_typed(type_id);

        h.world.step(2);
        let entity = h.world.context().entities.get_mut(cow).unwrap();
        assert_eq!(entity.base.data.get(arrow_slot), None);
        assert_eq!(entity.base.data.get(stinger_slot), None);
        let sent: Vec<_> = entity
            .base
            .data
            .pack_dirty_typed(type_id)
            .into_iter()
            .filter(|(slot, _)| [arrow_slot, stinger_slot].contains(slot))
            .collect();
        let expected: Vec<_> = [(arrow_slot, arrows), (stinger_slot, stingers)]
            .into_iter()
            .filter(|(_, count)| *count != 0)
            .map(|(slot, _)| (slot, DataValue::Int(0)))
            .collect();
        assert_eq!(sent, expected, "{stingers} {arrows}");
    }
}
