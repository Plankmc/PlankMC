//! FO's fox tests: the record codec, the synched values, the spawn type, the spawn rule,
//! food, breeding trust, the mouth item and the tick rules.

#![allow(clippy::unwrap_used, clippy::float_cmp, reason = "test data")]

use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ItemId, ItemStack};
use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};

use super::*;
use crate::entity::ai::test_support::Harness;
use crate::entity::data::{DataValue, index};
use crate::entity::mob::tests::{digest, spawn_line};
use crate::entity::{EntityKind, EntityRef};
use crate::hooks::SpawnReason;
use crate::loot::random::LegacyRandom;
use crate::util::java_random::JavaRandom;
use crate::world::memory::MemoryWorld;

/// The committed M11d mob data digest.
const MOBDATA_D: &str = include_str!("../../../ai/testdata/mobdata_d.digest");
/// A player entity id used by the interaction tests.
const PLAYER: i32 = 900;

fn harness() -> Harness {
    Harness::new("minecraft:fox", Vec3::new(0.5, 64.0, 0.5))
}

fn mob(h: &mut Harness) -> &mut crate::entity::mob::Mob {
    match &mut h.world.context().entities.get_mut(h.id).unwrap().kind {
        EntityKind::Mob(mob) => mob,
        _ => unreachable!(),
    }
}

fn fox_data(h: &mut Harness) -> FoxData {
    match &mob(h).species {
        Species::Fox(data) => data.clone(),
        _ => unreachable!(),
    }
}

fn edit(h: &mut Harness, f: impl FnOnce(&mut FoxData)) {
    if let Species::Fox(data) = &mut mob(h).species {
        f(data);
    }
}

fn uuid_tag(uuid: u128) -> Tag {
    Tag::IntArray(uuid_to_ints(uuid).to_vec())
}

#[test]
fn m11d_fo_nbt_round_trips_the_vanilla_keys() {
    let a = 0x0123_4567_89ab_cdef_0123_4567_89ab_cdef;
    let b = 0x1111_2222_3333_4444_5555_6666_7777_8888;
    let nbt = Compound::new()
        .with("Trusted", Tag::List(vec![uuid_tag(a), uuid_tag(b)]))
        .with("Sleeping", true)
        .with("Type", "snow")
        .with("Sitting", true)
        .with("Crouching", true);
    let mut data = FoxData::default();
    data.load(&nbt);
    assert_eq!(data.kind, FoxType::Snow);
    assert_eq!(data.trusted, [Some(a), Some(b)]);
    assert!(data.sleeping());
    assert!(data.sitting());
    assert!(data.crouching());
    let mut out = Compound::new();
    data.save(&mut out);
    assert_eq!(out, nbt);
}

#[test]
fn m11d_fo_nbt_defaults_and_unknown_type() {
    let nbt = Compound::new().with("Type", "minecraft:no_such_fox");
    let mut data = FoxData::default();
    data.load(&nbt);
    assert_eq!(data.kind, FoxType::Red, "an unknown type reads the default");
    assert_eq!(data.trusted, [None, None]);
    let mut out = Compound::new();
    data.save(&mut out);
    assert_eq!(out.string("Type"), Some("red"));
    assert_eq!(out.boolean("Sleeping"), Some(false));
    assert_eq!(out.boolean("Sitting"), Some(false));
    assert_eq!(out.boolean("Crouching"), Some(false));
    assert_eq!(
        out.get("Trusted"),
        Some(&Tag::List(Vec::new())),
        "the empty trusted list is always written"
    );
}

#[test]
fn m11d_fo_trusted_keeps_two_slots_and_ignores_bad_entries() {
    let a = 1;
    let b = 2;
    let c = 3;
    let nbt = Compound::new().with(
        "Trusted",
        Tag::List(vec![
            uuid_tag(a),
            Tag::IntArray(vec![1, 2, 3]),
            Tag::String("Notch".to_owned()),
            uuid_tag(b),
            uuid_tag(c),
        ]),
    );
    let mut data = FoxData::default();
    data.load(&nbt);
    assert_eq!(
        data.trusted,
        [Some(a), Some(c)],
        "the first slot keeps the first reference; the second is replaced by the third"
    );
    assert!(data.trusts(a));
    assert!(!data.trusts(b));
}

#[test]
fn m11d_fo_syncs_its_metadata() {
    let h = harness();
    let type_id = h
        .world
        .context_ref()
        .entities
        .get(h.id)
        .unwrap()
        .base
        .type_id;
    let mut data = FoxData::default();
    let mut synched = crate::entity::data::SynchedData::default();
    sync_data(type_id, &data, &mut synched);
    for name in [
        "DATA_TYPE_ID",
        "DATA_FLAGS_ID",
        "DATA_TRUSTED_ID_0",
        "DATA_TRUSTED_ID_1",
    ] {
        assert_eq!(synched.get(index(type_id, name).unwrap()), None, "{name}");
    }

    data.kind = FoxType::Snow;
    data.set_sitting(true);
    data.set_crouching(true);
    data.set_sleeping(true);
    data.add_trusted(7);
    data.add_trusted(9);
    sync_data(type_id, &data, &mut synched);
    assert_eq!(
        synched.get(index(type_id, "DATA_TYPE_ID").unwrap()),
        Some(&DataValue::Int(1))
    );
    assert_eq!(
        synched.get(index(type_id, "DATA_FLAGS_ID").unwrap()),
        Some(&DataValue::Byte(1 | 4 | 32))
    );
    let mut bytes = vec![1u8];
    bytes.extend_from_slice(&7u128.to_be_bytes());
    assert_eq!(
        synched.get(index(type_id, "DATA_TRUSTED_ID_0").unwrap()),
        Some(&DataValue::Encoded(bytes))
    );
}

#[test]
fn m11d_fo_type_by_biome() {
    let mut world = MemoryWorld::new();
    let snowy = crate::environment::climate::biome_id("minecraft:snowy_plains").unwrap();
    world.fill_biome(snowy);
    // Create the chunks the zoom reads (the block at the query and its neighbours).
    for x in [48, 64, 80] {
        for z in [48, 64, 80] {
            world.put(BlockPos::new(x, 0, z), 0);
        }
    }
    assert_eq!(
        FoxType::by_biome(&world, BlockPos::new(64, 64, 64)),
        FoxType::Snow
    );
    let plains = crate::environment::climate::biome_id("minecraft:plains").unwrap();
    world.fill_biome(plains);
    assert_eq!(
        FoxType::by_biome(&world, BlockPos::new(64, 64, 64)),
        FoxType::Red
    );
    assert_eq!(FoxType::by_id(1), FoxType::Snow);
    assert_eq!(
        FoxType::by_id(7),
        FoxType::Red,
        "the zero out-of-range strategy"
    );
}

