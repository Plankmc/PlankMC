//! PR's focused tests (`m11d_pr`): the parrot codec, variant, taming, cookie, sitting, spawn
//! rules, flapping, finalize draws and the shoulder landing and release.

use plank_items::ItemId;
use plank_nbt::Compound;
use plank_types::Vec3;

use super::*;
use crate::entity::EntityKind;
use crate::entity::data::DataValue;
use crate::entity::mob::spawn::{self, SpawnGroupData};
use crate::entity::players::PlayerPort;
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::{InteractionResult, SwingSource};
use crate::loot::random::LegacyRandom;
use crate::util::java_random::JavaRandom;
use crate::world::memory::{MemoryPlayers, MemoryWorld};
use crate::world::{BlockWorld, PlayerFacts};

const AT: Vec3 = Vec3::new(8.5, 64.0, 8.5);
const PLAYER: i32 = 5;

fn item(name: &str) -> ItemId {
    ItemId::from_name(name).unwrap()
}

fn facts(hand: ItemId) -> PlayerFacts {
    let mut facts = PlayerFacts::standing(PLAYER, AT);
    facts.hands[0] = hand;
    facts
}

fn world_with(hand: ItemId) -> (MemoryWorld, i32) {
    let mut world = MemoryWorld::new();
    world.add_player(facts(hand));
    let id = world.add_mob("minecraft:parrot", AT);
    (world, id)
}

fn parrot_of(world: &MemoryWorld, id: i32) -> ParrotData {
    match &world.context_ref().entities.get(id).unwrap().kind {
        EntityKind::Mob(mob) => match &mob.species {
            Species::Parrot(data) => data.clone(),
            _ => panic!("not a parrot"),
        },
        _ => panic!("not a mob"),
    }
}

fn run_interact(
    world: &mut MemoryWorld,
    players: &mut MemoryPlayers,
    id: i32,
    hand: Hand,
) -> InteractionResult {
    let mut cx = MobCtx { world, players, id };
    interact(&mut cx, PLAYER, hand)
}

#[test]
fn m11d_pr_variant_is_the_legacy_int_codec() {
    let mut data = ParrotData::default();
    data.load(&Compound::new().with("Variant", 7));
    assert_eq!(data.variant, 4, "an id above the range clamps to gray");
    data.load(&Compound::new().with("Variant", -3));
    assert_eq!(data.variant, 0, "a negative id clamps to red-blue");
    data.load(&Compound::new().with("Variant", 2));
    assert_eq!(data.variant, 2);
    let mut out = Compound::new();
    data.save(&mut out);
    assert_eq!(out.int("Variant"), Some(2));
    assert_eq!(
        out.boolean("Sitting"),
        Some(false),
        "the tamable base writes it"
    );
}

#[test]
fn m11d_pr_sync_sets_the_variant_and_the_tamable_flags() {
    let type_id = crate::entity::types::type_id("minecraft:parrot").unwrap();
    let variant_slot = index(type_id, "DATA_VARIANT_ID").unwrap();
    let flags_slot = index(type_id, "DATA_FLAGS_ID").unwrap();
    let mut data = ParrotData::default();
    let mut synched = SynchedData::default();
    sync_data(type_id, &data, &mut synched);
    assert_eq!(
        synched.get(variant_slot),
        None,
        "the default variant stays unset"
    );
    assert_eq!(
        synched.get(flags_slot),
        None,
        "the default flags stay unset"
    );
    data.variant = 3;
    data.tame.tame = true;
    data.sitting_pose = true;
    sync_data(type_id, &data, &mut synched);
    assert_eq!(synched.get(flags_slot), Some(&DataValue::Byte(5)));
    assert_eq!(synched.get(variant_slot), Some(&DataValue::Int(3)));
}

#[test]
fn m11d_pr_seeds_tame_one_in_ten() {
    let seed = (0..1000)
        .find(|seed| {
            let mut r = JavaRandom::new(*seed);
            r.next_float();
            r.next_float();
            r.next_int(10) == 0
        })
        .expect("a taming seed");
    let (mut world, id) = world_with(item("minecraft:wheat_seeds"));
    let mut players = MemoryPlayers::new();
    world.context().entity_random.set_seed(seed);
    let result = run_interact(&mut world, &mut players, id, Hand::Main);
    assert_eq!(result, InteractionResult::Success(SwingSource::Server));
    let data = parrot_of(&world, id);
    assert!(data.tame.tame);
    assert_eq!(data.tame.owner, Some(u128::from(PLAYER.cast_unsigned())));
    let events: Vec<i8> = world
        .context_ref()
        .events
        .entities
        .events()
        .iter()
        .filter_map(|event| match event {
            crate::entity::events::EntityEvent::EntityEvent { event, .. } => Some(*event),
            _ => None,
        })
        .collect();
    assert!(events.contains(&7), "hearts on success: {events:?}");
}

