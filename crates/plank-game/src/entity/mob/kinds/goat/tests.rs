//! GT's focused goat tests (`m11d_gt`): the codec and synched flags, the finalize draws, the
//! spawn rule, milking, the breeding screaming chance, the horn drop, the brain shape and the
//! oracle `A`/`N`/`S` and `R` lines.

use plank_items::ItemId;
use plank_nbt::Compound;
use plank_types::Vec3;

use super::*;
use crate::entity::ai::brain::memory::MemoryId;
use crate::entity::data::{DataValue, SynchedData, index};
use crate::entity::mob::spawn::{self, SpawnGroupData};
use crate::entity::mob::species::Species;
use crate::entity::mob::tests::digest;
use crate::entity::players::NoPlayers;
use crate::hooks::SpawnReason;
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::{InteractionResult, SwingSource};
use crate::loot::random::RandomSource;
use crate::world::BlockWorld;
use crate::world::memory::MemoryWorld;

const AT: Vec3 = Vec3::new(8.5, 64.0, 8.5);

fn goat_type() -> i32 {
    crate::entity::types::type_id("minecraft:goat").unwrap()
}

fn item(name: &str) -> ItemId {
    ItemId::from_name(name).unwrap()
}

fn mob_of(world: &MemoryWorld, id: i32) -> &Mob {
    match &world.context_ref().entities.get(id).unwrap().kind {
        crate::entity::EntityKind::Mob(mob) => mob.as_ref(),
        _ => panic!("not a mob"),
    }
}

#[test]
fn m11d_gt_goat_codec_round_trips_and_defaults() {
    let data = GoatData::default();
    assert!(!data.screaming);
    assert!(data.has_left_horn && data.has_right_horn);
    let mut out = Compound::new();
    data.save(&mut out);
    assert_eq!(out.boolean("IsScreamingGoat"), Some(false));
    assert_eq!(out.boolean("HasLeftHorn"), Some(true));
    assert_eq!(out.boolean("HasRightHorn"), Some(true));
    let mut back = GoatData::default();
    back.load(&out);
    assert_eq!(back, data);

    let mut loaded = GoatData::default();
    loaded.load(
        &Compound::new()
            .with("IsScreamingGoat", true)
            .with("HasLeftHorn", false),
    );
    assert!(loaded.screaming);
    assert!(!loaded.has_left_horn);
    // A missing key keeps the default.
    assert!(loaded.has_right_horn);
    // An empty compound is the default.
    assert_eq!(GoatData::default(), {
        let mut data = GoatData::default();
        data.load(&Compound::new());
        data
    });
}

#[test]
fn m11d_gt_goat_sync_writes_non_defaults() {
    let type_id = goat_type();
    let mut data = SynchedData::default();
    sync_data(type_id, &GoatData::default(), &mut data);
    assert!(data.values().is_empty(), "the defaults stay unset");

    let mut data = SynchedData::default();
    sync_data(
        type_id,
        &GoatData {
            screaming: true,
            has_left_horn: false,
            has_right_horn: false,
            ..GoatData::default()
        },
        &mut data,
    );
    assert_eq!(
        data.get(index(type_id, "DATA_IS_SCREAMING_GOAT").unwrap()),
        Some(&DataValue::Boolean(true))
    );
    assert_eq!(
        data.get(index(type_id, "DATA_HAS_LEFT_HORN").unwrap()),
        Some(&DataValue::Boolean(false))
    );
    assert_eq!(
        data.get(index(type_id, "DATA_HAS_RIGHT_HORN").unwrap()),
        Some(&DataValue::Boolean(false))
    );
}