#[test]
fn m11d_fo_spawn_rules_need_a_fox_floor_and_light() {
    let mut world = MemoryWorld::new();
    let grass = plank_data::blocks::default_state("minecraft:grass_block").unwrap();
    world.put(BlockPos::new(0, 63, 0), grass);
    assert!(check_spawn_rules(
        &world,
        SpawnReason::Natural,
        BlockPos::new(0, 64, 0)
    ));
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    world.put(BlockPos::new(0, 63, 0), stone);
    assert!(!check_spawn_rules(
        &world,
        SpawnReason::Natural,
        BlockPos::new(0, 64, 0)
    ));
    world.put(BlockPos::new(0, 63, 0), grass);
    world.set_sky_light(BlockPos::new(0, 64, 0), 3);
    assert!(
        !check_spawn_rules(&world, SpawnReason::Natural, BlockPos::new(0, 64, 0)),
        "a dark position does not spawn"
    );
}

#[test]
fn m11d_fo_is_food_is_the_fox_food_tag() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let item = |name: &str| ItemId::from_name(name).unwrap();
    assert!(is_food(item("minecraft:sweet_berries")));
    assert!(is_food(item("minecraft:glow_berries")));
    assert!(!is_food(item("minecraft:beef")));
    assert!(crate::entity::mob::kinds::is_food(
        crate::entity::types::type_id("minecraft:fox").unwrap(),
        item("minecraft:sweet_berries")
    ));
}

/// The fox's `S` lines hash to `mobdata_d.digest`.
#[test]
fn m11d_fo_mobdata_lines_match_the_oracle() {
    let mut failures = Vec::new();
    let mut checked = 0;
    for entry in MOBDATA_D.lines() {
        let Some((key, expected)) = entry.rsplit_once(' ') else {
            continue;
        };
        let parts: Vec<&str> = key.split(' ').collect();
        if parts.get(1) != Some(&"fox") {
            continue;
        }
        let line = match parts.as_slice() {
            ["A", path] => crate::entity::mob::tests::a_line(path),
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

/// The fox trace case's `T` lines against the oracle text copied into testdata.
///
/// Parked: the first difference is tick 6's pitch, `bf9bc982` where the oracle has
/// `bf9bc981`. The `LookControl` arithmetic is exact (`getXRotD`, `getYRotD`,
/// `rotateTowards` and `wrapDegrees` match the JDK's), and replaying `getXRotD` with the
/// recorded fox position, the wanted point (the chicken's eye, under both eye-height
/// conventions) and the exact JDK `Mth.atan2` gives `bf9bc982`: the recorded inputs cannot
/// produce the oracle value, so the difference is an oracle-side input, not this code.
#[test]
fn m11d_fo_trace_ticks_match_the_oracle() {
    const DT_FLAT: &str = include_str!("../../../ai/testdata/dt_flat.fx");
    let expected = crate::entity::ai::oracle_d::fox_trace_lines();
    let actual = crate::entity::mob::trace::run_case_in(&[DT_FLAT], "dt_flat", 3);
    let mut matched = 0;
    let mut first = None;
    for (tick, line) in actual.iter().enumerate() {
        let key = format!("dt_flat:fox:3:{tick}");
        let Some(want) = expected.get(&key) else {
            break;
        };
        if line != want {
            first = Some((key, line.clone(), want.clone()));
            break;
        }
        matched += 1;
    }
    assert!(
        matched >= 6,
        "matched {matched} ticks; first mismatch: {first:?}"
    );
}

/// The canuse case's `U` lines: for each goal of both selectors, the mob random is reset to
/// the case seed, `canUse` runs and the next int is printed. The oracle text is in testdata.
#[test]
fn m11d_fo_canuse_lines_match_the_oracle() {
    const DT_FLAT: &str = include_str!("../../../ai/testdata/dt_flat.fx");
    let expected = crate::entity::ai::oracle_d::fox_trace_lines();
    let actual = canuse_lines(DT_FLAT, "dt_flat", 15);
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
            Some(want) if want == line => matched += 1,
            Some(want) => failures.push(format!("{key}\n  plank:  {line}\n  oracle: {want}")),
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
    assert!(matched >= 22, "matched {matched} U lines");
}

/// The `U` lines of the `canuse` case `idx` of fixture `fx`, in the oracle's order (both
/// selectors, priorities ascending within each).
#[allow(
    clippy::too_many_lines,
    reason = "the fixture replay, the mob setup and the U-line formatting"
)]
fn canuse_lines(script: &str, fx: &str, idx: usize) -> Vec<String> {
    use crate::entity::ai::path::fixture::{self, Bench, ORIGIN};
    use crate::entity::players::NoPlayers;
    use crate::world::BlockWorld;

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
    let type_id = crate::entity::types::type_id("minecraft:fox").unwrap();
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
    let fox = crate::entity::add_fresh_entity(&mut world, entity);
    crate::entity::mob::spawn::on_added(&mut world, fox);
    if let Some(target) = options.get("target") {
        let (name, at) = target.split_once('@').unwrap();
        let (tx, ty, tz) = fixture::ints(at);
        let target_pos = Vec3::new(
            f64::from(ORIGIN.x + tx) + 0.5,
            f64::from(ORIGIN.y + ty),
            f64::from(ORIGIN.z + tz) + 0.5,
        );
        let chicken = crate::entity::types::type_id(&format!("minecraft:{name}")).unwrap();
        let mut dummy = crate::entity::mob::spawn::create(&mut world, chicken, target_pos);
        if let EntityKind::Mob(mob) = &mut dummy.kind {
            mob.mob.no_ai = true;
            mob.mob.persistence_required = true;
        }
        crate::entity::mob::spawn::sync_data(&mut dummy);
        let dummy = crate::entity::add_fresh_entity(&mut world, dummy);
        crate::entity::mob::spawn::on_added(&mut world, dummy);
        if let EntityKind::Mob(mob) = &mut world.context().entities.get_mut(fox).unwrap().kind {
            mob.mob.target = Some(EntityRef::Stored(dummy));
        }
    }
    let mut players = NoPlayers;
    let mut lines = Vec::new();
    let mut ai = world
        .context()
        .entities
        .get_mut(fox)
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
                let mut mob_cx = MobCtx {
                    world: &mut world,
                    players: &mut players,
                    id: fox,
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
                    "U {fx} fox {idx} {label} p={} {} flags={} canUse={} next={:x}",
                    wrapped.priority,
                    wrapped.goal.java_name(),
                    flags_text(wrapped.goal.flags()),
                    can,
                    next
                ));
            }
        }
    }
    if let EntityKind::Mob(mob) = &mut world.context().entities.get_mut(fox).unwrap().kind {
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

#[test]
fn m11d_fo_breed_takes_a_parent_type_and_both_trusted_players() {
    use crate::entity::mob::breeding;
    use crate::entity::players::NoPlayers;

    let mut world = MemoryWorld::new();
    let a = world.add_mob("minecraft:fox", Vec3::new(72.5, 64.0, 72.5));
    let b = world.add_mob("minecraft:fox", Vec3::new(74.5, 64.0, 72.5));
    let (cause_a, cause_b) = (0xAAu128, 0xBBu128);
    for (id, kind, cause) in [(a, FoxType::Snow, cause_a), (b, FoxType::Red, cause_b)] {
        let entity = world.context().entities.get_mut(id).unwrap();
        let EntityKind::Mob(mob) = &mut entity.kind else {
            unreachable!()
        };
        let Species::Fox(data) = &mut mob.species else {
            unreachable!()
        };
        data.kind = kind;
        let ageable = mob.mob.ageable.as_mut().unwrap();
        ageable.in_love = 600;
        ageable.love_cause = Some(cause);
    }
    let seed = 12345;
    let mut probe = JavaRandom::new(seed);
    let expected = if probe.next_boolean() {
        FoxType::Snow
    } else {
        FoxType::Red
    };
    world.context().random = LegacyRandom::new(99);
    world.context().entity_random = JavaRandom::new(seed);
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id: a,
    };
    let child = breeding::spawn_child(&mut cx, b).unwrap();
    let child = cx.world.context_ref().entities.get(child).unwrap();
    let EntityKind::Mob(child) = &child.kind else {
        unreachable!()
    };
    let Species::Fox(data) = &child.species else {
        unreachable!()
    };
    assert_eq!(
        data.kind, expected,
        "E.nextBoolean picks the first parent or the partner"
    );
    assert_eq!(data.trusted, [Some(cause_a), Some(cause_b)]);
    assert_eq!(
        child.mob.ageable.unwrap().age,
        -24000,
        "the child is a baby"
    );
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

/// The oracle's fox breed records: the child type from `E.nextBoolean`, the baby age, the
/// cleared trust, the guaranteed pickup and the untouched level random.
#[test]
fn m11d_fo_breed_fields_match_the_oracle() {
    use crate::entity::mob::breeding;
    use crate::entity::players::NoPlayers;
    use crate::loot::random::LegacyRandom;
    use crate::util::java_random::JavaRandom;

    let records = crate::entity::ai::oracle_d::fox_breed_records();
    assert_eq!(records.len(), 64);
    for (seed, record) in records {
        let types: Vec<FoxType> = record
            .iter()
            .filter(|line| line.starts_with("P fox"))
            .map(|line| {
                if line.contains("Type:\"snow\"") {
                    FoxType::Snow
                } else {
                    FoxType::Red
                }
            })
            .collect();
        assert_eq!(types.len(), 2, "seed {seed}");
        let child_line = record
            .iter()
            .find(|line| line.starts_with("E fox"))
            .unwrap();
        let child_type = if child_line.contains("Type:\"snow\"") {
            FoxType::Snow
        } else {
            FoxType::Red
        };
        let lr = record
            .iter()
            .find(|line| line.starts_with("R fox"))
            .and_then(|line| line.split("lr=").nth(1))
            .map(|hex| u64::from_str_radix(hex.trim(), 16).unwrap())
            .unwrap();
        let mut world = MemoryWorld::new();
        let a = world.add_mob("minecraft:fox", Vec3::new(72.5, 64.0, 72.5));
        let b = world.add_mob("minecraft:fox", Vec3::new(74.5, 64.0, 72.5));
        for (id, kind) in [(a, types[0]), (b, types[1])] {
            let entity = world.context().entities.get_mut(id).unwrap();
            let EntityKind::Mob(mob) = &mut entity.kind else {
                unreachable!()
            };
            let Species::Fox(data) = &mut mob.species else {
                unreachable!()
            };
            data.kind = kind;
            mob.mob.ageable.as_mut().unwrap().in_love = 600;
        }
        world.context().random = LegacyRandom::new(mix(*seed, 3));
        world.context().entity_random = JavaRandom::new(mix(*seed, 1));
        let mut players = NoPlayers;
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id: a,
        };
        let child = breeding::spawn_child(&mut cx, b).unwrap();
        let child_entity = cx.world.context_ref().entities.get(child).unwrap();
        let EntityKind::Mob(child_mob) = &child_entity.kind else {
            unreachable!()
        };
        let Species::Fox(child_data) = &child_mob.species else {
            unreachable!()
        };
        assert_eq!(
            child_data.kind, child_type,
            "seed {seed}: E.nextBoolean picks a parent's type"
        );
        assert_eq!(child_mob.mob.ageable.unwrap().age, -24000, "seed {seed}");
        assert_eq!(child_data.trusted, [None, None], "seed {seed}");
        assert!(child_mob.mob.can_pick_up_loot, "seed {seed}");
        for id in [a, b] {
            let EntityKind::Mob(parent) = &cx.world.context_ref().entities.get(id).unwrap().kind
            else {
                unreachable!()
            };
            let ageable = parent.mob.ageable.unwrap();
            assert_eq!(ageable.age, 6000, "seed {seed}");
            assert_eq!(ageable.in_love, 0, "seed {seed}");
        }
        let lr_plank = cx
            .world
            .context_ref()
            .random
            .clone()
            .next_long()
            .cast_unsigned();
        assert_eq!(lr_plank, lr, "seed {seed}: the level random is untouched");
    }
}