#[test]
fn m11d_pr_a_missed_tame_shows_the_smoke_event() {
    let seed = (0..1000)
        .find(|seed| {
            let mut r = JavaRandom::new(*seed);
            r.next_float();
            r.next_float();
            r.next_int(10) != 0
        })
        .expect("a missing seed");
    let (mut world, id) = world_with(item("minecraft:wheat_seeds"));
    let mut players = MemoryPlayers::new();
    world.context().entity_random.set_seed(seed);
    run_interact(&mut world, &mut players, id, Hand::Main);
    assert!(!parrot_of(&world, id).tame.tame);
    let events: Vec<i8> = world
        .context_ref()
        .events
        .entities
        .events()
        .iter()
        .filter_map(|event| match event {
            crate::entity::events::EntityEvent::EntityEvent { event, .. } => Some(*event),
            _ => None,
        })
        .collect();
    assert!(events.contains(&6), "smoke on failure: {events:?}");
}

#[test]
fn m11d_pr_a_cookie_poisons_and_hurts() {
    let (mut world, id) = world_with(item("minecraft:cookie"));
    let mut players = MemoryPlayers::new();
    let result = run_interact(&mut world, &mut players, id, Hand::Main);
    assert_eq!(result, InteractionResult::Success(SwingSource::Server));
    let poison = plank_data::effects::mob_effect_id("minecraft:poison").unwrap();
    let EntityKind::Mob(mob) = &world.context_ref().entities.get(id).unwrap().kind else {
        panic!("not a mob")
    };
    assert!(mob.living.effects.has(u32::from(poison)), "poisoned");
    assert!(
        mob.living.health <= 0.0,
        "the huge player attack kills it: {}",
        mob.living.health
    );
}

#[test]
fn m11d_pr_a_landed_tamed_owned_parrot_toggles_sitting() {
    let (mut world, id) = world_with(item("minecraft:stick"));
    let mut players = MemoryPlayers::new();
    world.context().entities.get_mut(id).unwrap().base.on_ground = true;
    if let EntityKind::Mob(mob) = &mut world.context().entities.get_mut(id).unwrap().kind
        && let Species::Parrot(data) = &mut mob.species
    {
        data.tame
            .set_owner(Some(u128::from(PLAYER.cast_unsigned())));
        data.tame.tame = true;
    }
    let result = run_interact(&mut world, &mut players, id, Hand::Main);
    assert_eq!(
        result,
        InteractionResult::Success(SwingSource::Client),
        "the sitting toggle uses no item"
    );
    assert!(parrot_of(&world, id).tame.sitting);
    assert!(!parrot_of(&world, id).sitting_pose, "a click sets no pose");
    let result = run_interact(&mut world, &mut players, id, Hand::Main);
    assert_eq!(result, InteractionResult::Success(SwingSource::Client));
    assert!(!parrot_of(&world, id).tame.sitting);
}