/// The goat's finalize draws from `L` in vanilla's order: two brain cooldowns, the screaming
/// double, the unihorn float and (on a hit) the horn boolean; then the ageable and mob parts.
#[test]
fn m11d_gt_goat_finalize_draws_in_order() {
    for seed in 0..12 {
        let mut world = MemoryWorld::new();
        world.seed_randoms(7, seed, 9);
        let mut goat = spawn::create(&mut world, goat_type(), AT);
        let mut group = SpawnGroupData::default();
        let mut mirror = world.context_ref().random.clone();
        let long_jump = mirror.next_int_bounded(601) + 600;
        let ram = mirror.next_int_bounded(5401) + 600;
        let screaming = mirror.next_double() < 0.02;
        let horn_roll = mirror.next_float() < 0.1;
        let horn_left = horn_roll.then(|| mirror.next_boolean());
        // The ageable part draws no baby roll for the group's first member, then the mob
        // part's follow-range triangle and left-handed float.
        mirror.triangle(0.0, 0.114_850_000_000_000_01);
        mirror.next_float();
        spawn::finalize_spawn(&mut world, &mut goat, SpawnReason::Natural, &mut group);
        let crate::entity::EntityKind::Mob(mob) = &goat.kind else {
            panic!("not a mob")
        };
        let Species::Goat(data) = &mob.species else {
            panic!("not a goat")
        };
        assert_eq!(data.screaming, screaming, "seed {seed}");
        match horn_left {
            Some(left) => {
                assert_eq!(data.has_left_horn, !left, "seed {seed}");
                assert_eq!(data.has_right_horn, left, "seed {seed}");
            }
            None => {
                assert!(data.has_left_horn && data.has_right_horn, "seed {seed}");
            }
        }
        let brain = mob.ai.as_deref().unwrap().brain.as_deref().unwrap();
        assert_eq!(
            brain.memories.int(MemoryId::LongJumpCooldownTicks),
            Some(long_jump)
        );
        assert_eq!(brain.memories.int(MemoryId::RamCooldownTicks), Some(ram));
        assert_eq!(
            world.context().random.next_long(),
            mirror.next_long(),
            "seed {seed}: the level random is exactly where the draws leave it"
        );
    }
}

#[test]
fn m11d_gt_goat_spawn_rule_needs_a_goat_floor() {
    let mut world = MemoryWorld::new();
    let grass = plank_data::blocks::default_state("minecraft:grass_block").unwrap();
    world.put(plank_types::BlockPos::new(0, 63, 0), grass);
    assert!(check_spawn_rules(
        &world,
        SpawnReason::Natural,
        plank_types::BlockPos::new(0, 64, 0)
    ));
    let stone = plank_data::blocks::default_state("minecraft:dirt").unwrap();
    world.put(plank_types::BlockPos::new(0, 63, 0), stone);
    assert!(!check_spawn_rules(
        &world,
        SpawnReason::Natural,
        plank_types::BlockPos::new(0, 64, 0)
    ));
}

#[test]
fn m11d_gt_goat_milks_an_adult_with_a_bucket() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:goat", AT);
    let mut player = crate::world::PlayerFacts::standing(1, Vec3::new(9.0, 64.0, 8.5));
    player.hands[0] = item("minecraft:bucket");
    world.add_player(player);
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    assert_eq!(
        interact(&mut cx, 1, Hand::Main),
        InteractionResult::Success(SwingSource::Client)
    );
    // A baby is not milked.
    if let Some(ageable) = &mut cx.mob_mut().mob.ageable {
        ageable.age = -24000;
    }
    assert_eq!(interact(&mut cx, 1, Hand::Main), InteractionResult::Pass);
}

