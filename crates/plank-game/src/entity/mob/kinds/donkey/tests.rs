//! HC's focused tests for the chested horses (`m11d_hc`): the chest codec and columns, the
//! chest use, the donkey and mule offspring table, and the `mobdata_d` / `spawn_d` oracle
//! lines.

use plank_nbt::{Compound, Tag};
use plank_types::Vec3;

use super::*;
use crate::entity::mob::inventory::{HORSE_SLOTS, MobInventory};
use crate::entity::mob::kinds::abstract_chested_horse::ChestData;
use crate::entity::mob::kinds::abstract_chested_horse::test_support::{
    heightmap_name, navigation_line, placement_name, sorted_lists, spawn_world,
};
use crate::entity::mob::species::Species;
use crate::world::BlockWorld;
use crate::world::memory::MemoryWorld;

const AT: Vec3 = Vec3::new(8.5, 64.0, 8.5);
const PLAYER: i32 = 5;

fn donkey_type() -> i32 {
    crate::entity::types::type_id("minecraft:donkey").unwrap()
}

fn horse_type() -> i32 {
    crate::entity::types::type_id("minecraft:horse").unwrap()
}

fn item(name: &str) -> plank_items::ItemId {
    plank_items::ItemId::from_name(name).unwrap()
}

fn stack(name: &str, count: i32) -> plank_items::ItemStack {
    plank_mojang::testing::install_registries().expect("official server jar");
    plank_items::ItemStack::of(item(name), count)
}

#[test]
fn m11d_hc_chest_codec_writes_the_flag_and_the_items_only_with_a_chest() {
    let mut data = DonkeyData::default();
    let mut out = Compound::new();
    data.save(&mut out);
    assert_eq!(out.get("ChestedHorse"), Some(&Tag::Byte(0)));
    assert_eq!(out.get("Items"), None, "no chest, no items");
    data.horse.inventory.set(
        crate::entity::mob::inventory::CHEST_START,
        plank_items::ItemSlot::from_stack(stack("minecraft:stone", 3)),
    );
    let mut chested = Compound::new();
    data.save(&mut chested);
    assert_eq!(
        chested.get("Items"),
        None,
        "an unchested horse writes no items"
    );

    data.chest.chested = true;
    let mut out = Compound::new();
    data.save(&mut out);
    assert_eq!(out.get("ChestedHorse"), Some(&Tag::Byte(1)));
    let items = out.list("Items").expect("the chest items");
    assert_eq!(items.len(), 1);
    let mut back = DonkeyData::default();
    back.load(&out);
    assert!(back.chest.chested);
    let start = crate::entity::mob::inventory::CHEST_START;
    assert_eq!(
        back.horse.inventory.get(start).stack(),
        Some(&stack("minecraft:stone", 3)),
        "the first chest slot"
    );
    assert_eq!(
        back.horse.inventory.get(start + 1).stack(),
        None,
        "the empty slots stay empty"
    );
}

#[test]
fn m11d_hc_chest_columns_are_five_when_chested() {
    let mut data = DonkeyData::default();
    assert_eq!(data.chest.columns(), 0);
    data.chest.chested = true;
    assert_eq!(data.chest.columns(), 5);
    assert_eq!(HORSE_SLOTS, 17, "the shared horse inventory");
}

#[test]
fn m11d_hc_removing_the_chest_empties_the_inventory() {
    let mut inventory = MobInventory::horse();
    inventory.set(
        3,
        plank_items::ItemSlot::from_stack(stack("minecraft:dirt", 2)),
    );
    let mut chest = ChestData { chested: true };
    chest.set_chest(false, &mut inventory);
    assert!(!chest.chested);
    assert!(inventory.is_empty());
}

#[test]
fn m11d_hc_chest_is_equipped_by_use_on_a_tamed_adult() {
    use crate::interaction::place_context::Hand;
    use crate::interaction::use_on::{InteractionResult, SwingSource};
    let mut world = MemoryWorld::new();
    let mut facts = crate::world::PlayerFacts::standing(PLAYER, AT);
    facts.hands[0] = item("minecraft:chest");
    world.add_player(facts);
    let id = world.add_mob("minecraft:donkey", AT);
    let mut players = world.memory_players().clone();
    {
        let mut cx = crate::entity::mob::MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        assert_eq!(
            interact(&mut cx, PLAYER, Hand::Main),
            InteractionResult::Success(SwingSource::Server),
            "a chest on an untamed donkey rears"
        );
        {
            let crate::entity::EntityKind::Mob(mob) =
                &mut cx.world.context().entities.get_mut(id).unwrap().kind
            else {
                panic!()
            };
            let Species::Donkey(data) = &mut mob.species else {
                panic!()
            };
            data.horse.tame.tame = true;
        }
        assert_eq!(
            interact(&mut cx, PLAYER, Hand::Main),
            InteractionResult::Success(SwingSource::Server),
            "a chest on a tamed donkey"
        );
    }
    let entity = world.context_ref().entities.get(id).unwrap();
    let crate::entity::EntityKind::Mob(mob) = &entity.kind else {
        panic!()
    };
    let Species::Donkey(data) = &mob.species else {
        panic!()
    };
    assert!(data.chest.chested);
}