#[test]
fn m11d_pr_spawn_rules_need_a_spawnable_floor() {
    let mut world = MemoryWorld::new();
    let grass = plank_data::blocks::default_state("minecraft:grass_block").unwrap();
    world.put(plank_types::BlockPos::new(0, 63, 0), grass);
    assert!(check_spawn_rules(
        &world,
        plank_types::BlockPos::new(0, 64, 0)
    ));
    let logs = plank_data::blocks::default_state("minecraft:oak_log").unwrap();
    world.put(plank_types::BlockPos::new(0, 63, 0), logs);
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
fn m11d_pr_finalize_draws_the_variant_from_the_level_random() {
    let seed = 42i64;
    let mut world = MemoryWorld::new();
    let type_id = crate::entity::types::type_id("minecraft:parrot").unwrap();
    let mut entity = spawn::create(&mut world, type_id, AT);
    world.context().random = LegacyRandom::new(seed);
    let mut expected = LegacyRandom::new(seed);
    let variant = expected.next_int_bounded(5);
    let mut group = SpawnGroupData::default();
    let difficulty = crate::world::difficulty::DifficultyInstance::at(
        &world,
        plank_types::BlockPos::new(8, 64, 8),
    );
    spawn::finalize_with(
        &mut world,
        &mut entity,
        crate::hooks::SpawnReason::Natural,
        &mut group,
        difficulty,
    );
    let data = match &entity.kind {
        EntityKind::Mob(mob) => match &mob.species {
            Species::Parrot(data) => data.clone(),
            _ => panic!("not a parrot"),
        },
        _ => panic!("not a mob"),
    };
    assert_eq!(data.variant, variant);
    assert!(
        group.ageable.is_some_and(|group| !group.should_spawn_baby),
        "the parrot group never spawns babies"
    );
}

#[test]
fn m11d_pr_flapping_bleeds_the_fall_motion() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:parrot", AT);
    world.context().entities.get_mut(id).unwrap().base.on_ground = false;
    world.context().entities.get_mut(id).unwrap().base.motion = Vec3::new(0.0, -0.5, 0.0);
    let mut players = MemoryPlayers::new();
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    calculate_flapping(&mut cx);
    assert!((cx.base().motion.y + 0.3).abs() < 1e-6, "motion * 0.6");
    let data = match &cx.mob().species {
        Species::Parrot(data) => data.clone(),
        _ => panic!("not a parrot"),
    };
    assert_eq!(data.flapping, 0.9);
    assert!((data.flap_speed - 1.0).abs() < 1e-6, "clamped up");
}

#[test]
fn m11d_pr_shoulder_lands_left_then_right_and_leaves_the_level() {
    let mut world = MemoryWorld::new();
    world.add_player(PlayerFacts::standing(PLAYER, AT));
    let first = world.add_mob("minecraft:parrot", AT);
    let second = world.add_mob("minecraft:parrot", AT);
    let third = world.add_mob("minecraft:parrot", AT);
    let mut players = MemoryPlayers::new();
    players.add(PlayerFacts::standing(PLAYER, AT));
    for id in [first, second, third] {
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        if let Some(data) = data_mut(&mut cx.mob_mut().species) {
            data.shoulder_cooldown = 101;
        }
        let landed = crate::entity::mob::shoulder::set_entity_on_shoulder(&mut cx, PLAYER);
        if id == third {
            assert!(!landed, "both shoulders are full");
        } else {
            assert!(landed);
        }
    }
    let shoulders = players.shoulders(PLAYER);
    assert!(!shoulders.left.is_empty());
    assert!(!shoulders.right.is_empty());
    assert!(world.context_ref().entities.get(first).is_none());
    assert!(world.context_ref().entities.get(second).is_none());
    assert!(world.context_ref().entities.get(third).is_some());
}

#[test]
fn m11d_pr_shoulder_refuses_a_player_in_powder_snow() {
    let mut world = MemoryWorld::new();
    let mut facts = PlayerFacts::standing(PLAYER, AT);
    // What the player's inside pass sets: any touched powder snow, not only the feet block.
    facts.in_powder_snow = true;
    world.add_player(facts);
    let id = world.add_mob("minecraft:parrot", AT);
    let mut players = MemoryPlayers::new();
    players.add(facts);
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    if let Some(data) = data_mut(&mut cx.mob_mut().species) {
        data.shoulder_cooldown = 101;
    }
    assert!(!crate::entity::mob::shoulder::set_entity_on_shoulder(
        &mut cx, PLAYER
    ));
    assert!(players.shoulders(PLAYER).left.is_empty());
}