/// The child's screaming flag is the chosen parent's or the 2% roll; the cooldowns come from
/// `L` after the constructor. The double is drawn only when the chosen parent is not
/// screaming.
#[test]
fn m11d_gt_goat_breeding_screaming_chance() {
    use crate::entity::mob::breeding;
    use crate::loot::random::LegacyRandom;

    for seed in 0..16 {
        let mut world = MemoryWorld::new();
        let a = world.add_mob("minecraft:goat", AT);
        let b = world.add_mob("minecraft:goat", Vec3::new(10.5, 64.0, 8.5));
        for (id, screaming) in [(a, seed % 2 == 0), (b, seed % 3 == 0)] {
            if let crate::entity::EntityKind::Mob(mob) =
                &mut world.context().entities.get_mut(id).unwrap().kind
                && let Species::Goat(data) = &mut mob.species
            {
                data.screaming = screaming;
            }
        }
        let (screaming_a, screaming_b) =
            match (&mob_of(&world, a).species, &mob_of(&world, b).species) {
                (Species::Goat(first), Species::Goat(second)) => {
                    (first.screaming, second.screaming)
                }
                _ => panic!("not goats"),
            };
        world.context().random = LegacyRandom::new(i64::from(seed));
        let mut mirror = LegacyRandom::new(i64::from(seed));
        let long_jump = mirror.next_int_bounded(601) + 600;
        let ram = mirror.next_int_bounded(5401) + 600;
        let first = mirror.next_boolean();
        let parent = if first { screaming_a } else { screaming_b };
        let screaming = parent || mirror.next_double() < 0.02;
        let mut players = NoPlayers;
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id: a,
        };
        let child = breeding::spawn_child(&mut cx, b).expect("a child");
        let child_mob = mob_of(&world, child);
        let Species::Goat(data) = &child_mob.species else {
            panic!("not a goat")
        };
        assert_eq!(data.screaming, screaming, "seed {seed}");
        let brain = child_mob.ai.as_deref().unwrap().brain.as_deref().unwrap();
        assert_eq!(
            brain.memories.int(MemoryId::LongJumpCooldownTicks),
            Some(long_jump)
        );
        assert_eq!(brain.memories.int(MemoryId::RamCooldownTicks), Some(ram));
        assert_eq!(world.context().random.next_long(), mirror.next_long());
    }
}

#[test]
fn m11d_gt_goat_drops_one_horn() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:goat", AT);
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    assert!(drop_horn(&mut cx));
    let data = goat_data(&cx).unwrap();
    assert_ne!(data.has_left_horn, data.has_right_horn, "one horn went");
    let horns = cx
        .world
        .context_ref()
        .entities
        .iter()
        .filter_map(|entity| match &entity.kind {
            crate::entity::EntityKind::Item(stack)
                if stack.stack().item() == item("minecraft:goat_horn") =>
            {
                Some(())
            }
            _ => None,
        })
        .count();
    assert_eq!(horns, 1);
    // The last horn goes, then nothing is left.
    assert!(drop_horn(&mut cx));
    assert!(!drop_horn(&mut cx));
}

#[test]
fn m11d_gt_goat_sounds_follow_the_screaming_flag() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:goat", AT);
    let normal = sounds(mob_of(&world, id));
    assert_eq!(
        normal.ambient,
        crate::entity::mob::sounds::sound_id("minecraft:entity.goat.ambient")
    );
    assert_eq!(
        normal.step,
        crate::entity::mob::sounds::sound_id("minecraft:entity.goat.step")
    );
    if let crate::entity::EntityKind::Mob(mob) =
        &mut world.context().entities.get_mut(id).unwrap().kind
        && let Species::Goat(data) = &mut mob.species
    {
        data.screaming = true;
    }
    let screaming = sounds(mob_of(&world, id));
    assert_eq!(
        screaming.ambient,
        crate::entity::mob::sounds::sound_id("minecraft:entity.goat.screaming.ambient")
    );
    assert_eq!(
        screaming.hurt,
        crate::entity::mob::sounds::sound_id("minecraft:entity.goat.screaming.hurt")
    );
}

#[test]
fn m11d_gt_goat_brain_spec_shape() {
    use crate::entity::ai::brain::activity::Activity;
    use crate::entity::ai::brain::sensor::SensorKind;

    let spec = ai::brain_spec(goat_type());
    assert_eq!(
        spec.sensors,
        [
            SensorKind::NearestLivingEntities,
            SensorKind::NearestPlayers,
            SensorKind::NearestItems,
            SensorKind::NearestAdult,
            SensorKind::HurtBy,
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
            Activity::LongJump,
            Activity::Ram,
        ]
    );
    let brain = crate::entity::ai::brain::Brain::new(
        &spec,
        &mut crate::util::java_random::JavaRandom::new(0),
    );
    for memory in [
        MemoryId::LongJumpCooldownTicks,
        MemoryId::RamCooldownTicks,
        MemoryId::RamTarget,
        MemoryId::TemptingPlayer,
        MemoryId::NearestVisibleLivingEntities,
    ] {
        assert!(brain.memories.is_registered(memory), "{memory:?}");
    }
    assert_eq!(
        brain.active().collect::<Vec<_>>(),
        [Activity::Core, Activity::Idle]
    );
}

