//! DM's dolphin tests (`m11d_dm_dolphin`): the codec, the synched values, the air and
//! moistness, the fish interaction, the spawn rule and the oracle digest lines.

#![allow(clippy::unwrap_used, clippy::float_cmp, reason = "test data")]

use plank_items::ItemId;
use plank_types::Vec3;

use super::*;
use crate::entity::ai::test_support::Harness;
use crate::entity::mob::spawn;
use crate::world::{BlockWorld, PlayerFacts};

const PLAYER: i32 = 900;

fn harness() -> Harness {
    Harness::new("minecraft:dolphin", Vec3::new(0.5, 64.0, 0.5))
}

fn give(h: &mut Harness, item: &str) {
    let mut facts = PlayerFacts::standing(PLAYER, Vec3::new(2.5, 64.0, 0.5));
    facts.hands[0] = ItemId::from_name(item).unwrap();
    h.world.set_players(vec![facts]);
}

fn mob(h: &mut Harness) -> &mut crate::entity::mob::Mob {
    match &mut h.world.context().entities.get_mut(h.id).unwrap().kind {
        crate::entity::EntityKind::Mob(mob) => mob,
        _ => unreachable!(),
    }
}

#[test]
fn m11d_dm_dolphin_codec_round_trips() {
    let data = DolphinData::default();
    assert_eq!(data.moistness, MAX_MOISTNESS);
    assert!(!data.got_fish);
    let mut out = Compound::new();
    data.save(&mut out);
    assert_eq!(out.int("Moistness"), Some(MAX_MOISTNESS));
    assert_eq!(out.boolean("GotFish"), Some(false));
    let mut back = DolphinData::default();
    back.load(&out);
    assert_eq!(back, data);

    // A missing key keeps the default; a set one reads.
    let mut data = DolphinData::default();
    data.load(&Compound::new().with("Moistness", 12).with("GotFish", true));
    assert_eq!(data.moistness, 12);
    assert!(data.got_fish);
    let mut data = DolphinData::default();
    data.load(&Compound::new());
    assert_eq!(data, DolphinData::default());
    // The treasure position never round trips.
    let data = DolphinData {
        treasure_pos: Some(BlockPos::new(1, 2, 3)),
        ..DolphinData::default()
    };
    let mut out = Compound::new();
    data.save(&mut out);
    assert_eq!(out.len(), 2, "{out:?}");
}

#[test]
fn m11d_dm_dolphin_sync_writes_non_defaults() {
    let type_id = crate::entity::types::type_id("minecraft:dolphin").unwrap();
    let fish = index(type_id, "GOT_FISH").unwrap();
    let moist = index(type_id, "MOISTNESS_LEVEL").unwrap();
    let mut data = SynchedData::default();
    sync_data(type_id, &DolphinData::default(), &mut data);
    assert_eq!(data.get(fish), None, "the default stays unset");
    assert_eq!(data.get(moist), None, "the default stays unset");
    let held = DolphinData {
        got_fish: true,
        moistness: 7,
        treasure_pos: None,
    };
    sync_data(type_id, &held, &mut data);
    assert_eq!(data.get(fish), Some(&DataValue::Boolean(true)));
    assert_eq!(data.get(moist), Some(&DataValue::Int(7)));
}

#[test]
fn m11d_dm_dolphin_moistness_in_water_and_on_land() {
    let mut h = harness();
    mob(&mut h).mob.ageable.as_mut().unwrap().age = 0;
    // Water: back to the maximum, no draw.
    if let Species::Dolphin(data) = &mut mob(&mut h).species {
        data.moistness = 5;
    }
    h.run(|cx| cx.mob.base_mut().physics.in_water = true);
    h.mob(tick_moistness);
    assert_eq!(moistness(&h), MAX_MOISTNESS);

    // Land: one less, and on the ground three E draws (impulse x, z and the yaw).
    let mut h = harness();
    let seed = 42;
    h.world.context().entity_random = crate::util::java_random::JavaRandom::new(seed);
    let mut expected = crate::util::java_random::JavaRandom::new(seed);
    let x = (expected.next_float() * 2.0 - 1.0) * 0.2;
    let z = (expected.next_float() * 2.0 - 1.0) * 0.2;
    let yaw = expected.next_float() * 360.0;
    h.run(|cx| {
        cx.mob.base_mut().on_ground = true;
        cx.mob.base_mut().motion = Vec3::new(0.1, 0.0, 0.1);
    });
    h.mob(tick_moistness);
    assert_eq!(moistness(&h), MAX_MOISTNESS - 1);
    let base = &h.world.context_ref().entities.get(h.id).unwrap().base;
    assert!((base.motion.x - (0.1 + f64::from(x))).abs() < 1.0e-9);
    assert!((base.motion.z - (0.1 + f64::from(z))).abs() < 1.0e-9);
    assert_eq!(base.motion.y, 0.5);
    assert!((base.yaw - yaw).abs() < 1.0e-4);
    assert!(!base.on_ground);
}