#[test]
fn m11d_pr_land_on_shoulder_reads_the_players_powder_snow_flag() {
    use crate::entity::ai::AiCx;
    let mut world = MemoryWorld::new();
    let mut facts = PlayerFacts::standing(PLAYER, AT);
    // What the player's inside pass sets: any touched powder snow, not only the feet block.
    facts.in_powder_snow = true;
    world.add_player(facts);
    let id = world.add_mob("minecraft:parrot", AT);
    if let EntityKind::Mob(mob) = &mut world.context().entities.get_mut(id).unwrap().kind
        && let Species::Parrot(data) = &mut mob.species
    {
        data.tame.set_owner(Some(facts.uuid));
        data.tame.tame = true;
        data.shoulder_cooldown = 101;
    }
    let mut players = MemoryPlayers::new();
    players.add(facts);
    let mut mob_cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    let mut nav = crate::entity::ai::RecordingNavigator::new();
    let mut moves = crate::entity::ai::control::MoveControl::default();
    let mut look = crate::entity::ai::control::LookControl::default();
    let mut jump = crate::entity::ai::control::JumpControl::default();
    let mut sensing = crate::entity::ai::sensing::Sensing::default();
    let mut cx = AiCx {
        mob: &mut mob_cx,
        nav: &mut nav,
        moves: &mut moves,
        look: &mut look,
        jump: &mut jump,
        sensing: &mut sensing,
    };
    let mut goal = crate::entity::ai::goal::flying::LandOnShoulder::default();
    assert!(
        !goal.can_use(&mut cx),
        "a player in powder snow cannot be sat on"
    );
}

#[test]
fn m11d_pr_shoulder_drops_only_after_the_grace() {
    let mut world = MemoryWorld::new();
    world.add_player(PlayerFacts::standing(PLAYER, AT));
    let mut players = MemoryPlayers::new();
    players.add(PlayerFacts::standing(PLAYER, AT));
    let tag = Compound::new().with("id", "minecraft:parrot");
    players.set_shoulders(
        PLAYER,
        crate::entity::mob::shoulder::ShoulderData {
            left: tag,
            right: Compound::new(),
        },
    );
    players.set_shoulder_time(PLAYER, 100);
    world.set_game_time(110);
    let release = crate::entity::mob::shoulder::ShoulderRelease {
        falling: true,
        ..Default::default()
    };
    assert!(
        crate::entity::mob::shoulder::handle_shoulder_entities(
            &mut players,
            &world,
            PLAYER,
            release
        )
        .is_none(),
        "within the 20-tick grace nothing drops"
    );
    world.set_game_time(130);
    assert!(
        crate::entity::mob::shoulder::handle_shoulder_entities(
            &mut players,
            &world,
            PLAYER,
            release
        )
        .is_some()
    );
    assert!(players.shoulders(PLAYER).is_empty());
}

#[test]
fn m11d_pr_respawn_keeps_the_owner_and_lands_above_the_player() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:parrot", AT);
    if let EntityKind::Mob(mob) = &mut world.context().entities.get_mut(id).unwrap().kind
        && let Species::Parrot(data) = &mut mob.species
    {
        data.tame.set_owner(Some(77));
        data.tame.tame = true;
        data.variant = 3;
    }
    let entity = world
        .context()
        .entities
        .remove(id, crate::entity::RemovalReason::Discarded)
        .unwrap();
    let saved = crate::entity::nbt::encode(&entity).unwrap();
    let pos = Vec3::new(1.0, 65.0, 1.0);
    let new_id =
        crate::entity::mob::shoulder::respawn_on_shoulder(&mut world, &saved, pos, Some(77))
            .expect("the shoulder entity respawns");
    let entity = world.context_ref().entities.get(new_id).unwrap();
    assert_eq!(entity.base.pos, pos);
    let EntityKind::Mob(mob) = &entity.kind else {
        panic!("not a mob")
    };
    let Species::Parrot(data) = &mob.species else {
        panic!("not a parrot")
    };
    assert_eq!(data.tame.owner, Some(77));
    assert_eq!(data.variant, 3);
}

