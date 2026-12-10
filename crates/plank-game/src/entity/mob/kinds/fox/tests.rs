//! FO's fox tests: the record codec, the synched values, the spawn type, the spawn rule,
//! food, breeding trust, the mouth item and the tick rules.

#![allow(clippy::unwrap_used, clippy::float_cmp, reason = "test data")]

use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ItemId, ItemStack};
use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};

use super::*;
use crate::entity::EntityKind;
use crate::entity::ai::test_support::Harness;
use crate::entity::data::{DataValue, index};
use crate::entity::mob::tests::{digest, spawn_line};
use crate::hooks::SpawnReason;
use crate::loot::random::LegacyRandom;
use crate::util::java_random::JavaRandom;
use crate::world::memory::MemoryWorld;

/// The committed M11d mob data digest.
const MOBDATA_D: &str = include_str!("../../../ai/testdata/mobdata_d.digest");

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
    assert!(mob.living.health > 4.0, "food heals");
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