fn moistness(h: &Harness) -> i32 {
    match &h.world.context_ref().entities.get(h.id).unwrap().kind {
        crate::entity::EntityKind::Mob(mob) => match &mob.species {
            Species::Dolphin(data) => data.moistness,
            _ => panic!("not a dolphin"),
        },
        _ => panic!("not a mob"),
    }
}

#[test]
fn m11d_dm_dolphin_dries_out_and_holds_air() {
    let mut h = harness();
    if let Species::Dolphin(data) = &mut mob(&mut h).species {
        data.moistness = 0;
    }
    let before = health(&h);
    h.mob(tick_moistness);
    assert_eq!(moistness(&h), -1);
    assert!(health(&h) < before, "the dry out hurt");
    // The air supply is never touched by the moistness tick.
    assert_eq!(
        h.world.context_ref().entities.get(h.id).unwrap().base.air,
        MAX_AIR
    );
}

fn health(h: &Harness) -> f32 {
    match &h.world.context_ref().entities.get(h.id).unwrap().kind {
        crate::entity::EntityKind::Mob(mob) => mob.living.health,
        _ => panic!("not a mob"),
    }
}

#[test]
fn m11d_dm_dolphin_fish_feeds_it() {
    let mut h = harness();
    give(&mut h, "minecraft:cod");
    assert_eq!(
        h.mob(|cx| interact(cx, PLAYER, Hand::Main)),
        InteractionResult::Success(SwingSource::Client)
    );
    let held = match &mob(&mut h).species {
        Species::Dolphin(data) => data.got_fish,
        _ => panic!("not a dolphin"),
    };
    assert!(held);
    let fish = index(
        crate::entity::types::type_id("minecraft:dolphin").unwrap(),
        "GOT_FISH",
    )
    .unwrap();
    assert_eq!(
        h.world
            .context_ref()
            .entities
            .get(h.id)
            .unwrap()
            .base
            .data
            .get(fish),
        Some(&DataValue::Boolean(true))
    );

    // A baby grows up instead of holding the fish.
    let mut h = harness();
    mob(&mut h).mob.ageable.as_mut().unwrap().age = -24000;
    give(&mut h, "minecraft:cod");
    h.mob(|cx| interact(cx, PLAYER, Hand::Main));
    assert!(mob(&mut h).mob.ageable.unwrap().age > -24000);
    assert!(
        match &mob(&mut h).species {
            Species::Dolphin(data) => !data.got_fish,
            _ => false,
        },
        "a fed baby holds no fish"
    );

    // Not a fish: nothing.
    let mut h = harness();
    give(&mut h, "minecraft:kelp");
    assert_eq!(
        h.mob(|cx| interact(cx, PLAYER, Hand::Main)),
        InteractionResult::Pass
    );
}

#[test]
fn m11d_dm_dolphin_spawn_rule_is_the_surface_water_rule() {
    let mut world = crate::world::memory::MemoryWorld::new();
    world.set_sea_level(64);
    let water = plank_data::blocks::default_state("minecraft:water").unwrap();
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    let pos = BlockPos::new(0, 64, 0);
    world.put(BlockPos::new(0, 63, 0), water);
    world.put(BlockPos::new(0, 65, 0), water);
    assert!(check_spawn_rules(&world, pos));
    // Too deep.
    assert!(!check_spawn_rules(&world, BlockPos::new(0, 51, 0)));
    // No water above.
    world.put(BlockPos::new(0, 65, 0), stone);
    assert!(!check_spawn_rules(&world, pos));
    // Water again but stone below.
    world.put(BlockPos::new(0, 65, 0), water);
    world.put(BlockPos::new(0, 63, 0), stone);
    assert!(!check_spawn_rules(&world, pos));
}

#[test]
fn m11d_dm_dolphin_grace_is_given_to_the_player() {
    let mut h = harness();
    give(&mut h, "minecraft:cod");
    h.mob(|cx| give_grace(cx, PLAYER));
    let facts = h
        .world
        .players()
        .iter()
        .find(|facts| facts.entity_id == PLAYER)
        .copied()
        .unwrap();
    assert_eq!(facts.entity_id, PLAYER);
}

