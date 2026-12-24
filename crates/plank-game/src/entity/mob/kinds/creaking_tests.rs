//! The creaking's tests: the species codec, the brain shape and the oracle lines.

use plank_nbt::Compound;
use plank_types::{BlockPos, Vec3};

use super::*;
use crate::entity::ai::brain::memory::{MemoryId, MemoryStatus};
use crate::entity::mob::species::Species;
use crate::util::java_random::JavaRandom;
use crate::world::memory::MemoryWorld;

fn type_of(name: &str) -> i32 {
    crate::entity::types::type_id(&format!("minecraft:{name}")).unwrap()
}

fn mob_of(world: &MemoryWorld, id: i32) -> &Mob {
    match &world.context_ref().entities.get(id).unwrap().kind {
        EntityKind::Mob(mob) => mob,
        _ => panic!("not a mob"),
    }
}

fn mob_mut(world: &mut MemoryWorld, id: i32) -> &mut Mob {
    match &mut world.context().entities.get_mut(id).unwrap().kind {
        EntityKind::Mob(mob) => mob,
        _ => panic!("not a mob"),
    }
}

fn data(world: &MemoryWorld, id: i32) -> CreakingData {
    mob_of(world, id).species.creaking().cloned().unwrap()
}

// =============================================================================================
// Species and codec
// =============================================================================================

#[test]
fn m11c2_ck_species_maps_and_round_trips() {
    let species = Species::for_type(type_of("creaking"));
    assert!(species.is_c2());
    assert!(!species.is_c1());
    assert!(species.is_monster());
    assert!(species.has_runtime_codec());
    assert!(species.creaking().is_some());
    assert_eq!(species, Species::Creaking(CreakingData::default()));
    // The default is the synched data's: it may move, inactive, no home.
    let data = CreakingData::default();
    assert!(data.can_move && !data.is_active && !data.is_tearing_down);
    assert_eq!(data.home_pos, None);
    // home_pos round-trips; without one nothing is saved.
    let mut out = Compound::new();
    data.save(&mut out);
    assert!(out.is_empty());
    let data = CreakingData {
        home_pos: Some(BlockPos::new(3, -60, 7)),
        ..CreakingData::default()
    };
    let mut out = Compound::new();
    data.save(&mut out);
    let mut loaded = CreakingData::default();
    loaded.load(&out);
    assert_eq!(loaded.home_pos, Some(BlockPos::new(3, -60, 7)));
    assert_eq!(KEYS, ["home_pos"]);
    // The type's box and attributes come from the generated data.
    assert_eq!(
        crate::entity::mob::dimensions(type_of("creaking"), &species, false),
        (0.9, 2.7, 2.3)
    );
}

#[test]
fn m11c2_ck_synched_data_keeps_the_defaults_clean() {
    let type_id = type_of("creaking");
    let mut synched = SynchedData::default();
    let data = CreakingData::default();
    sync_data(type_id, &data, &mut synched);
    assert!(synched.values().is_empty());
    let data = CreakingData {
        can_move: false,
        is_active: true,
        is_tearing_down: true,
        home_pos: Some(BlockPos::new(1, 2, 3)),
        ..CreakingData::default()
    };
    sync_data(type_id, &data, &mut synched);
    let slot = |name| crate::entity::data::index(type_id, name).unwrap();
    assert_eq!(
        synched.get(slot("CAN_MOVE")),
        Some(&DataValue::Boolean(false))
    );
    assert_eq!(
        synched.get(slot("IS_ACTIVE")),
        Some(&DataValue::Boolean(true))
    );
    assert_eq!(
        synched.get(slot("HOME_POS")),
        Some(&DataValue::Encoded(optional_block_pos(Some(
            BlockPos::new(1, 2, 3)
        ))))
    );
}