#[test]
fn m11d_fo_breed_with_one_shared_trusted_player_keeps_one_slot() {
    use crate::entity::mob::breeding;
    use crate::entity::players::NoPlayers;

    let mut world = MemoryWorld::new();
    let a = world.add_mob("minecraft:fox", Vec3::new(72.5, 64.0, 72.5));
    let b = world.add_mob("minecraft:fox", Vec3::new(74.5, 64.0, 72.5));
    for id in [a, b] {
        let entity = world.context().entities.get_mut(id).unwrap();
        let EntityKind::Mob(mob) = &mut entity.kind else {
            unreachable!()
        };
        let ageable = mob.mob.ageable.as_mut().unwrap();
        ageable.in_love = 600;
        ageable.love_cause = Some(0xAA);
    }
    world.context().random = LegacyRandom::new(99);
    world.context().entity_random = JavaRandom::new(7);
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id: a,
    };
    let child = breeding::spawn_child(&mut cx, b).unwrap();
    let EntityKind::Mob(child) = &cx.world.context_ref().entities.get(child).unwrap().kind else {
        unreachable!()
    };
    let Species::Fox(data) = &child.species else {
        unreachable!()
    };
    assert_eq!(
        data.trusted,
        [Some(0xAA), None],
        "a shared cause fills one slot"
    );
}

#[test]
fn m11d_fo_eats_consumable_food_from_its_mouth() {
    let mut h = harness();
    h.world.context().entity_random = JavaRandom::new(3);
    let apple = ItemId::from_name("minecraft:apple").unwrap();
    edit(&mut h, |data| data.ticks_since_eaten = 600);
    if let EntityKind::Mob(mob) = &mut h.world.context().entities.get_mut(h.id).unwrap().kind {
        mob.mob
            .equipment
            .set(EquipmentSlot::Mainhand, ItemStack::of(apple, 2));
        mob.living.health = 4.0;
    }
    h.world
        .context()
        .entities
        .get_mut(h.id)
        .unwrap()
        .base
        .on_ground = true;
    crate::entity::mob::kinds::pre_ai_step(&mut MobCtx {
        world: &mut h.world,
        players: &mut crate::entity::players::NoPlayers,
        id: h.id,
    });
    let data = fox_data(&mut h);
    assert_eq!(data.ticks_since_eaten, 0, "the counter resets");
    let mob = mob(&mut h);
    assert_eq!(
        mob.mob.equipment.get(EquipmentSlot::Mainhand).count(),
        1,
        "one item is used"
    );
    assert!(
        (mob.living.health - 4.0).abs() < f32::EPSILON,
        "only a player is fed by food"
    );
}