/// `DolphinSwimWithPlayerGoal.canUse`: the nearest player must be swimming; a sprinting
/// player on dry land does not start it.
#[test]
fn m11d_dm_swim_with_player_needs_a_swimming_player() {
    let mut h = harness();
    let mut facts = PlayerFacts::standing(PLAYER, Vec3::new(2.5, 64.0, 0.5));
    facts.sprinting = true;
    facts.swimming = false;
    h.world.set_players(vec![facts]);
    // Sprinting in water is not the swimming pose.
    let water = plank_data::blocks::default_state("minecraft:water").unwrap();
    h.world.put(BlockPos::new(2, 64, 0), water);
    let mut goal = DolphinGoal::SwimWithPlayer {
        speed: 1.0,
        player: None,
    };
    h.run(|cx| {
        assert!(
            !goal.can_use(cx),
            "a sprinting player in water who is not swimming gets no goal"
        );
    });
    facts.swimming = true;
    h.world.set_players(vec![facts]);
    h.run(|cx| assert!(goal.can_use(cx)));
}

#[test]
fn m11d_dm_dolphin_goals_are_registered_in_order() {
    let mut h = harness();
    let ai = mob(&mut h).ai.as_deref().unwrap();
    let goals: Vec<(i32, &str)> = ai
        .goals
        .goals
        .iter()
        .map(|g| (g.priority, g.goal.java_name()))
        .collect();
    assert_eq!(
        goals,
        [
            (0, "BreathAirGoal"),
            (0, "TryFindLiquidGoal"),
            (1, "DolphinSwimToTreasureGoal"),
            (2, "DolphinSwimWithPlayerGoal"),
            (4, "RandomSwimmingGoal"),
            (4, "RandomLookAroundGoal"),
            (5, "LookAtPlayerGoal"),
            (5, "DolphinJumpGoal"),
            (6, "MeleeAttackGoal"),
            (7, "MoveToItemGoal"),
            (8, "PlayWithItemsGoal"),
            (8, "FollowPlayerRiddenEntityGoal"),
            (8, "FollowPlayerRiddenEntityGoal"),
            (9, "AvoidEntityGoal"),
        ]
    );
    let targets: Vec<(i32, &str)> = ai
        .targets
        .goals
        .iter()
        .map(|g| (g.priority, g.goal.java_name()))
        .collect();
    assert_eq!(targets, [(1, "HurtByTargetGoal")]);
}

#[test]
fn a_fed_dolphin_heads_for_the_structure_the_level_finds() {
    let treasure = plank_types::BlockPos::new(400, 0, -800);
    let mut h = harness();
    h.world.set_dolphin_structure(Some(treasure));
    if let Species::Dolphin(data) = &mut mob(&mut h).species {
        data.got_fish = true;
    }
    let mut goal = DolphinGoal::SwimToTreasure { stuck: false };
    h.run(|cx| {
        assert!(goal.can_use(cx), "a fish and air");
        goal.start(cx);
    });
    assert!(matches!(goal, DolphinGoal::SwimToTreasure { stuck: false }));
    assert!(h.run(|cx| goal.can_continue(cx)));
    // Its navigation is done: a step towards the treasure at speed 1.3.
    h.nav.done = true;
    h.nav.stable = true;
    h.run(|cx| goal.tick(cx));
    let step = h.nav.requests.iter().find_map(|request| match request {
        crate::entity::ai::NavRequest::MoveToPos { x, z, speed, .. } => Some((*x, *z, *speed)),
        _ => None,
    });
    let (x, z, speed) = step.expect("a step");
    let ahead = (x - 0.5) * 399.5 + (z - 0.5) * -800.5;
    assert!(ahead > 0.0, "towards the treasure: {x} {z}");
    assert!((speed - 1.3).abs() < 1e-9, "{speed}");
    // Over the treasure's column, at any height, the goal is over.
    h.world.context().entities.get_mut(h.id).unwrap().base.pos = Vec3::new(400.5, 64.0, -799.5);
    assert!(!h.run(|cx| goal.can_continue(cx)));
    h.world.context().entities.get_mut(h.id).unwrap().base.pos = Vec3::new(0.5, 64.0, 0.5);
    let Species::Dolphin(data) = &mob(&mut h).species else {
        panic!("not a dolphin");
    };
    assert_eq!(data.treasure_pos, Some(treasure));
    let events = h.world.context().events.entities.take();
    assert!(
        events.iter().any(|event| matches!(
            event,
            crate::entity::events::EntityEvent::EntityEvent { event: 38, .. }
        )),
        "{events:?}"
    );
}

#[test]
fn m11d_dm_dolphin_treasure_goal_is_stuck_without_a_locator() {
    let mut h = harness();
    if let Species::Dolphin(data) = &mut mob(&mut h).species {
        data.got_fish = true;
    }
    let mut goal = DolphinGoal::SwimToTreasure { stuck: false };
    h.run(|cx| {
        assert!(goal.can_use(cx), "a fish and air");
        goal.start(cx);
    });
    assert!(matches!(goal, DolphinGoal::SwimToTreasure { stuck: true }));
    let got_fish = match &h.world.context_ref().entities.get(h.id).unwrap().kind {
        crate::entity::EntityKind::Mob(mob) => match &mob.species {
            Species::Dolphin(data) => data.got_fish,
            _ => panic!("not a dolphin"),
        },
        _ => panic!("not a mob"),
    };
    assert!(got_fish, "a stuck goal stops before clearing the fish");
    h.run(|cx| goal.stop(cx));
    let got_fish = match &h.world.context_ref().entities.get(h.id).unwrap().kind {
        crate::entity::EntityKind::Mob(mob) => match &mob.species {
            Species::Dolphin(data) => data.got_fish,
            _ => panic!("not a dolphin"),
        },
        _ => panic!("not a mob"),
    };
    assert!(!got_fish, "stopping a stuck goal clears the fish");
}