#[test]
fn m11d_pr_navigation_line_matches_the_oracle() {
    use std::fmt::Write;

    use crate::entity::ai::Navigator;
    use crate::entity::ai::path::types::PathType;
    use crate::entity::mob::tests::digest;

    const DIGEST: &str = include_str!("../../../ai/testdata/mobdata_d.digest");
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:parrot", AT);
    let nav = &world
        .context_ref()
        .entities
        .get(id)
        .map(|entity| match &entity.kind {
            EntityKind::Mob(mob) => &mob.ai.as_ref().unwrap().navigation,
            _ => panic!("not a mob"),
        })
        .unwrap()
        .clone();
    let mut line = format!(
        "N parrot nav={} eval={} doors={}/{} float={} malus:",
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
    let expected = DIGEST
        .lines()
        .find(|entry| entry.starts_with("N parrot "))
        .and_then(|entry| entry.rsplit_once(' '))
        .map(|(_, hash)| hash)
        .expect("the N parrot line");
    assert_eq!(digest(&line), expected, "{line}");
}

#[test]
fn m11d_pr_mobdata_lines_match_the_oracle() {
    use crate::entity::mob::tests::{a_line, digest, spawn_line};

    const DIGEST: &str = include_str!("../../../ai/testdata/mobdata_d.digest");
    let mut failures = Vec::new();
    let mut checked = 0;
    for entry in DIGEST.lines() {
        let Some((key, expected)) = entry.rsplit_once(' ') else {
            continue;
        };
        let parts: Vec<&str> = key.split(' ').collect();
        if parts.get(1) != Some(&"parrot") {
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
    assert!(checked >= 19, "the A and S lines ({checked})");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn m11d_pr_trace_lines_match_the_oracle() {
    const DT_FLAT: &str = include_str!("../../../ai/testdata/dt_flat.fx");
    const DIGEST: &str = include_str!("../../../ai/testdata/trace_d.digest");
    let expected = |key: &str| {
        DIGEST.lines().find_map(|entry| {
            let (entry_key, hash) = entry.rsplit_once(' ')?;
            (entry_key == key).then(|| hash.to_owned())
        })
    };
    let actual = crate::entity::mob::trace::run_case_in(&[DT_FLAT], "dt_flat", 7);
    assert!(!actual.is_empty(), "the parrot trace case runs");
    let mut matched = 0;
    for (tick, line) in actual.iter().enumerate() {
        let key = format!("dt_flat:parrot:7:{tick}");
        let Some(want) = expected(&key) else {
            break;
        };
        let line = sort_goal_lists(line);
        let got = sha16(line.as_bytes());
        assert_eq!(got, want, "{key}\n  plank: {line}");
        matched += 1;
    }
    assert_eq!(matched, 101, "dt_flat:parrot:7");
}

/// The first eight bytes of the SHA-256 of `text`, in hex.
fn sha16(text: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let hash = Sha256::digest(text);
    let mut out = String::new();
    for byte in &hash[..8] {
        use std::fmt::Write;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// The oracle's T-line canonicalization: the `goals=` and `tgoals=` comma lists sorted.
fn sort_goal_lists(line: &str) -> String {
    let mut line = line.to_owned();
    for field in ["goals", "tgoals"] {
        let marker = format!(" {field}=");
        let Some(at) = line.find(&marker) else {
            continue;
        };
        let start = at + marker.len();
        let end = line[start..]
            .find(' ')
            .map_or(line.len(), |offset| start + offset);
        let mut entries: Vec<&str> = line[start..end].split(',').collect();
        entries.sort_unstable();
        line = format!("{}{}{}", &line[..start], entries.join(","), &line[end..]);
    }
    line
}

/// The Java `EnumSet.toString` of a flag set: `[MOVE, LOOK]` in enum order.
fn flags_text(flags: crate::entity::ai::goal::Flags) -> String {
    use crate::entity::ai::goal::{JUMP, LOOK, MOVE, TARGET};
    let names = [
        (MOVE, "MOVE"),
        (LOOK, "LOOK"),
        (JUMP, "JUMP"),
        (TARGET, "TARGET"),
    ];
    let set: Vec<&str> = names
        .iter()
        .filter(|(flag, _)| flags & flag != 0)
        .map(|(_, name)| *name)
        .collect();
    format!("[{}]", set.join(", "))
}

#[test]
fn m11d_pr_canuse_lines_match_the_oracle() {
    use crate::entity::ai::goal::GoalKind;
    use crate::entity::ai::test_support::Harness;

    let mut h = Harness::new("minecraft:parrot", AT);
    let goals: Vec<(i32, GoalKind)> = match &h.world.context_ref().entities.get(h.id).unwrap().kind
    {
        EntityKind::Mob(mob) => mob
            .ai
            .as_ref()
            .unwrap()
            .goals
            .goals
            .iter()
            .map(|wrapped| (wrapped.priority, wrapped.goal.clone()))
            .collect(),
        _ => panic!("not a mob"),
    };
    // The oracle's `canuse parrot` case: every goal evaluated from the same freshly seeded mob
    // random (311), then one unbounded draw. The U lines of `dt_flat:parrot:23`.
    let expected = [
        (0, "TamableAnimalPanicGoal", "[MOVE]", false, 0xc090_15b1u32),
        (0, "FloatGoal", "[JUMP]", false, 0xc090_15b1),
        (1, "LookAtPlayerGoal", "[LOOK]", false, 0x1220_4e22),
        (
            2,
            "SitWhenOrderedToGoal",
            "[MOVE, JUMP]",
            false,
            0xc090_15b1,
        ),
        (2, "FollowOwnerGoal", "[MOVE, LOOK]", false, 0xc090_15b1),
        (2, "ParrotWanderGoal", "[MOVE]", false, 0x1220_4e22),
        (3, "LandOnOwnersShoulderGoal", "[]", false, 0xc090_15b1),
        (3, "FollowMobGoal", "[MOVE, LOOK]", false, 0xc090_15b1),
    ];
    assert_eq!(goals.len(), expected.len(), "the goal list");
    let mut actual = Vec::new();
    h.run(|cx| {
        for (priority, mut goal) in goals.clone() {
            *cx.mob.e() = JavaRandom::new(311);
            let can_use = goal.can_use(cx);
            let next = cx.mob.e().next_int_unbounded().cast_unsigned();
            actual.push((
                priority,
                goal.java_name(),
                flags_text(goal.flags()),
                can_use,
                next,
            ));
        }
    });
    for (got, want) in actual.iter().zip(expected.iter()) {
        assert_eq!(
            (got.0, got.1, got.2.as_str(), got.3, got.4),
            (want.0, want.1, want.2, want.3, want.4),
        );
    }
}

/// The `ds_` spawn fixtures: `(name, biome, base block, placement position)`.
#[allow(clippy::type_complexity)]
const DS_FIXTURES: [(&str, &str, &str, (i32, i32, i32)); 14] = [
    ("ds_plains", "plains", "grass_block", (8, 0, 8)),
    ("ds_forest", "forest", "grass_block", (8, 0, 8)),
    ("ds_taiga", "taiga", "grass_block", (8, 0, 8)),
    ("ds_savanna", "savanna", "grass_block", (8, 0, 8)),
    ("ds_jungle", "jungle", "grass_block", (8, 0, 8)),
    ("ds_meadow", "meadow", "grass_block", (8, 0, 8)),
    (
        "ds_flower_forest",
        "flower_forest",
        "grass_block",
        (8, 0, 8),
    ),
    (
        "ds_mushroom_fields",
        "mushroom_fields",
        "mycelium",
        (8, 0, 8),
    ),
    ("ds_ice_spikes", "ice_spikes", "snow_block", (8, 0, 8)),
    ("ds_beach", "beach", "sand", (8, 0, 8)),
    ("ds_swamp", "swamp", "grass_block", (4, 0, 4)),
    ("ds_ocean", "ocean", "sand", (8, 4, 8)),
    ("ds_warm_ocean", "warm_ocean", "sand", (8, 4, 8)),
    ("ds_nether_lava", "nether_wastes", "netherrack", (8, 0, 8)),
];

/// The `ds_` fixture `fill` blocks: from, to (inclusive), block.
#[allow(clippy::type_complexity)]
fn ds_fills(name: &str) -> Vec<((i32, i32, i32), (i32, i32, i32), &'static str)> {
    match name {
        "ds_swamp" => vec![((16, 0, 8), (36, 2, 24), "minecraft:water")],
        "ds_ocean" | "ds_warm_ocean" => vec![((0, 0, 0), (63, 7, 31), "minecraft:water")],
        "ds_nether_lava" => vec![((40, 0, 4), (56, 0, 28), "minecraft:lava")],
        _ => Vec::new(),
    }
}

#[test]
fn m11d_pr_spawn_lines_match_the_oracle() {
    use crate::entity::mob::placement::{self, Placement};

    const DIGEST: &str = include_str!("../../../ai/testdata/spawn_d.digest");
    let expected = |key: &str| {
        DIGEST.lines().find_map(|entry| {
            let (entry_key, hash) = entry.rsplit_once(' ')?;
            (entry_key == key).then(|| hash.to_owned())
        })
    };
    let type_id = crate::entity::types::type_id("minecraft:parrot").unwrap();
    let mut checked = 0;
    // Every fixture's first placement case, plus the second cases of the swamp and nether
    // fixtures (the oracle's `R <fx> 1 ...` lines).
    let mut cases: Vec<(&str, i32, (i32, i32, i32))> = DS_FIXTURES
        .iter()
        .map(|(name, _, _, pos)| (*name, 0, *pos))
        .collect();
    cases.push(("ds_swamp", 1, (24, 1, 16)));
    cases.push(("ds_nether_lava", 1, (48, 0, 16)));
    for (name, case_index, (px, py, pz)) in cases {
        let (_, biome, base, _) = DS_FIXTURES
            .iter()
            .find(|(fixture, ..)| *fixture == name)
            .copied()
            .unwrap();
        let base_state = plank_data::blocks::default_state(&format!("minecraft:{base}")).unwrap();
        for seed in [0i64, 1] {
            let key = format!("R {name} {case_index} parrot {seed}");
            let Some(want) = expected(&key) else {
                continue;
            };
            let mut world = MemoryWorld::new();
            world.fill_biome(
                crate::environment::climate::biome_id(&format!("minecraft:{biome}")).unwrap(),
            );
            world.context().environment.difficulty = 2;
            world.context().environment.day_time = 18_000;
            world.context().environment.sky_darken = 11;
            for x in 0..64 {
                for z in 0..32 {
                    world.put(plank_types::BlockPos::new(x, 63, z), base_state);
                }
            }
            for (from, to, block) in ds_fills(name) {
                let state = plank_data::blocks::default_state(block).unwrap();
                for x in from.0..=to.0 {
                    for y in from.1..=to.1 {
                        for z in from.2..=to.2 {
                            world.put(plank_types::BlockPos::new(x, 64 + y, z), state);
                        }
                    }
                }
            }
            // The fixture's light is settled in the oracle: lava and water emit and absorb.
            world.light_all();
            let pos = plank_types::BlockPos::new(px, 64 + py, pz);
            let mob_pos = Vec3::new(f64::from(px) + 0.5, f64::from(64 + py), f64::from(pz) + 0.5);
            let mob = spawn::create(&mut world, type_id, mob_pos);
            world.context().random = LegacyRandom::new(seed);
            world.context().entity_random = JavaRandom::new(seed + 1000);
            let mut level = world.context_ref().random.clone();
            let placement = placement::placement_for(type_id);
            assert_eq!(placement, Placement::OnGround);
            let position = placement::check_position(&world, type_id, placement, pos);
            let type_rule = placement::check_type_rule(
                &world,
                type_id,
                crate::hooks::SpawnReason::Natural,
                pos,
                &mut level,
            );
            let mob_rule = placement::check_mob_rule(
                &world,
                &mob,
                crate::hooks::SpawnReason::Natural,
                &mut level,
            );
            let obstruction = placement::check_obstruction(&world, &mob);
            let lr = level.next_long().cast_unsigned();
            let mr = world.context().entity_random.next_long().cast_unsigned();
            let line = format!(
                "R {name} {case_index} parrot {seed} pos={px},{py},{pz} place=on_ground \
                 height=MOTION_BLOCKING \
                 ok={position}/{type_rule}/{mob_rule}/{obstruction} lr={lr:x} mr={mr:x}"
            );
            assert_eq!(sha16(line.as_bytes()), want, "{key}\n  plank: {line}");
            checked += 1;
        }
    }
    assert_eq!(checked, 32, "the parrot R lines");
}

/// MV-B2: the imitation map in both versions (the happy ghast is 26.3-only, frostbite
/// 26.4-only) and the silent filter: 26.4 excludes silent mobs before the pick, 26.3 after.
#[test]
fn mv_b2_imitation_map_and_silent_filter_in_26_4() {
    use plank_data::{GameVersion, game_data};

    assert_eq!(
        imitated_sound("minecraft:happy_ghast"),
        Some("minecraft:intentionally_empty")
    );
    assert_eq!(imitated_sound("minecraft:frostbite"), None);

    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:creeper", AT);
    let facts = |world: &MemoryWorld| {
        let entity = world.context_ref().entities.get(id).unwrap();
        crate::entity::mob::mob_facts(entity).unwrap()
    };
    assert!(can_imitate(&facts(&world)));
    world.context().entities.get_mut(id).unwrap().base.silent = true;
    assert!(
        can_imitate(&facts(&world)),
        "26.3 checks the silence after the pick"
    );

    game_data::with_version(GameVersion::V26_4, || {
        assert_eq!(imitated_sound("minecraft:happy_ghast"), None);
        assert_eq!(
            imitated_sound("minecraft:frostbite"),
            Some("minecraft:entity.parrot.imitate.frostbite")
        );
        assert!(!can_imitate(&facts(&world)), "26.4 filters before the pick");
    });
}

/// The imitation draws: all from the level random (official `level.getRandom()`), and the
/// silence check sits after the pick in 26.3 (26.4 filters the list before it).
#[test]
fn mv_b2_imitation_uses_the_level_random_and_26_3_checks_silence_after_the_pick() {
    use plank_data::{GameVersion, game_data};

    fn imitation_pitches(world: &MemoryWorld) -> Vec<f32> {
        world
            .context_ref()
            .events
            .entities
            .events()
            .iter()
            .filter_map(|event| match event {
                crate::entity::events::EntityEvent::Sound { pitch, .. } => Some(*pitch),
                _ => None,
            })
            .collect()
    }

    let seed = (0..1000i64)
        .map(|index| index << 20)
        .find(|seed| {
            let mut random = LegacyRandom::new(*seed);
            random.next_int_bounded(2) == 0
        })
        .expect("a seed whose one-in-two roll passes");
    let entity_seed = (0..1000i64)
        .map(|index| index << 20)
        .find(|seed| JavaRandom::new(*seed).next_int(2) == 0)
        .expect("an entity seed whose one-in-two roll passes");

    // Version, picked mob silent, level draws used (roll, pick, pitch).
    for (version, silent, draws) in [
        (GameVersion::V26_3, true, 2),
        (GameVersion::V26_3, false, 4),
        (GameVersion::V26_4, true, 1),
        (GameVersion::V26_4, false, 4),
    ] {
        game_data::with_version(version, || {
            let mut world = MemoryWorld::new();
            let id = world.add_mob("minecraft:parrot", AT);
            let other = world.add_mob("minecraft:creeper", AT);
            world.context().entities.get_mut(other).unwrap().base.silent = silent;
            world.context().random = LegacyRandom::new(seed);
            world.context().entity_random = JavaRandom::new(entity_seed);
            let mut expected = LegacyRandom::new(seed);
            let _ = expected.next_int_bounded(2);
            if draws > 1 {
                let _ = expected.next_int_bounded(1);
            }
            if draws > 3 {
                expected.next_float();
                expected.next_float();
            }
            let mut players = MemoryPlayers::new();
            {
                let mut cx = MobCtx {
                    world: &mut world,
                    players: &mut players,
                    id,
                };
                imitate_nearby_mobs(&mut cx);
            }
            let pitches = imitation_pitches(&world);
            if silent {
                assert!(
                    pitches.is_empty(),
                    "{version:?}: a silent picked mob is not imitated"
                );
            } else {
                assert_eq!(pitches.len(), 1, "{version:?}: the imitation sound");
            }
            assert_eq!(
                world.context().random.next_long(),
                expected.next_long(),
                "{version:?} silent={silent}: the level random draws"
            );
            let mut untouched = JavaRandom::new(entity_seed);
            assert_eq!(
                world.context().entity_random.next_long(),
                untouched.next_long(),
                "{version:?} silent={silent}: no draw from the entity random"
            );
        });
    }
}

/// `Parrot.getAmbient`: one draw in 1,000 picks an imitation (not in peaceful, where it
/// draws nothing), else the ordinary ambient.
#[test]
fn the_free_parrot_ambient_imitates_once_in_a_thousand() {
    let ambient = sound_id("minecraft:entity.parrot.ambient").unwrap();
    let seed = (0..100_000)
        .find(|seed| JavaRandom::new(*seed).next_int(1000) == 0)
        .unwrap();
    let mut random = JavaRandom::new(seed);
    let picked = ambient_sound(&mut random, false).unwrap();
    assert_ne!(picked, ambient, "the rare pick is an imitation");
    assert_ne!(random.state(), JavaRandom::new(seed).state());
    // Peaceful: the condition short-circuits, no draw, the ordinary ambient.
    let mut random = JavaRandom::new(seed);
    let before = random.clone();
    assert_eq!(ambient_sound(&mut random, true), Some(ambient));
    assert_eq!(random.state(), before.state());
}
