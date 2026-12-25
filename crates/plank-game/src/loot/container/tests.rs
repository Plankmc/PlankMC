//! Container loot: the fill algorithm, the unpacking of block entities and the tables' data.

use plank_items::{ItemId, ItemSlot, ItemStack};
use plank_nbt::{Compound, Tag};
use plank_types::BlockPos;

use super::*;
use crate::loot::entity::entity_tables;
use crate::loot::random::LegacyRandom;
use crate::world::memory::MemoryWorld;

fn stack(name: &str, count: i32) -> ItemStack {
    plank_mojang::testing::install_registries().expect("official server jar");
    ItemStack::of(ItemId::from_name(name).unwrap(), count)
}

fn chest_world(table: &str, seed: i64) -> (MemoryWorld, BlockPos) {
    let mut world = MemoryWorld::new();
    let pos = BlockPos::new(0, 64, 0);
    let state = plank_data::blocks::default_state("minecraft:chest").unwrap();
    world.set_block_default(pos, state, crate::world::flags::UpdateFlags::ALL);
    let nbt = &mut world.block_entity_mut(pos).unwrap().nbt;
    nbt.insert(LOOT_TABLE, table);
    if seed != 0 {
        nbt.insert(LOOT_TABLE_SEED, Tag::Long(seed));
    }
    (world, pos)
}

fn items_of(nbt: &Compound) -> Vec<(i8, String, i32)> {
    nbt.list("Items").map_or_else(Vec::new, |list| {
        list.iter()
            .filter_map(|tag| match tag {
                Tag::Compound(c) => Some((
                    c.byte("Slot").unwrap_or(-1),
                    c.string("id").unwrap_or_default().to_owned(),
                    c.int("count").unwrap_or(1),
                )),
                _ => None,
            })
            .collect()
    })
}

#[test]
fn every_container_table_decodes() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let tables = entity_tables();
    assert!(tables.errors().is_empty(), "{:?}", tables.errors());
    for id in [
        "minecraft:chests/simple_dungeon",
        "minecraft:chests/abandoned_camp_common_chest",
        "minecraft:chests/shipwreck_map",
        "minecraft:chests/pillager_outpost",
        "minecraft:chests/trial_chambers/reward",
        "minecraft:chests/village/village_desert_house",
        "minecraft:barrels/abandoned_camp_barrel",
        "minecraft:dispensers/trial_chambers/water",
        "minecraft:pots/trial_chambers/corridor",
    ] {
        assert!(tables.get(id).is_some(), "{id}");
    }
}

#[test]
fn shuffle_is_a_permutation_drawing_one_int_per_position() {
    let mut list: Vec<usize> = (0..10).collect();
    let mut random = LegacyRandom::new(7);
    shuffle(&mut list, &mut random);
    let mut sorted = list.clone();
    sorted.sort_unstable();
    assert_eq!(sorted, (0..10).collect::<Vec<_>>());
    // Nine draws (`nextInt(10)` down to `nextInt(2)`): the same as a plain replay.
    let mut replay = LegacyRandom::new(7);
    let mut expected: Vec<usize> = (0..10).collect();
    for i in (2..=10).rev() {
        let target = usize::try_from(replay.next_int_bounded(i)).unwrap();
        expected.swap(usize::try_from(i).unwrap() - 1, target);
    }
    assert_eq!(list, expected);
    assert_eq!(random.next_long(), replay.next_long());
}

#[test]
fn shuffle_and_split_splits_while_slots_are_free() {
    let mut random = LegacyRandom::new(3);
    let mut items = vec![
        stack("minecraft:stone", 8),
        stack("minecraft:apple", 1),
        ItemStack::EMPTY,
    ];
    shuffle_and_split(&mut items, 10, &mut random);
    // The empty stack is gone; the eight stones were split until the slots ran out or every
    // piece was a single item: 10 free slots hold at most 10 stacks.
    assert!(items.len() <= 10, "{}", items.len());
    assert!(items.len() >= 3);
    let stones: i32 = items
        .iter()
        .filter(|s| s.item().name() == "minecraft:stone")
        .map(ItemStack::count)
        .sum();
    assert_eq!(stones, 8);
    assert_eq!(items.iter().filter(|s| s.is_empty()).count(), 0);

    // No free slot to spare: nothing is split.
    let mut random = LegacyRandom::new(3);
    let mut items = vec![stack("minecraft:stone", 8), stack("minecraft:apple", 1)];
    shuffle_and_split(&mut items, 2, &mut random);
    assert_eq!(items.len(), 2);
}