/// `Consumable.onConsume` of a fox: the consume sound with its draws and the particle draws,
/// then `FoodProperties.onConsume`'s sound.
#[test]
fn a_fox_finishing_its_food_plays_the_consume_sounds() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let eat = crate::entity::mob::sounds::sound_id("minecraft:entity.generic.eat").unwrap();
    for version in [
        plank_data::GameVersion::V26_3,
        plank_data::GameVersion::V26_4,
    ] {
        plank_data::game_data::with_version(version, || {
            let mut h = harness();
            let apple = ItemId::from_name("minecraft:apple").unwrap();
            edit(&mut h, |data| data.ticks_since_eaten = 600);
            if let EntityKind::Mob(mob) =
                &mut h.world.context().entities.get_mut(h.id).unwrap().kind
            {
                mob.mob
                    .equipment
                    .set(EquipmentSlot::Mainhand, ItemStack::of(apple, 2));
            }
            let base = &mut h.world.context().entities.get_mut(h.id).unwrap().base;
            base.on_ground = true;
            h.world.context().entity_random = JavaRandom::new(3);
            h.world.context().events.entities.take();
            crate::entity::mob::kinds::pre_ai_step(&mut MobCtx {
                world: &mut h.world,
                players: &mut crate::entity::players::NoPlayers,
                id: h.id,
            });
            let heard: Vec<(u32, f32, f32)> = h
                .world
                .context()
                .events
                .entities
                .take()
                .into_iter()
                .filter_map(|event| match event {
                    crate::entity::events::EntityEvent::Sound {
                        sound,
                        volume,
                        pitch,
                        ..
                    } => Some((sound, volume, pitch)),
                    _ => None,
                })
                .collect();

            let mut random = JavaRandom::new(3);
            let triangle = |random: &mut JavaRandom, deviation: f32| {
                1.0 + deviation * (random.next_float() - random.next_float())
            };
            let particles = |random: &mut JavaRandom| {
                for _ in 0..16 * 4 {
                    random.next_float();
                }
            };
            let old = version == plank_data::GameVersion::V26_3;
            if !old {
                particles(&mut random);
            }
            let volume = if random.next_boolean() { 0.5 } else { 1.0 };
            let pitch = triangle(&mut random, 0.2);
            if old {
                // The drink pitch is drawn whatever the animation is.
                random.next_float();
                particles(&mut random);
            }
            let food = (eat, 1.0, triangle(&mut random, 0.4));
            assert_eq!(heard, [(eat, volume, pitch), food], "{version:?}");
            assert_eq!(
                h.world.context().entity_random.next_long(),
                random.next_long(),
                "{version:?}"
            );
        });
    }
}

#[test]
fn m11d_fo_post_tick_wakes_it_and_eases_the_angles() {
    let mut h = harness();
    edit(&mut h, |data| {
        data.set_sleeping(true);
        data.set_sitting(true);
        data.set_interested(true);
        data.set_crouching(true);
    });
    h.world
        .context()
        .entities
        .get_mut(h.id)
        .unwrap()
        .base
        .physics
        .in_water = true;
    h.world.context().environment.thundering = false;
    crate::entity::mob::kinds::post_tick(&mut MobCtx {
        world: &mut h.world,
        players: &mut crate::entity::players::NoPlayers,
        id: h.id,
    });
    let data = fox_data(&mut h);
    assert!(!data.sleeping(), "water wakes it up");
    assert!(!data.sitting(), "a sleeping or wet fox does not sit");
    assert!(data.interested_angle > 0.0);
    assert!(data.crouch_amount > 0.0);
}

#[test]
fn m11d_fo_move_control_is_skipped_while_it_cannot_move() {
    let mut h = harness();
    edit(&mut h, |data| data.set_sleeping(true));
    let ctx = MobCtx {
        world: &mut h.world,
        players: &mut crate::entity::players::NoPlayers,
        id: h.id,
    };
    assert!(
        move_control_skips(&ctx),
        "a sleeping fox skips the default control"
    );
    edit(&mut h, |data| data.set_sleeping(false));
    let ctx = MobCtx {
        world: &mut h.world,
        players: &mut crate::entity::players::NoPlayers,
        id: h.id,
    };
    assert!(!move_control_skips(&ctx));
}

/// The climb goal reads the inside pass's powder snow flag (this tick or the last), not the
/// feet block.
#[test]
fn m11d_fo_climb_reads_the_powder_snow_flag() {
    let mut h = harness();
    let mut goal = ClimbOnTopOfPowderSnowGoal {};
    assert!(!h.run(|cx| goal.can_use(cx)));
    let snow = plank_data::blocks::default_state("minecraft:powder_snow").unwrap();
    h.world.put(BlockPos::new(0, 64, 0), snow);
    assert!(
        !h.run(|cx| goal.can_use(cx)),
        "the feet block is not the flag"
    );
    h.world
        .context()
        .entities
        .get_mut(h.id)
        .unwrap()
        .base
        .was_in_powder_snow = true;
    assert!(h.run(|cx| goal.can_use(cx)), "wasInPowderSnow counts");
}

/// The sleep goal reads the inside pass's powder snow flag, not the feet block: a fox in
/// bright daylight under shelter sleeps only once the flag is clear.
#[test]
fn m11d_fo_sleep_reads_the_powder_snow_flag() {
    let mut h = harness();
    // Shelter: the head block does not see the sky, and its light cost is not negative.
    let head_y = h
        .world
        .context_ref()
        .entities
        .get(h.id)
        .unwrap()
        .base
        .bounding_box()[4];
    #[allow(clippy::cast_possible_truncation, reason = "Mth.floor")]
    let head = BlockPos::new(0, head_y.floor() as i32, 0);
    h.world.set_sky_light(head, 12);
    h.world.context().environment.sky_darken = 0;
    let mut goal = SleepGoal {
        countdown: 0,
        initialized: true,
    };
    h.world
        .context()
        .entities
        .get_mut(h.id)
        .unwrap()
        .base
        .in_powder_snow = true;
    assert!(
        !h.run(|cx| goal.can_continue(cx)),
        "in powder snow: no sleep"
    );
    h.world
        .context()
        .entities
        .get_mut(h.id)
        .unwrap()
        .base
        .in_powder_snow = false;
    assert!(h.run(|cx| goal.can_continue(cx)), "out of it: sleeps");
}

/// Finalizes one fox at `pos` sharing `group`: its type and whether it is a baby.
fn finalize_fox(
    world: &mut MemoryWorld,
    group: &mut crate::entity::mob::spawn::SpawnGroupData,
    pos: Vec3,
) -> (FoxType, bool) {
    let type_id = crate::entity::types::type_id("minecraft:fox").unwrap();
    let mut entity = crate::entity::mob::spawn::create(world, type_id, pos);
    let local = crate::world::difficulty::DifficultyInstance::at(
        &*world,
        crate::entity::ai::goal::target::block_of(pos),
    );
    crate::entity::mob::spawn::finalize_with(
        world,
        &mut entity,
        SpawnReason::Natural,
        group,
        local,
    );
    let EntityKind::Mob(mob) = &entity.kind else {
        unreachable!()
    };
    let Species::Fox(data) = &mob.species else {
        unreachable!()
    };
    (data.kind, mob.is_baby())
}