#[test]
fn m11d_hc_donkey_offspring_table() {
    let mut world = MemoryWorld::new();
    let donkey = world.add_mob("minecraft:donkey", AT);
    let horse = world.add_mob("minecraft:horse", Vec3::new(3.5, 64.0, 8.5));
    let other = world.add_mob("minecraft:donkey", Vec3::new(5.5, 64.0, 8.5));
    let mut players = world.memory_players().clone();
    let mut cx = crate::entity::mob::MobCtx {
        world: &mut world,
        players: &mut players,
        id: donkey,
    };
    for (partner, expected) in [(horse, "minecraft:mule"), (other, "minecraft:donkey")] {
        let crate::entity::mob::breeding::BreedOffspring::Child(child) =
            get_breed_offspring(&mut cx, partner)
        else {
            panic!("a child")
        };
        assert_eq!(
            crate::entity::types::type_name(child.base.type_id),
            Some(expected)
        );
    }
}

#[test]
fn m11d_hc_horse_and_donkey_are_of_one_breed_class() {
    let horse = Species::for_type(horse_type());
    let donkey = Species::for_type(donkey_type());
    let mule = Species::for_type(crate::entity::types::type_id("minecraft:mule").unwrap());
    let matches = crate::entity::mob::kinds::breed_class_matches;
    assert!(matches(&donkey, &horse));
    assert!(matches(&horse, &donkey));
    assert!(!matches(&mule, &donkey), "a mule is sterile");
    assert!(!matches(&mule, &mule), "a mule is sterile");
    let cow = Species::for_type(crate::entity::types::type_id("minecraft:cow").unwrap());
    assert!(!matches(&donkey, &cow));
}

#[test]
fn m11d_hc_donkey_health_draw_is_two_ints() {
    use crate::loot::random::{LegacyRandom, RandomSource};
    let mut random = LegacyRandom::new(0);
    let mut replay = LegacyRandom::new(0);
    let health = abstract_horse::generate_max_health(&mut random);
    let replayed =
        15.0 + f64::from(replay.next_int_bounded(8)) + f64::from(replay.next_int_bounded(9));
    assert_eq!(f64::from(health), replayed, "15 + nextInt(8) + nextInt(9)");
}

/// The donkey's and mule's `A` and `S` lines hash to `mobdata_d.digest`.
#[test]
fn m11d_hc_mobdata_lines_match_the_oracle() {
    use crate::entity::mob::tests::{digest, spawn_line};
    use crate::hooks::SpawnReason;
    const DIGEST: &str = include_str!("../../../ai/testdata/mobdata_d.digest");
    let mut failures = Vec::new();
    let mut checked = 0;
    for entry in DIGEST.lines() {
        let Some((key, expected)) = entry.rsplit_once(' ') else {
            continue;
        };
        let parts: Vec<&str> = key.split(' ').collect();
        if !matches!(parts.get(1).copied(), Some("donkey" | "mule")) {
            continue;
        }
        let line = match parts.as_slice() {
            ["A", path] => crate::entity::mob::tests::a_line(path),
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
        if digest(&sorted_lists(&line)) != expected {
            failures.push(format!("{key}\n  plank: {line}"));
        }
    }
    assert!(
        checked >= 38,
        "the donkey and mule A and S lines ({checked})"
    );
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The four HC kinds' `N` lines hash to `mobdata_d.digest` (the navigation properties,
/// including the skeleton horse's missing float goal).
#[test]
fn m11d_hc_navigation_lines_match_the_oracle() {
    const DIGEST: &str = include_str!("../../../ai/testdata/mobdata_d.digest");
    let expected: std::collections::HashMap<&str, &str> = DIGEST
        .lines()
        .filter_map(|line| line.rsplit_once(' '))
        .collect();
    for name in ["donkey", "mule", "skeleton_horse", "zombie_horse"] {
        let mut world = MemoryWorld::new();
        let id = world.add_mob(&format!("minecraft:{name}"), AT);
        let line = navigation_line(&world, id, name);
        let key = format!("N {name}");
        let hash = expected
            .get(key.as_str())
            .unwrap_or_else(|| panic!("the {key} line"));
        assert_eq!(crate::entity::mob::tests::digest(&line), *hash, "{line}");
    }
}

/// The HC `R` lines in the `ds_` fixtures hash to `spawn_d.digest`.
#[test]
fn m11d_hc_spawn_lines_match_the_oracle() {
    use crate::entity::ai::path::fixture;
    use crate::entity::mob::placement::{
        check_mob_rule, check_obstruction, check_position, check_type_rule, heightmap_for,
        placement_for,
    };
    use crate::loot::random::{LegacyRandom, RandomSource};
    use crate::util::java_random::JavaRandom;

    const SCRIPT: &str = include_str!("../../../ai/testdata/d_spawn.fx");
    const DIGEST: &str = include_str!("../../../ai/testdata/spawn_d.digest");
    const TYPES: [&str; 4] = ["donkey", "mule", "skeleton_horse", "zombie_horse"];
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
                .filter(|name| TYPES.contains(name))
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
                    let entity = crate::entity::mob::spawn::create(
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
                    let type_rule = check_type_rule(
                        &world,
                        type_id,
                        crate::hooks::SpawnReason::Natural,
                        pos,
                        &mut l,
                    );
                    let mob_rule =
                        check_mob_rule(&world, &entity, crate::hooks::SpawnReason::Natural, &mut l);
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
    // The committed script has the placement case of three fixtures (the digest also
    // keeps R lines of fixtures whose script text is not committed).
    assert_eq!(checked, 24, "four kinds, 3 fixtures, 2 seeds");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