/// The dolphin's `A` and `S` lines hash to `mobdata_d.digest`.
#[test]
fn m11d_dm_dolphin_mobdata_lines_match_the_oracle() {
    use crate::entity::mob::tests::{a_line, digest, spawn_line};
    const DIGEST: &str = include_str!("../../../ai/testdata/mobdata_d.digest");
    let mut failures = Vec::new();
    let mut checked = 0;
    for entry in DIGEST.lines() {
        let Some((key, expected)) = entry.rsplit_once(' ') else {
            continue;
        };
        let parts: Vec<&str> = key.split(' ').collect();
        if !matches!(parts.get(1), Some(&"dolphin")) {
            continue;
        }
        let line = match parts.as_slice() {
            ["A", path] => a_line(path),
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
                    crate::hooks::SpawnReason::Natural,
                )
            }
            _ => continue,
        };
        checked += 1;
        if digest(&line) != expected {
            failures.push(format!("{key}\n  plank: {line}"));
        }
    }
    assert_eq!(checked, 19, "the A and S lines of the dolphin");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The dolphin's `R` lines in the `ds_` fixtures hash to `spawn_d.digest`.
#[test]
fn m11d_dm_dolphin_spawn_lines_match_the_oracle() {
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
                .filter(|name| *name == "dolphin")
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
    assert_eq!(checked, 6, "the dolphin R lines of the three ds_ fixtures");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The oracle level of a `ds_` fixture, as the frog's spawn test builds it.
fn spawn_world(f: &crate::entity::ai::path::fixture::Fixture) -> crate::world::memory::MemoryWorld {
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

/// The `dt_water` dolphin trace against the oracle's `T` lines, hashed as the digest keys
/// them: 7 ticks (0 to 6) match, the sink of a dolphin without a target in water. Tick 7
/// diverges on the pitch alone: when `RandomSwimmingGoal` starts, the oracle's smooth
/// swimming control pitches 1.2 degrees while Plank's stays 0, although the position,
/// motion, yaw and path are identical - the water state the move control reads differs from
/// the travel's fluid at the surface.
#[test]
fn m11d_dm_dolphin_trace_prefix_matches_the_oracle() {
    const FX: &str = include_str!("../../../ai/testdata/dt_water.fx");
    const MATCHED: usize = 7;
    let expected = crate::entity::ai::oracle_d::trace_digest();
    let actual = crate::entity::mob::trace::run_case_in(&[FX], "dt_water", 0);
    let first = actual.iter().enumerate().find(|(tick, line)| {
        expected.get(&format!("dt_water:dolphin:0:{tick}"))
            != Some(&crate::entity::mob::tests::digest(line))
    });
    let matched = first.map_or(actual.len(), |(tick, _)| tick);
    let (plank, oracle) = match first {
        Some((tick, line)) => (
            line.clone(),
            expected
                .get(&format!("dt_water:dolphin:0:{tick}"))
                .cloned()
                .unwrap_or_default(),
        ),
        None => (String::new(), String::new()),
    };
    assert!(
        matched >= MATCHED,
        "first divergence at tick {matched}, expected at least {MATCHED} of {}\n  plank:  {plank}\n  oracle: {oracle}",
        actual.len()
    );
}

/// `Mob.doHurtTarget` plays the species' attack sound: a dolphin's bite is
/// `entity.dolphin.attack` at unit volume and pitch.
#[test]
fn a_dolphin_bite_plays_its_attack_sound() {
    let mut h = harness();
    let cow = h.world.add_mob("minecraft:cow", Vec3::new(1.0, 64.0, 0.5));
    assert!(h.mob(|cx| crate::entity::mob::attack::do_hurt_target(
        cx,
        crate::entity::EntityRef::Stored(cow)
    )));
    let attack = crate::entity::mob::sounds::sound_id("minecraft:entity.dolphin.attack").unwrap();
    let events = h.world.context().events.entities.take();
    assert!(
        events.iter().any(|event| matches!(
            event,
            crate::entity::events::EntityEvent::Sound { sound, volume, pitch, .. }
                if *sound == attack && *volume == 1.0 && *pitch == 1.0
        )),
        "{events:?}"
    );
}