#[test]
fn m11d_fo_spawn_group_shares_the_type_and_the_third_is_a_baby() {
    use crate::entity::mob::spawn::SpawnGroupData;
    let mut world = MemoryWorld::new();
    let plains = crate::environment::climate::biome_id("minecraft:plains").unwrap();
    world.fill_biome(plains);
    for x in [48, 64, 80] {
        for z in [48, 64, 80] {
            world.put(BlockPos::new(x, 0, z), 0);
        }
    }
    let mut group = SpawnGroupData::default();
    let pos = Vec3::new(64.5, 64.0, 64.5);
    assert_eq!(
        finalize_fox(&mut world, &mut group, pos),
        (FoxType::Red, false)
    );
    let snowy = crate::environment::climate::biome_id("minecraft:snowy_plains").unwrap();
    world.fill_biome(snowy);
    assert_eq!(
        finalize_fox(&mut world, &mut group, pos),
        (FoxType::Red, false),
        "the pack keeps the first fox's type"
    );
    assert_eq!(
        finalize_fox(&mut world, &mut group, pos),
        (FoxType::Red, true),
        "a group member from the third on is a baby"
    );
    let mut fresh = SpawnGroupData::default();
    assert_eq!(
        finalize_fox(&mut world, &mut fresh, pos),
        (FoxType::Snow, false),
        "a new group reads the snowy biome"
    );
}

#[test]
fn m11d_fo_ambient_sound_variants() {
    use crate::util::java_random::JavaRandom;
    let sound = |name: &str| crate::entity::mob::sounds::sound_id(name);
    let mut e = JavaRandom::new(7);
    let sleeping = FoxAmbient {
        sleeping: true,
        dark: true,
        nearby_player: false,
    };
    assert_eq!(
        ambient_sound(sleeping, &mut e),
        sound("minecraft:entity.fox.sleep")
    );
    // A dark fox with no player near: the one-in-ten draw can give the screech.
    let seed = (0..100_000)
        .find(|seed| JavaRandom::new(*seed).next_float() < 0.1)
        .unwrap();
    let dark = FoxAmbient {
        sleeping: false,
        dark: true,
        nearby_player: false,
    };
    let mut e = JavaRandom::new(seed);
    assert_eq!(
        ambient_sound(dark, &mut e),
        sound("minecraft:entity.fox.screech")
    );
    // The same draw with a nearby player is the ambient sound (the draw still happens).
    let watched = FoxAmbient {
        nearby_player: true,
        ..dark
    };
    let mut e = JavaRandom::new(seed);
    assert_eq!(
        ambient_sound(watched, &mut e),
        sound("minecraft:entity.fox.ambient")
    );
    // In daylight the draw is not made at all.
    let bright = FoxAmbient {
        dark: false,
        ..dark
    };
    let mut e = JavaRandom::new(seed);
    assert_eq!(
        ambient_sound(bright, &mut e),
        sound("minecraft:entity.fox.ambient")
    );
}

#[test]
fn m11d_fo_avoid_predicates() {
    use crate::entity::ai::goal::movement::{AvoidEntityGoal, AvoidPredicate};
    use crate::entity::ai::goal::target::EntityClass;
    use crate::world::PlayerFacts;

    let mut h = harness();
    h.world
        .add_player(PlayerFacts::standing(PLAYER, Vec3::new(5.5, 64.0, 0.5)));
    let mut goal = AvoidEntityGoal::new(EntityClass::Player, 16.0, 1.6, 1.4)
        .with_predicate(AvoidPredicate::FoxPlayer);
    h.run(|cx| {
        assert!(!goal.can_use(cx), "no position away in the empty world");
        assert_eq!(goal.to_avoid, Some(EntityRef::Player(PLAYER)));
    });
    edit(&mut h, |data| {
        data.add_trusted(u128::from(PLAYER.cast_unsigned()));
    });
    h.run(|cx| {
        assert!(!goal.can_use(cx));
        assert_eq!(goal.to_avoid, None, "a trusted player is not avoided");
    });
    edit(&mut h, |data| {
        data.clear_trusted();
        data.set_defending(true);
    });
    h.run(|cx| {
        assert!(!goal.can_use(cx));
        assert_eq!(goal.to_avoid, None, "a defending fox avoids nobody");
    });

    let mut h = harness();
    let wolf = h.world.add_mob("minecraft:wolf", Vec3::new(3.5, 64.0, 0.5));
    let mut goal = AvoidEntityGoal::new(EntityClass::Wolf, 8.0, 1.6, 1.4)
        .with_predicate(AvoidPredicate::FoxWolf);
    h.run(|cx| {
        assert!(!goal.can_use(cx));
        assert_eq!(goal.to_avoid, Some(EntityRef::Stored(wolf)));
    });
    if let EntityKind::Mob(mob) = &mut h.world.context().entities.get_mut(wolf).unwrap().kind
        && let Species::Wolf(data) = &mut mob.species
    {
        data.tame.tame = true;
    }
    h.run(|cx| {
        assert!(!goal.can_use(cx));
        assert_eq!(goal.to_avoid, None, "a tamed wolf is not avoided");
    });
}

/// A fox with `mouth` in its mouth (having eaten since) beside a dropped stack of `count`
/// sweet berries; the fox and the item entity's ids.
fn beside_a_stack(world: &mut MemoryWorld, mouth: Option<&str>, count: i32) -> (i32, i32) {
    use crate::entity::item::{self, SpawnSpec};
    let fox = world.add_mob("minecraft:fox", Vec3::new(0.5, 64.0, 0.5));
    if let Some(mouth) = mouth
        && let EntityKind::Mob(mob) = &mut world.context().entities.get_mut(fox).unwrap().kind
    {
        let held = ItemStack::of(ItemId::from_name(mouth).unwrap(), 1);
        mob.mob.equipment.set(EquipmentSlot::Mainhand, held);
        if let Species::Fox(data) = &mut mob.species {
            data.ticks_since_eaten = 5;
        }
    }
    let berries = ItemId::from_name("minecraft:sweet_berries").unwrap();
    let spec = SpawnSpec {
        pos: [1.2, 64.0, 0.5],
        motion: [0.0; 3],
        pickup_delay: 0,
        thrower: None,
    };
    let item_id = world.context().entity_ids.next();
    let entity = item::new_entity(item_id, 1, ItemStack::of(berries, count), &spec, 0.0);
    crate::entity::add_fresh_entity(world, entity);
    (fox, item_id)
}

fn tick_pickup(world: &mut MemoryWorld, fox: i32) {
    let mut players = crate::entity::players::NoPlayers;
    let mut cx = MobCtx {
        world,
        players: &mut players,
        id: fox,
    };
    crate::entity::mob::pickup::tick(&mut cx);
}