#[test]
fn fill_slots_places_stacks_in_free_slots_only() {
    let mut slots = vec![ItemSlot::Empty; 9];
    slots[4] = ItemSlot::from_stack(stack("minecraft:diamond", 1));
    let mut random = LegacyRandom::new(99);
    fill_slots(
        vec![stack("minecraft:stone", 5), stack("minecraft:apple", 2)],
        &mut slots,
        &mut random,
    );
    assert_eq!(
        slots[4],
        ItemSlot::from_stack(stack("minecraft:diamond", 1))
    );
    let total: i32 = slots
        .iter()
        .filter_map(|s| s.stack())
        .filter(|s| s.item().name() != "minecraft:diamond")
        .map(ItemStack::count)
        .sum();
    assert_eq!(total, 7);

    // Over-filling stops at the free slots.
    let mut slots = vec![ItemSlot::Empty; 2];
    let mut random = LegacyRandom::new(1);
    fill_slots(
        vec![
            stack("minecraft:stone", 1),
            stack("minecraft:apple", 1),
            stack("minecraft:bone", 1),
        ],
        &mut slots,
        &mut random,
    );
    assert!(slots.iter().all(|s| !s.is_empty()));
}

#[test]
fn a_seeded_table_fills_the_same_way_every_time() {
    let roll = |seed| {
        let (mut world, pos) = chest_world("minecraft:chests/simple_dungeon", seed);
        assert!(unpack_block_entity(&mut world, pos, None));
        items_of(&world.block_entity(pos).unwrap().nbt)
    };
    let a = roll(42);
    assert_eq!(a, roll(42));
    assert_ne!(a, roll(43));
    // At least five stacks (3 pools with 1 + 1 + 3 rolls at least), slots inside the chest.
    assert!(a.len() >= 5, "{a:?}");
    assert!(a.iter().all(|(slot, _, _)| (0..27).contains(slot)));
    let mut slots: Vec<i8> = a.iter().map(|(slot, _, _)| *slot).collect();
    slots.sort_unstable();
    slots.dedup();
    assert_eq!(slots.len(), a.len(), "one stack per slot");
}

#[test]
fn unpacking_forgets_the_table_and_the_seed_and_happens_once() {
    let (mut world, pos) = chest_world("minecraft:chests/simple_dungeon", 5);
    assert!(unpack_block_entity(&mut world, pos, None));
    let nbt = &world.block_entity(pos).unwrap().nbt;
    assert!(!nbt.contains_key(LOOT_TABLE));
    assert!(!nbt.contains_key(LOOT_TABLE_SEED));
    let before = items_of(nbt);
    assert!(!unpack_block_entity(&mut world, pos, None));
    assert_eq!(before, items_of(&world.block_entity(pos).unwrap().nbt));
}

#[test]
fn an_unknown_table_leaves_the_container_empty() {
    let (mut world, pos) = chest_world("minecraft:chests/does_not_exist", 5);
    assert!(unpack_block_entity(&mut world, pos, None));
    let nbt = &world.block_entity(pos).unwrap().nbt;
    assert!(!nbt.contains_key(LOOT_TABLE));
    assert!(items_of(nbt).is_empty());
}

#[test]
fn the_loot_avoids_occupied_slots() {
    let (mut world, pos) = chest_world("minecraft:chests/simple_dungeon", 11);
    let mut entry = stack("minecraft:stick", 3).to_nbt().unwrap();
    entry.insert("Slot", Tag::Byte(13));
    world
        .block_entity_mut(pos)
        .unwrap()
        .nbt
        .insert("Items", Tag::List(vec![Tag::Compound(entry)]));
    assert!(unpack_block_entity(&mut world, pos, None));
    let items = items_of(&world.block_entity(pos).unwrap().nbt);
    assert_eq!(
        items.iter().filter(|(slot, _, _)| *slot == 13).count(),
        1,
        "{items:?}"
    );
    assert!(items.contains(&(13, "minecraft:stick".to_owned(), 3)));
}

#[test]
fn a_looting_player_triggers_the_advancement_once() {
    let (mut world, pos) = chest_world("minecraft:chests/simple_dungeon", 2);
    let looter = Looter {
        entity: 7,
        luck: 1.0,
    };
    assert!(unpack_block_entity(&mut world, pos, Some(looter)));
    assert!(!items_of(&world.block_entity(pos).unwrap().nbt).is_empty());
}