#[test]
fn m11c2_ck_changes_are_synched_to_the_client() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:creaking", Vec3::new(0.5, 64.0, 0.5));
    let type_id = type_of("creaking");
    let slot = |name| crate::entity::data::index(type_id, name).unwrap();
    // The teardown flag reaches the synched data.
    set_tearing_down(&mut world, id);
    assert_eq!(
        world
            .context_ref()
            .entities
            .get(id)
            .and_then(|e| e.base.data.get(slot("IS_TEARING_DOWN"))),
        Some(&DataValue::Boolean(true))
    );
    // So does the home position the heart sets after the spawn.
    if let Some(data) = mob_mut(&mut world, id).species.creaking_mut() {
        data.home_pos = Some(BlockPos::new(1, 2, 3));
    }
    let mut players = crate::entity::players::NoPlayers;
    let mut cx = crate::entity::mob::MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    sync_cx(&mut cx);
    assert_eq!(
        cx.base().data.get(slot("HOME_POS")),
        Some(&DataValue::Encoded(optional_block_pos(Some(
            BlockPos::new(1, 2, 3)
        ))))
    );
}

#[test]
fn m11c2_ck_optional_block_pos_is_the_packed_long() {
    // BlockPos.asLong: x << 38 | z << 12 | y.
    assert_eq!(optional_block_pos(None), vec![0]);
    assert_eq!(
        optional_block_pos(Some(BlockPos::new(0, 0, 0))),
        vec![1, 0, 0, 0, 0, 0, 0, 0, 0]
    );
    #[allow(clippy::decimal_bitwise_operands, reason = "the vanilla shifts")]
    let packed = (0x1i64 << 38) | (0x2i64 << 12) | (-60i64 & 0xFFF);
    let mut expected = vec![1];
    expected.extend_from_slice(&packed.to_be_bytes());
    assert_eq!(optional_block_pos(Some(BlockPos::new(1, -60, 2))), expected);
}

// =============================================================================================
// The brain
// =============================================================================================

#[test]
fn m11c2_ck_brain_sensors_and_delays_match_the_oracle() {
    let spec = brain_spec();
    let names: Vec<&str> = spec.sensors.iter().map(|s| s.name()).collect();
    assert_eq!(names, ["nearest_living_entities", "nearest_players"]);
    // The oracle's sensor delays for its sseeds (trace_c2's H lines).
    for (seed, expected) in [(205, [16, 5]), (206, [0, 9])] {
        let mut brain = Brain::new(&spec, &mut JavaRandom::new(0));
        brain.delay_sensors(&mut JavaRandom::new(seed));
        let delays: Vec<i64> = brain.sensors().iter().map(|s| s.time_to_tick).collect();
        assert_eq!(delays, expected, "sseed {seed}");
    }
    // The activities and their requirements.
    let activity = |name: Activity| spec.activities.iter().find(|a| a.activity == name).unwrap();
    assert!(activity(Activity::Core).requirements.is_empty());
    assert!(activity(Activity::Idle).requirements.is_empty());
    assert_eq!(
        activity(Activity::Fight).requirements,
        vec![(MemoryId::AttackTarget, MemoryStatus::ValuePresent)]
    );
    assert_eq!(
        activity(Activity::Fight).erase_on_stop,
        vec![MemoryId::AttackTarget]
    );
}

// =============================================================================================
// The oracle
// =============================================================================================

/// The creaking's `A`, `N` and `S` lines hash to `mobdata_c2.digest` (`N` is not a Plank
/// line: it is skipped).
#[test]
fn m11c2_ck_mobdata_lines_match_the_oracle() {
    use crate::entity::mob::tests::{a_line, digest, spawn_line};
    let expected = crate::entity::ai::oracle_c2::entries(crate::entity::ai::oracle_c2::MOBDATA);
    let mut failures = Vec::new();
    let mut checked = 0;
    for (key, hash) in &expected {
        let parts: Vec<&str> = key.split(' ').collect();
        if !matches!(parts.get(1), Some(&"creaking")) {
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
                    crate::hooks::SpawnReason::Natural,
                )
            }
            _ => continue,
        };
        checked += 1;
        if &digest(&line) != hash {
            failures.push(format!("{key}\n  plank: {line}"));
        }
    }
    assert_eq!(checked, 19, "A and S lines of the creaking");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The `c2t_watch` creaking traces against `trace_c2.digest`: the watched one freezes on the