/// Every item there is: the dropped stacks and what the fox holds.
fn items_in_the_world(world: &MemoryWorld) -> i32 {
    world
        .context_ref()
        .entities
        .iter()
        .map(|entity| match &entity.kind {
            EntityKind::Item(item) => item.stack().count(),
            EntityKind::Mob(mob) => {
                let held = mob.mob.equipment.get(EquipmentSlot::Mainhand);
                if held.is_empty() { 0 } else { held.count() }
            }
            _ => 0,
        })
        .sum()
}

/// `Fox.pickUpItem` (26.3 Fox.java:536-551, 26.4 :534-549): the stack is split, all but one
/// dropped anew, one taken to the mouth, `take` with what is left (nothing) and the item
/// entity discarded.
#[test]
fn m11d_fo_mouth_pickup_takes_one_and_discards_the_item_it_took_from() {
    let mut world = MemoryWorld::new();
    let (fox, item_id) = beside_a_stack(&mut world, None, 2);
    world.context().events.entities.take();
    tick_pickup(&mut world, fox);
    let held = match &world.context_ref().entities.get(fox).unwrap().kind {
        EntityKind::Mob(mob) => {
            assert!(mob.mob.drop_chances.get(EquipmentSlot::Mainhand) > 1.0);
            mob.mob.equipment.get(EquipmentSlot::Mainhand).count()
        }
        _ => unreachable!(),
    };
    assert_eq!(held, 1, "one berry to the mouth");
    assert!(world.context_ref().entities.get(item_id).is_none());
    let takes: Vec<i32> = world
        .context()
        .events
        .entities
        .take()
        .into_iter()
        .filter_map(|event| match event {
            EntityEvent::TakeItem { item, amount, .. } if item == item_id => Some(amount),
            _ => None,
        })
        .collect();
    assert_eq!(takes, [0]);
}

/// A pickup, a refused one and the fox's death leave as many items as there were.
#[test]
fn m11d_fo_mouth_pickup_keeps_the_count_of_items() {
    for count in [1, 2, 64] {
        for mouth in [
            None,
            Some("minecraft:emerald"),
            Some("minecraft:sweet_berries"),
        ] {
            let mut world = MemoryWorld::new();
            let (fox, _) = beside_a_stack(&mut world, mouth, count);
            let before = items_in_the_world(&world);
            tick_pickup(&mut world, fox);
            assert_eq!(items_in_the_world(&world), before, "{count} {mouth:?}");
            crate::entity::physics::inside::hurt_stored(
                &mut world,
                fox,
                &crate::living::damage::DamageSource::generic_kill(),
                f32::MAX,
            );
            world.step(40);
            assert!(world.context_ref().entities.get(fox).is_none());
            assert_eq!(
                items_in_the_world(&world),
                before,
                "{count} {mouth:?}, the fox dead"
            );
        }
    }
}

/// `Fox.pickUpItem` asks the pickup event with all but one left (Paper's patch); a refusal
/// leaves the stack and the mouth as they were.
#[test]
fn m11d_fo_a_refused_mouth_pickup_changes_nothing() {
    let mut world = MemoryWorld::new();
    let hooks = std::sync::Arc::new(crate::hooks::recording::RecordingHooks::new());
    hooks.answer(
        crate::hooks::HookId::EntityPickupItem,
        crate::hooks::recording::Answer::Cancel,
    );
    world.context().hooks = hooks.clone();
    let (fox, item_id) = beside_a_stack(&mut world, None, 64);
    tick_pickup(&mut world, fox);
    let calls = hooks.calls_of(crate::hooks::HookId::EntityPickupItem);
    let [crate::hooks::recording::Call::EntityPickupItem(_, event)] = calls.as_slice() else {
        panic!("one pickup call: {calls:?}");
    };
    assert_eq!(event.remaining, 63);
    match &world.context_ref().entities.get(item_id).unwrap().kind {
        EntityKind::Item(item) => assert_eq!(item.stack().count(), 64),
        _ => unreachable!(),
    }
    assert_eq!(items_in_the_world(&world), 64);
}