#[test]
fn m11d_gt_goat_ram_target_charges_and_cools_down() {
    use crate::entity::ai::brain::behaviors::goat::RamTarget;
    use crate::entity::ai::brain::memory::{Memories, MemoryValue};

    let mut h = crate::entity::ai::test_support::Harness::new("minecraft:goat", AT);
    let mut memories = Memories::default();
    for memory in [
        MemoryId::RamCooldownTicks,
        MemoryId::RamTarget,
        MemoryId::WalkTarget,
    ] {
        memories.register(memory);
    }
    // The ram target is one block north-east of the goat.
    memories.set(
        MemoryId::RamTarget,
        MemoryValue::Vec(Vec3::new(8.0, 64.0, 9.0)),
    );
    let mut behavior = RamTarget {
        ram_direction: Vec3::ZERO,
    };
    h.run(|cx| assert!(behavior.check_extra_start_conditions(cx, &mut memories)));
    h.run(|cx| behavior.start(cx, &mut memories, 0));
    assert!(memories.has(MemoryId::WalkTarget));
    assert!(behavior.ram_direction.z < 0.0);
    let target = h
        .world
        .add_mob("minecraft:villager", Vec3::new(8.5, 64.0, 8.5));
    h.run(|cx| behavior.tick(cx, &mut memories, 1));
    // The hit ended the ram: the cooldown is set and the ram target forgotten.
    assert!(memories.has(MemoryId::RamCooldownTicks));
    assert!(!memories.has(MemoryId::RamTarget));
    let health = match &h.world.context_ref().entities.get(target).unwrap().kind {
        crate::entity::EntityKind::Mob(mob) => mob.living.health,
        _ => panic!("not a mob"),
    };
    assert!(health < 20.0, "the villager was hurt: {health}");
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

/// The goat's `A`, `N` and `S` lines hash to `mobdata_d.digest`.
#[test]
fn m11d_gt_goat_mobdata_lines_match_the_oracle() {
    use crate::entity::mob::tests::{a_line, spawn_line};
    const DIGEST: &str = include_str!("../../../ai/testdata/mobdata_d.digest");
    let mut failures = Vec::new();
    let mut checked = 0;
    for entry in DIGEST.lines() {
        let Some((key, expected)) = entry.rsplit_once(' ') else {
            continue;
        };
        let parts: Vec<&str> = key.split(' ').collect();
        if parts.get(1) != Some(&"goat") {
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
    assert_eq!(checked, 20, "the A, N and S lines of the goat");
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

/// The goat's `R` lines in the `ds_` fixtures hash to `spawn_d.digest`.
#[test]
fn m11d_gt_goat_spawn_lines_match_the_oracle() {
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
                .filter(|name| matches!(*name, "goat"))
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
    assert_eq!(checked, 6, "goat, 3 fixture cases, 2 seeds");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// With one horn left there is no side draw: the motion's three draws (x, y, z) start
/// from the seed. With both horns the side draw comes first and decides the cleared side.
#[test]
fn m11d_gt_goat_horn_motion_draws_follow_the_side_rule() {
    use crate::util::java_random::JavaRandom;

    fn between(random: &mut JavaRandom, min: f32, max: f32) -> f64 {
        f64::from(min + random.next_float() * (max - min))
    }
    fn horn_motion(world: &MemoryWorld) -> Vec3 {
        world
            .context_ref()
            .entities
            .iter()
            .find_map(|entity| match &entity.kind {
                crate::entity::EntityKind::Item(stack)
                    if stack.stack().item() == item("minecraft:goat_horn") =>
                {
                    Some(entity.base.motion)
                }
                _ => None,
            })
            .expect("the horn item")
    }
    fn set_horns(world: &mut MemoryWorld, id: i32, mut f: impl FnMut(&mut GoatData)) {
        let entity = world.context().entities.get_mut(id).unwrap();
        let crate::entity::EntityKind::Mob(mob) = &mut entity.kind else {
            panic!("a mob");
        };
        let Species::Goat(data) = &mut mob.species else {
            panic!("a goat");
        };
        f(data);
    }
    // One horn: no boolean draw before the motion.
    {
        let mut world = MemoryWorld::new();
        let id = world.add_mob("minecraft:goat", AT);
        set_horns(&mut world, id, |data| data.has_right_horn = false);
        world.context().entity_random = JavaRandom::new(4242);
        let mut reference = JavaRandom::new(4242);
        let expected = Vec3::new(
            between(&mut reference, -0.2, 0.2),
            between(&mut reference, 0.3, 0.7),
            between(&mut reference, -0.2, 0.2),
        );
        let mut players = NoPlayers;
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        assert!(drop_horn(&mut cx));
        let data = goat_data(&cx).unwrap();
        assert!(!data.has_left_horn && !data.has_right_horn);
        assert_eq!(horn_motion(&world), expected);
    }
    // Both horns: the boolean draw comes first, true clearing the left horn.
    {
        let mut world = MemoryWorld::new();
        let id = world.add_mob("minecraft:goat", AT);
        world.context().entity_random = JavaRandom::new(4242);
        let mut reference = JavaRandom::new(4242);
        let dropped_left = reference.next_boolean();
        let expected = Vec3::new(
            between(&mut reference, -0.2, 0.2),
            between(&mut reference, 0.3, 0.7),
            between(&mut reference, -0.2, 0.2),
        );
        let mut players = NoPlayers;
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        assert!(drop_horn(&mut cx));
        let data = goat_data(&cx).unwrap();
        assert_eq!(data.has_left_horn, !dropped_left);
        assert_eq!(data.has_right_horn, dropped_left);
        assert_eq!(horn_motion(&world), expected);
    }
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

/// Runs one ram tick on a ram target one block away, with `players` as the players.
fn ram_once(
    h: &mut crate::entity::ai::test_support::Harness,
    players: &mut crate::world::memory::MemoryPlayers,
) {
    use crate::entity::ai::AiCx;
    use crate::entity::ai::brain::behaviors::goat::RamTarget;
    use crate::entity::ai::brain::memory::{Memories, MemoryValue};
    use crate::entity::mob::MobCtx;

    let mut memories = Memories::default();
    for memory in [
        MemoryId::RamCooldownTicks,
        MemoryId::RamTarget,
        MemoryId::WalkTarget,
    ] {
        memories.register(memory);
    }
    memories.set(
        MemoryId::RamTarget,
        MemoryValue::Vec(Vec3::new(8.0, 64.0, 9.0)),
    );
    let mut behavior = RamTarget {
        // The goat rams southwards: `knockback` pushes against this direction.
        ram_direction: Vec3::new(0.0, 0.0, -1.0),
    };
    let mut mob = MobCtx {
        world: &mut h.world,
        players,
        id: h.id,
    };
    let mut cx = AiCx {
        mob: &mut mob,
        nav: &mut h.nav,
        moves: &mut h.moves,
        look: &mut h.look,
        jump: &mut h.jump,
        sensing: &mut h.sensing,
    };
    behavior.tick(&mut cx, &mut memories, 1);
    assert!(memories.has(MemoryId::RamCooldownTicks), "the ram hit");
}

/// `RamTarget` hurts with `mob_attack_no_aggro`: the victim does not remember the goat.
#[test]
fn a_ram_is_a_no_aggro_hit() {
    for victim in ["minecraft:iron_golem", "minecraft:zombified_piglin"] {
        let mut h = crate::entity::ai::test_support::Harness::new("minecraft:goat", AT);
        let target = h.world.add_mob(victim, AT);
        ram_once(&mut h, &mut crate::world::memory::MemoryPlayers::new());
        let crate::entity::EntityKind::Mob(mob) =
            &h.world.context_ref().entities.get(target).unwrap().kind
        else {
            panic!("not a mob")
        };
        let (source, _) = mob.living.last_damage.as_ref().unwrap();
        assert_eq!(source.kind, "minecraft:mob_attack_no_aggro", "{victim}");
        assert_eq!(mob.mob.last_hurt_by_mob, None, "{victim}");
    }
}

/// A player blocking towards the goat is pushed half as far by the ram.
#[test]
fn a_blocked_ram_pushes_half_as_far() {
    use crate::interaction::place_context::Hand;
    use crate::world::PlayerFacts;
    use crate::world::memory::MemoryPlayers;

    let pushed = |blocking: bool| {
        let mut h = crate::entity::ai::test_support::Harness::new("minecraft:goat", AT);
        h.world.context().environment.difficulty = 2;
        let facts = PlayerFacts::standing(5, Vec3::new(AT.x, AT.y, AT.z + 0.4));
        h.world.add_player(facts);
        let mut players = MemoryPlayers::new();
        players.add(facts);
        let player = players.get_mut(5).unwrap();
        // Facing the goat, which stands to the north.
        player.yaw = 180.0;
        if blocking {
            let shield = plank_items::ItemStack::of(
                plank_items::ItemId::from_name("minecraft:shield").unwrap(),
                1,
            );
            player.state.use_state.start(Hand::Main, shield, 72_000);
            player.state.use_state.remaining -= 10;
        }
        ram_once(&mut h, &mut players);
        let motion = players.get(5).unwrap().motion;
        motion.x.hypot(motion.z)
    };
    let (open, blocked) = (pushed(false), pushed(true));
    assert!(blocked > 0.0 && blocked < open * 0.5, "{blocked} vs {open}");
}

#[test]
fn a_goat_in_a_protected_cell_is_not_milked() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:goat", AT);
    let mut player = crate::world::PlayerFacts::standing(1, Vec3::new(9.0, 64.0, 8.5));
    player.hands[0] = item("minecraft:bucket");
    player.spawn_protection = Some(crate::interaction::rules::SpawnProtection {
        spawn: plank_types::BlockPos::new(8, 64, 8),
        radius: 16,
        any_ops: true,
        is_op: false,
        in_spawn_dimension: true,
    });
    world.add_player(player);
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    assert_eq!(interact(&mut cx, 1, Hand::Main), InteractionResult::Pass);
}

/// `RamTarget.start` walks to the block of the ram target, whose centre the ram target at its
/// edge is never near: the ram goes on until the goat hits something or gives up.
#[test]
fn a_ram_goes_on_until_it_hits() {
    use crate::entity::ai::brain::behaviors::goat::RamTarget;
    use crate::entity::ai::brain::memory::{Memories, MemoryValue};

    let mut h = crate::entity::ai::test_support::Harness::new("minecraft:goat", AT);
    let mut memories = Memories::default();
    for memory in [
        MemoryId::RamCooldownTicks,
        MemoryId::RamTarget,
        MemoryId::WalkTarget,
    ] {
        memories.register(memory);
    }
    // The near edge of the block that a target six blocks to the east stands in.
    memories.set(
        MemoryId::RamTarget,
        MemoryValue::Vec(Vec3::new(15.0, 64.0, 8.5)),
    );
    let mut behavior = RamTarget {
        ram_direction: Vec3::ZERO,
    };
    h.run(|cx| behavior.start(cx, &mut memories, 0));
    for time in 1..=3 {
        h.run(|cx| behavior.tick(cx, &mut memories, time));
        assert!(
            memories.has(MemoryId::RamTarget),
            "the ram ended at tick {time}"
        );
    }
    assert!(!memories.has(MemoryId::RamCooldownTicks));
}