/// first sight (tick 6) and never moves after; the unwatched one strolls.
#[test]
fn m11c2_ck_watch_trace_matches_the_oracle() {
    let script = crate::entity::ai::oracle_c2::script_of("c2t_");
    let expected = crate::entity::ai::oracle_c2::entries(crate::entity::ai::oracle_c2::TRACE);
    for idx in 0..2 {
        let lines = crate::entity::mob::trace::run_case_in(&[script.as_str()], "c2t_watch", idx);
        assert_eq!(lines.len(), 61);
        let first = lines.iter().enumerate().find(|(tick, line)| {
            crate::entity::ai::path::fixture::sha16(line)
                != expected[&format!("c2t_watch:{idx}:{tick}")]
        });
        if let Some((tick, line)) = first {
            panic!("case {idx}: first divergence at tick {tick}:\n{line}");
        }
    }
}

/// A placed creaking gets the type's attributes and the fresh brain.
#[test]
fn m11c2_ck_placed_creaking_has_a_brain() {
    let mut world = MemoryWorld::new();
    let entity = crate::entity::mob::spawn::create(
        &mut world,
        type_of("creaking"),
        Vec3::new(0.5, 64.0, 0.5),
    );
    let id = crate::entity::add_fresh_entity(&mut world, entity);
    let mob = mob_of(&world, id);
    assert_eq!(mob.living.health, 1.0);
    let brain = mob
        .ai
        .as_deref()
        .and_then(|ai| ai.brain.as_deref())
        .unwrap();
    assert_eq!(brain.sensors().len(), 2);
    assert!(brain.is_active(Activity::Core));
    assert!(brain.is_active(Activity::Idle));
}

/// A creaking on a stone floor with one player at `player` looking `yaw` (pitch 0).
fn watch_world(player: Vec3, yaw: f32) -> (MemoryWorld, i32) {
    let mut world = MemoryWorld::new();
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    for x in -4..=4 {
        for z in -4..=24 {
            world.put(BlockPos::new(x, 63, z), stone);
        }
    }
    let entity = crate::entity::mob::spawn::create(
        &mut world,
        type_of("creaking"),
        Vec3::new(0.5, 64.0, 0.5),
    );
    let id = crate::entity::add_fresh_entity(&mut world, entity);
    world.add_player(crate::world::PlayerFacts::standing(9, player));
    if let Some(p) = world.memory_players_mut().get_mut(9) {
        p.yaw = yaw;
        p.pitch = 0.0;
    }
    (world, id)
}

/// The freeze: a player looking at it stops it.
#[test]
fn m11c2_ck_freezes_when_watched() {
    // Six blocks north of the creaking, looking south (yaw 0) at it.
    let (mut world, id) = watch_world(Vec3::new(0.5, 64.0, -5.5), 0.0);
    for _ in 0..40 {
        world.step(1);
    }
    let data = self::data(&world, id);
    assert!(!data.can_move, "watched: frozen");
    assert!(data.is_active, "watched: active");
}

/// The look cone: a close player looking away does not freeze it.
#[test]
fn m11c2_ck_keeps_moving_when_looked_away() {
    let (mut world, id) = watch_world(Vec3::new(0.5, 64.0, -5.5), 180.0);
    for _ in 0..40 {
        world.step(1);
    }
    let data = self::data(&world, id);
    assert!(data.can_move, "looked away: not frozen");
    assert!(!data.is_active, "looked away: not active");
}

/// The distance: a player beyond 12 blocks looking at it does not activate it.
#[test]
fn m11c2_ck_does_not_activate_from_far() {
    let (mut world, id) = watch_world(Vec3::new(0.5, 64.0, -19.5), 0.0);
    for _ in 0..40 {
        world.step(1);
    }
    let data = self::data(&world, id);
    assert!(data.can_move, "far: not frozen");
    assert!(!data.is_active, "far: not active");
}

/// A creative player cannot be attacked, so does not freeze it either.
#[test]
fn m11c2_ck_ignores_a_creative_player() {
    let (mut world, id) = watch_world(Vec3::new(0.5, 64.0, -5.5), 0.0);
    let mut facts = crate::world::PlayerFacts::standing(9, Vec3::new(0.5, 64.0, -5.5));
    facts.game_mode = plank_types::GameMode::Creative;
    world.set_players(vec![facts]);
    // The port's player writes its facts back after a step: it must be creative too.
    if let Some(player) = world.memory_players_mut().get_mut(9) {
        player.facts = facts;
    }
    for _ in 0..40 {
        world.step(1);
    }
    let data = self::data(&world, id);
    assert!(data.can_move, "creative: not frozen");
    assert!(!data.is_active, "creative: not active");
}