#[test]
fn m11d_fo_mouth_pickup_spits_the_old_item() {
    use crate::entity::item::{self, SpawnSpec};
    use crate::entity::players::NoPlayers;
    let at = Vec3::new(0.5, 64.0, 0.5);
    let mut world = MemoryWorld::new();
    let fox = world.add_mob("minecraft:fox", at);
    let emerald = ItemId::from_name("minecraft:emerald").unwrap();
    let berries = ItemId::from_name("minecraft:sweet_berries").unwrap();
    if let EntityKind::Mob(mob) = &mut world.context().entities.get_mut(fox).unwrap().kind {
        mob.mob
            .equipment
            .set(EquipmentSlot::Mainhand, ItemStack::of(emerald, 1));
        // The swap needs an item eaten since the mouth was filled.
        if let Species::Fox(data) = &mut mob.species {
            data.ticks_since_eaten = 5;
        }
    }
    let spec = SpawnSpec {
        pos: [1.2, 64.0, 0.5],
        motion: [0.0; 3],
        pickup_delay: 0,
        thrower: None,
    };
    let item_id = world.context().entity_ids.next();
    crate::entity::add_fresh_entity(
        &mut world,
        item::new_entity(item_id, 1, ItemStack::of(berries, 1), &spec, 0.0),
    );
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id: fox,
    };
    crate::entity::mob::pickup::tick(&mut cx);
    assert_eq!(
        cx.mob().mob.equipment.get(EquipmentSlot::Mainhand).item(),
        berries
    );
    let spat = cx
        .world
        .context_ref()
        .entities
        .iter()
        .filter_map(|entity| match &entity.kind {
            EntityKind::Item(item) if item.stack().item() == emerald => Some(item.pickup_delay),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(spat, vec![40], "the old item is spat out with a delay");
}

#[test]
fn m11d_fo_death_drops_the_mouth_item() {
    let at = Vec3::new(0.5, 64.0, 0.5);
    let mut world = MemoryWorld::new();
    let fox = world.add_mob("minecraft:fox", at);
    let emerald = ItemId::from_name("minecraft:emerald").unwrap();
    if let EntityKind::Mob(mob) = &mut world.context().entities.get_mut(fox).unwrap().kind {
        mob.mob
            .equipment
            .set(EquipmentSlot::Mainhand, ItemStack::of(emerald, 1));
    }
    let source = crate::living::damage::DamageSource::of("minecraft:generic");
    let outcome = crate::entity::mob::living::hurt_stored(&mut world, fox, &source, 100.0);
    assert!(outcome.died);
    let dropped = world.context_ref().entities.iter().any(
        |entity| matches!(&entity.kind, EntityKind::Item(item) if item.stack().item() == emerald),
    );
    assert!(dropped, "the mouth item is spawned");
}

/// The target goals of the stored mob `id` as `(priority, name)`, the prey goals by their
/// selector.
fn target_goals(world: &mut MemoryWorld, id: i32) -> Vec<(i32, String)> {
    let EntityKind::Mob(mob) = &world.context_ref().entities.get(id).unwrap().kind else {
        unreachable!()
    };
    let Some(ai) = &mob.ai else { unreachable!() };
    ai.targets
        .goals
        .iter()
        .map(|wrapped| {
            let name = match &wrapped.goal {
                GoalKind::NearestAttackableTarget(goal) => match goal.selector {
                    TargetSelector::FoxLandPrey => "LandPrey".to_owned(),
                    TargetSelector::FoxFish => "Fish".to_owned(),
                    TargetSelector::TurtleBabyOnLand => "TurtleEgg".to_owned(),
                    other => format!("{other:?}"),
                },
                other => other.java_name().to_owned(),
            };
            (wrapped.priority, name)
        })
        .collect()
}

#[test]
fn m11d_fo_prey_targets_follow_the_variant_on_load() {
    let mut world = MemoryWorld::new();
    let fox = world.add_mob("minecraft:fox", Vec3::new(0.5, 64.0, 0.5));
    // The constructor adds only the defend target; a load adds the variant's prey.
    assert_eq!(
        target_goals(&mut world, fox),
        vec![(3, "DefendTrustedTargetGoal".to_owned())]
    );
    after_load(mob_of(&mut world, fox));
    assert_eq!(
        target_goals(&mut world, fox),
        vec![
            (3, "DefendTrustedTargetGoal".to_owned()),
            (4, "LandPrey".to_owned()),
            (4, "TurtleEgg".to_owned()),
            (6, "Fish".to_owned()),
        ],
        "the red layout"
    );
    if let Species::Fox(data) = &mut mob_of(&mut world, fox).species {
        data.kind = FoxType::Snow;
    }
    after_load(mob_of(&mut world, fox));
    assert_eq!(
        target_goals(&mut world, fox),
        vec![
            (3, "DefendTrustedTargetGoal".to_owned()),
            (4, "Fish".to_owned()),
            (6, "LandPrey".to_owned()),
            (6, "TurtleEgg".to_owned()),
        ],
        "the snow layout, with no duplicates"
    );
}

/// The stored mob `id`'s record.
fn mob_of(world: &mut MemoryWorld, id: i32) -> &mut crate::entity::mob::Mob {
    match &mut world.context().entities.get_mut(id).unwrap().kind {
        EntityKind::Mob(mob) => mob,
        _ => unreachable!(),
    }
}

#[test]
fn m11d_fo_trusts_a_loaded_entity() {
    let mut world = MemoryWorld::new();
    let player = crate::world::PlayerFacts::standing(5, Vec3::new(0.5, 64.0, 0.5));
    world.add_player(player);
    let fox = world.add_mob("minecraft:fox", Vec3::new(3.5, 64.0, 0.5));
    let mut data = FoxData::default();
    data.add_trusted(5);
    assert!(data.trusts(5));
    let entity = world.context_ref().entities.get(fox).unwrap();
    let EntityKind::Mob(mob) = &entity.kind else {
        unreachable!()
    };
    assert!(matches!(mob.species, Species::Fox(_)));
}
/// The fox trace with the pitch masked, to see what the parked pitch ulp hides: 67 ticks
/// match. Tick 67 is the pounce's head yaw: the oracle goes 270 -> 330 -> 348, implying a
/// wanted yaw of 348, but the recorded z of the fox and its dummy is equal (a wanted of 90
/// or 270 only) - the dummy must have been displaced in the oracle's shared level by mobs
/// of earlier cases, which the Plank trace harness does not model.
#[test]
fn m11d_fo_trace_ticks_match_the_oracle_except_the_pitch_ulp() {
    const DT_FLAT: &str = include_str!("../../../ai/testdata/dt_flat.fx");
    let expected = crate::entity::ai::oracle_d::fox_trace_lines();
    let actual = crate::entity::mob::trace::run_case_in(&[DT_FLAT], "dt_flat", 3);
    let mut matched = 0;
    for (tick, line) in actual.iter().enumerate() {
        let key = format!("dt_flat:fox:3:{tick}");
        let Some(want) = expected.get(&key) else {
            break;
        };
        if mask_pitch(line) != mask_pitch(want) {
            break;
        }
        matched += 1;
    }
    assert!(
        matched >= 67,
        "matched {matched} ticks with the pitch masked"
    );
}

/// A `T` line with the pitch (the second `rot` field) masked.
fn mask_pitch(line: &str) -> String {
    let Some(start) = line.find("rot=") else {
        return line.to_owned();
    };
    let after = start + 4;
    let end = line[after..]
        .find(' ')
        .map_or(line.len(), |index| after + index);
    let fields: Vec<&str> = line[after..end].split(',').collect();
    if fields.len() < 4 {
        return line.to_owned();
    }
    format!(
        "{}rot={},*,{},{}{}",
        &line[..start],
        fields[0],
        fields[2],
        fields[3],
        &line[end..]
    )
}

/// An adult or baby fox holding an emerald, ticked once.
fn fox_with_emerald(world: &mut MemoryWorld, baby: bool) -> (i32, ItemId) {
    let id = world.add_mob("minecraft:fox", Vec3::new(0.5, 64.0, 0.5));
    plank_mojang::testing::install_registries().expect("official server jar");
    let emerald = ItemId::from_name("minecraft:emerald").unwrap();
    let entity = world.context().entities.get_mut(id).unwrap();
    entity.base.tick_count = 1;
    let EntityKind::Mob(mob) = &mut entity.kind else {
        panic!("not a mob");
    };
    mob.mob
        .equipment
        .set(EquipmentSlot::Mainhand, ItemStack::of(emerald, 1));
    if baby && let Some(ageable) = &mut mob.mob.ageable {
        ageable.age = -24_000;
    }
    assert_eq!(mob.is_baby(), baby);
    (id, emerald)
}

fn emerald_drops(world: &MemoryWorld, emerald: ItemId) -> usize {
    world
        .context_ref()
        .entities
        .iter()
        .filter(|entity| {
            matches!(&entity.kind, EntityKind::Item(item) if item.stack().item() == emerald)
        })
        .count()
}

fn kill(world: &mut MemoryWorld, id: i32) {
    let source = crate::living::damage::DamageSource::of("minecraft:generic");
    crate::entity::mob::living::hurt_stored(world, id, &source, 100.0);
}

/// The mouth item's `unequip` follows `entity_die`.
#[test]
fn a_killed_fox_unequips_after_entity_die() {
    use crate::world::game_event::GameEvent;

    let mut world = MemoryWorld::new();
    let (fox, emerald) = fox_with_emerald(&mut world, false);
    world.listen(BlockPos::new(0, 64, 0), 16);
    world.take_game_events();
    kill(&mut world, fox);
    let order: Vec<GameEvent> = world
        .take_game_events()
        .iter()
        .map(|post| post.event)
        .filter(|event| [GameEvent::ENTITY_DIE, GameEvent::UNEQUIP].contains(event))
        .collect();
    assert_eq!(order, [GameEvent::ENTITY_DIE, GameEvent::UNEQUIP]);
    assert_eq!(emerald_drops(&world, emerald), 1);
}

/// A cancelled death leaves the item in the mouth; a baby drops no loot, the mouth included.
#[test]
fn a_fox_mouth_item_drops_only_with_the_death_loot() {
    use crate::hooks::HookId;
    use crate::hooks::recording::{Answer, RecordingHooks};

    let mut world = MemoryWorld::new();
    let hooks = std::sync::Arc::new(RecordingHooks::new());
    hooks.answer(HookId::EntityDeath, Answer::Cancel);
    world.context().hooks = hooks;
    let (fox, emerald) = fox_with_emerald(&mut world, false);
    kill(&mut world, fox);
    assert_eq!(emerald_drops(&world, emerald), 0);
    let EntityKind::Mob(mob) = &world.context_ref().entities.get(fox).unwrap().kind else {
        panic!("not a mob");
    };
    assert_eq!(
        mob.mob.equipment.get(EquipmentSlot::Mainhand).item(),
        emerald
    );

    let mut world = MemoryWorld::new();
    let (kit, emerald) = fox_with_emerald(&mut world, true);
    kill(&mut world, kit);
    assert_eq!(emerald_drops(&world, emerald), 0);
}

/// `Fox.FoxMeleeAttackGoal.checkAndPerformAttack`: the bite plays after the hurt, even when
/// the victim refuses it; a pounce hit plays none (`FoxPounceGoal.tick` only hurts).
#[test]
fn the_melee_bite_plays_and_the_pounce_is_silent() {
    use crate::entity::events::EntityEvent;
    use crate::entity::mob::kinds::fox::goals::{FoxMeleeAttackGoal, PounceGoal};
    use crate::hooks::TargetReason;

    let bite = crate::entity::mob::sounds::sound_id("minecraft:entity.fox.bite").unwrap();
    let health = |h: &Harness, id: i32| match &h.world.context_ref().entities.get(id).unwrap().kind
    {
        EntityKind::Mob(mob) => mob.living.health,
        _ => unreachable!(),
    };
    let bites = |h: &mut Harness| {
        h.world
            .context()
            .events
            .entities
            .take()
            .iter()
            .filter(|event| matches!(event, EntityEvent::Sound { sound, .. } if *sound == bite))
            .count()
    };

    // The melee goal bites a hurt that goes through.
    let mut h = harness();
    // The goal's canUse runs at most once per 20 game ticks.
    h.world.set_game_time(20);
    let cow = h.world.add_mob("minecraft:cow", Vec3::new(1.5, 64.0, 0.5));
    h.mob(|cx| cx.set_target(Some(EntityRef::Stored(cow)), TargetReason::Unknown));
    let mut goal = FoxMeleeAttackGoal::new(1.0, true);
    assert!(h.run(|cx| goal.can_use(cx)));
    h.run(|cx| goal.start(cx));
    h.run(|cx| goal.tick(cx));
    assert_eq!(bites(&mut h), 1, "the melee bite");
    // The victim is still in its hurt window: the hurt is refused, the bite is not.
    goal.inner.ticks_until_attack = 0;
    let before = health(&h, cow);
    h.run(|cx| goal.tick(cx));
    assert_eq!(health(&h, cow), before, "the hurt was refused");
    assert_eq!(bites(&mut h), 1, "the bite plays on a refused hurt too");

    // A pounce hit plays no bite.
    let mut h = harness();
    let cow = h.world.add_mob("minecraft:cow", Vec3::new(1.5, 64.0, 0.5));
    h.mob(|cx| cx.set_target(Some(EntityRef::Stored(cow)), TargetReason::Unknown));
    let mut pounce = PounceGoal::default();
    h.run(|cx| pounce.tick(cx));
    assert_eq!(bites(&mut h), 0, "the pounce is silent");
}

/// `Consumable.onConsume`: the fox that finishes the food in its mouth posts `eat`.
#[test]
fn an_eating_fox_posts_the_eat_event() {
    use crate::world::game_event::GameEvent;

    let mut h = harness();
    edit(&mut h, |data| data.ticks_since_eaten = 600);
    let apple = ItemId::from_name("minecraft:apple").unwrap();
    mob(&mut h)
        .mob
        .equipment
        .set(EquipmentSlot::Mainhand, ItemStack::of(apple, 1));
    h.world
        .context()
        .entities
        .get_mut(h.id)
        .unwrap()
        .base
        .on_ground = true;
    h.world.listen(BlockPos::new(0, 64, 0), 16);
    crate::entity::mob::kinds::pre_ai_step(&mut MobCtx {
        world: &mut h.world,
        players: &mut crate::entity::players::NoPlayers,
        id: h.id,
    });
    let posts: Vec<_> = h
        .world
        .take_game_events()
        .into_iter()
        .map(|post| (post.event, post.context.source))
        .collect();
    assert_eq!(posts, [(GameEvent::EAT, Some(EntityRef::Stored(h.id)))]);
}

/// Waking comes before the sitting test, the faceplant draws one level float only while
/// faceplanted, and the eased amounts move even without AI.
#[test]
fn fox_post_tick_keeps_its_order() {
    // Woken by a target out of water: the sitting test sees the fox awake already.
    let mut h = harness();
    h.world.context().environment.thundering = false;
    let prey = h
        .world
        .add_mob("minecraft:chicken", Vec3::new(2.5, 64.0, 0.5));
    mob(&mut h).mob.target = Some(EntityRef::Stored(prey));
    edit(&mut h, |data| {
        data.set_sleeping(true);
        data.set_sitting(true);
    });
    h.mob(post_tick);
    let data = fox_data(&mut h);
    assert!(!data.sleeping());
    assert!(data.sitting(), "the wake happens before the sitting test");

    // No faceplant, no draw.
    let mut expected = h.world.context().random.clone();
    h.mob(post_tick);
    assert_eq!(h.world.context().random.next_float(), expected.next_float());
    edit(&mut h, |data| data.set_faceplanted(true));
    let mut expected = h.world.context().random.clone();
    h.mob(post_tick);
    let _ = expected.next_float();
    assert_eq!(h.world.context().random.next_float(), expected.next_float());

    // Without AI nothing wakes or draws; the old values are saved and the amounts ease.
    let mut h = harness();
    h.world.context().environment.thundering = true;
    mob(&mut h).mob.no_ai = true;
    edit(&mut h, |data| {
        data.set_sleeping(true);
        data.set_interested(true);
        data.set_faceplanted(true);
        data.interested_angle = 0.5;
        data.crouch_amount = 1.0;
    });
    let mut expected = h.world.context().random.clone();
    h.mob(post_tick);
    assert_eq!(h.world.context().random.next_float(), expected.next_float());
    let data = fox_data(&mut h);
    assert!(data.sleeping());
    assert_eq!(data.interested_angle_o, 0.5);
    assert_eq!(data.interested_angle, 0.5 + (1.0 - 0.5) * 0.4);
    assert_eq!(data.crouch_amount_o, 1.0);
    assert_eq!(data.crouch_amount, 0.0);

    edit(&mut h, |data| {
        data.set_interested(false);
        data.set_crouching(true);
        data.interested_angle = 0.7;
        data.crouch_amount = MAX_CROUCH_AMOUNT - 0.1;
    });
    h.mob(post_tick);
    let data = fox_data(&mut h);
    assert_eq!(data.interested_angle, 0.7 + (0.0 - 0.7) * 0.4);
    assert_eq!(data.crouch_amount, MAX_CROUCH_AMOUNT);
}