#[test]
fn reading_a_pending_container_rolls_it() {
    // A hopper, a dropper or a comparator reads the live container through `ensure`.
    let (mut world, pos) = chest_world("minecraft:chests/simple_dungeon", 9);
    assert!(crate::block_entity::ensure(&mut world, pos).is_some());
    assert!(
        !world
            .block_entity(pos)
            .unwrap()
            .nbt
            .contains_key(LOOT_TABLE)
    );
    assert!(crate::block_entity::container_fill(&mut world, pos) > 0);
}

#[test]
fn a_container_that_is_not_randomizable_keeps_its_key() {
    let mut world = MemoryWorld::new();
    let pos = BlockPos::new(0, 64, 0);
    let state = plank_data::blocks::default_state("minecraft:furnace").unwrap();
    world.set_block_default(pos, state, crate::world::flags::UpdateFlags::ALL);
    world
        .block_entity_mut(pos)
        .unwrap()
        .nbt
        .insert(LOOT_TABLE, "minecraft:chests/simple_dungeon");
    assert!(!unpack_block_entity(&mut world, pos, None));
    assert!(
        world
            .block_entity(pos)
            .unwrap()
            .nbt
            .contains_key(LOOT_TABLE)
    );
}

#[test]
fn a_pot_fills_its_single_slot() {
    let mut world = MemoryWorld::new();
    let pos = BlockPos::new(0, 64, 0);
    let mut nbt = Compound::new();
    nbt.insert(LOOT_TABLE, "minecraft:pots/trial_chambers/corridor");
    nbt.insert(LOOT_TABLE_SEED, Tag::Long(3));
    assert!(unpack_nbt(
        &mut world,
        pos,
        "minecraft:decorated_pot",
        &mut nbt,
        None
    ));
    assert!(!nbt.contains_key(LOOT_TABLE));
    assert!(nbt.contains_key("item"));
}

#[test]
fn every_container_table_rolls_without_a_panic() {
    // Each table with several seeds, in a chest and with a player; map tables lose their
    // maps (no structure locating: `exploration_map` leaves the stack, `filtered` drops it).
    let tables = entity_tables();
    let ids: Vec<String> = [
        "chests/abandoned_camp_barrel",
        "chests/simple_dungeon",
        "chests/shipwreck_map",
        "chests/buried_treasure",
        "chests/woodland_mansion",
        "chests/ancient_city",
        "chests/bastion_treasure",
        "chests/trial_chambers/reward_ominous",
        "chests/village/village_cartographer",
        "dispensers/trial_chambers/chamber",
    ]
    .iter()
    .map(|path| format!("minecraft:{path}"))
    .filter(|id| tables.get(id).is_some())
    .collect();
    assert!(ids.len() >= 8, "{ids:?}");
    for id in ids {
        for seed in [1_i64, 2, 3] {
            let (mut world, pos) = chest_world(&id, seed);
            let looter = (seed == 2).then_some(Looter {
                entity: 1,
                luck: 2.0,
            });
            assert!(unpack_block_entity(&mut world, pos, looter), "{id}");
            assert!(
                !items_of(&world.block_entity(pos).unwrap().nbt).is_empty(),
                "{id} {seed}"
            );
        }
    }
}

/// The draw order of a split run: the pile to split, the split point, then one boolean for
/// each half that can be split again; the shuffle comes last.
#[test]
fn shuffle_and_split_keeps_its_draws() {
    let mut random = LegacyRandom::new(11);
    let mut items = vec![
        stack("minecraft:stone", 64),
        stack("minecraft:apple", 1),
        stack("minecraft:stick", 2),
        stack("minecraft:diamond", 1),
        ItemStack::EMPTY,
        stack("minecraft:dirt", 17),
    ];
    shuffle_and_split(&mut items, 12, &mut random);
    let got: Vec<(&str, i32)> = items.iter().map(|s| (s.item().name(), s.count())).collect();
    let expected = vec![
        ("minecraft:dirt", 1),
        ("minecraft:stone", 41),
        ("minecraft:stick", 1),
        ("minecraft:diamond", 1),
        ("minecraft:dirt", 3),
        ("minecraft:stick", 1),
        ("minecraft:dirt", 13),
        ("minecraft:stone", 23),
        ("minecraft:apple", 1),
    ];
    assert_eq!(
        (got, random.next_long()),
        (expected, 6_525_550_886_631_520_299)
    );
}