/// A heart-bound creaking without its heart dies, and a tearing-down one goes after 45 ticks.
#[test]
fn m11c2_ck_transient_mode_and_twitch_death() {
    let mut world = MemoryWorld::new();
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    for x in -2..=2 {
        for z in -2..=2 {
            world.put(BlockPos::new(x, 63, z), stone);
        }
    }
    let entity = crate::entity::mob::spawn::create(
        &mut world,
        type_of("creaking"),
        Vec3::new(0.5, 64.0, 0.5),
    );
    let id = crate::entity::add_fresh_entity(&mut world, entity);
    if let Some(data) = mob_of(&world, id).species.creaking() {
        assert_eq!(data.home_pos, None);
    }
    // Bound to a heart that is not there: its tick drops its health to 0.
    if let Some(data) = mob_mut(&mut world, id).species.creaking_mut() {
        data.home_pos = Some(BlockPos::new(4, 64, 4));
    }
    world.step(1);
    assert_eq!(mob_of(&world, id).living.health, 0.0);
    // Tearing down: the death takes 45 ticks, then it is discarded.
    if let Some(data) = mob_mut(&mut world, id).species.creaking_mut() {
        data.is_tearing_down = true;
    }
    mob_mut(&mut world, id).living.death_time = 40;
    world.step(10);
    assert!(world.context_ref().entities.get(id).is_none());
}

/// `Creaking.knockback`: only a creaking that may move is pushed.
#[test]
fn a_frozen_creaking_takes_no_knockback() {
    let (mut world, id) = watch_world(Vec3::new(0.5, 64.0, -5.5), 0.0);
    for can_move in [false, true] {
        if let Species::Creaking(data) = &mut mob_mut(&mut world, id).species {
            data.can_move = can_move;
        }
        let pushed = crate::entity::mob::living::with_living(&mut world, id, |state, ctx| {
            crate::living::knockback::apply_knockback(state, ctx, 0.4, -1.0, 0.0)
        });
        assert_eq!(pushed, Some(can_move));
    }
}

/// The knockback of a hurt asks the same rule as every other knockback.
#[test]
fn a_frozen_creaking_is_not_pushed_by_a_hurt() {
    for can_move in [false, true] {
        let (mut world, id) = watch_world(Vec3::new(0.5, 64.0, -5.5), 0.0);
        if let Species::Creaking(data) = &mut mob_mut(&mut world, id).species {
            data.can_move = can_move;
        }
        let motion =
            |world: &MemoryWorld| world.context_ref().entities.get(id).unwrap().base.motion;
        let before = motion(&world);
        let mut source = crate::living::damage::DamageSource::of("minecraft:mob_attack");
        source.position = Some(Vec3::new(-2.0, 64.0, 0.5));
        let outcome = crate::entity::mob::living::hurt_stored(&mut world, id, &source, 1.0);
        assert!(outcome.hurt);
        assert_eq!(motion(&world) != before, can_move);
    }
}

/// A creaking's health is its default: nothing to send. Without a protecting heart
/// `Creaking.tick` calls `setHealth(0)`, a synched value.
#[test]
fn creaking_health_is_synched_only_when_it_changes() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:creaking", Vec3::new(0.5, 64.0, 0.5));
    let health = |world: &MemoryWorld| {
        let base = &world.context_ref().entities.get(id).unwrap().base;
        let slot = crate::entity::data::index(base.type_id, "DATA_HEALTH_ID").unwrap();
        base.data.get(slot).cloned()
    };
    assert_eq!(health(&world), None);
    if let Species::Creaking(data) = &mut mob_mut(&mut world, id).species {
        data.home_pos = Some(BlockPos::new(3, 64, 3));
    }
    world.step(1);
    assert_eq!(health(&world), Some(DataValue::Float(0.0)));
}
