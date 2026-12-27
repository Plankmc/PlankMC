use std::collections::BTreeMap;
use std::sync::Arc;

use plank_data::blocks::{block, default_state};
use plank_items::components::records::Enchantments;
use plank_items::registry::{Enchantments as EnchantmentRegistry, Ref};
use plank_items::{ComponentType, ComponentValue, ItemId, ItemStack};
use plank_nbt::Tag;
use plank_types::BlockPos;
use plank_world::BlockEntity;

use super::drops::{self, Breaker, DropRandom};
use super::eval::Neighbours;
use super::*;
use crate::world::BlockWorld;
use crate::world::events::WorldEvent;
use crate::world::memory::MemoryWorld;

fn state(name: &str) -> u16 {
    default_state(name).unwrap()
}

fn item(name: &str) -> ItemId {
    ItemId::from_name(name).unwrap()
}

pub(crate) fn tool(name: &str, enchantments: &[(&str, i32)]) -> ItemStack {
    plank_mojang::testing::install_registries().expect("official server jar");
    let mut stack = ItemStack::of(item(name), 1);
    if !enchantments.is_empty() {
        let levels: BTreeMap<Ref<EnchantmentRegistry>, i32> = enchantments
            .iter()
            .map(|(name, level)| (Ref::from_name(name).unwrap(), *level))
            .collect();
        stack.set(
            ComponentType::ENCHANTMENTS,
            ComponentValue::Enchantments(Arc::new(Enchantments { levels })),
        );
    }
    stack
}

fn roll(
    world: &mut MemoryWorld,
    random: &mut DropRandom,
    state: u16,
    tool: &ItemStack,
) -> Vec<ItemStack> {
    let pos = BlockPos::new(0, 64, 0);
    let around = Neighbours::at(&*world, pos);
    drops::block_drops(
        world,
        random,
        pos,
        state,
        None,
        around,
        Breaker {
            entity: Some(1),
            tool,
        },
    )
}

fn summary(stacks: &[ItemStack]) -> Vec<(&'static str, i32)> {
    stacks
        .iter()
        .map(|s| (s.item().name(), s.count()))
        .collect()
}

#[test]
fn every_block_table_decodes() {
    let tables = block_tables();
    assert!(tables.errors().is_empty(), "{:#?}", tables.errors());
    assert_eq!(tables.len(), 1201);
    assert!(block_table(state("minecraft:air")).is_none());
    assert!(block_table(state("minecraft:stone")).is_some());
}

#[test]
fn stone_drops_cobblestone() {
    let mut world = MemoryWorld::new();
    let mut random = DropRandom::new(2);
    let stone = state("minecraft:stone");
    let pick = tool("minecraft:diamond_pickaxe", &[]);
    assert_eq!(
        summary(&roll(&mut world, &mut random, stone, &pick)),
        [("minecraft:cobblestone", 1)]
    );
    let silk = tool("minecraft:diamond_pickaxe", &[("minecraft:silk_touch", 1)]);
    assert_eq!(
        summary(&roll(&mut world, &mut random, stone, &silk)),
        [("minecraft:stone", 1)]
    );
    // The table does not check the tool: the hand-break refusal is `hasCorrectToolForDrops`.
    assert_eq!(
        summary(&roll(&mut world, &mut random, stone, &ItemStack::EMPTY)),
        [("minecraft:cobblestone", 1)]
    );
}

#[test]
fn slab_double_drops_two() {
    let mut world = MemoryWorld::new();
    let mut random = DropRandom::new(2);
    let slab = block("minecraft:stone_slab").unwrap();
    let double = slab.state_with(&[("type", "double")]).unwrap();
    let bottom = slab.state_with(&[("type", "bottom")]).unwrap();
    let pick = tool("minecraft:wooden_pickaxe", &[]);
    assert_eq!(
        summary(&roll(&mut world, &mut random, double, &pick)),
        [("minecraft:stone_slab", 2)]
    );
    assert_eq!(
        summary(&roll(&mut world, &mut random, bottom, &pick)),
        [("minecraft:stone_slab", 1)]
    );
}

#[test]
fn ore_silk_touch_and_fortune_distribution() {
    let mut world = MemoryWorld::new();
    let mut random = DropRandom::new(7);
    let ore = state("minecraft:diamond_ore");
    let silk = tool("minecraft:diamond_pickaxe", &[("minecraft:silk_touch", 1)]);
    assert_eq!(
        summary(&roll(&mut world, &mut random, ore, &silk)),
        [("minecraft:diamond_ore", 1)]
    );
    let plain = tool("minecraft:diamond_pickaxe", &[]);
    assert_eq!(
        summary(&roll(&mut world, &mut random, ore, &plain)),
        [("minecraft:diamond", 1)]
    );

    // Fortune III (`ore_drops`): count × (max(nextInt(5) − 1, 0) + 1): 1, 1, 2, 3, 4 equally
    // likely, mean 2.2.
    let fortune = tool("minecraft:diamond_pickaxe", &[("minecraft:fortune", 3)]);
    let mut histogram = [0u32; 5];
    let rolls = 20_000;
    for _ in 0..rolls {
        let drops = roll(&mut world, &mut random, ore, &fortune);
        assert_eq!(drops.len(), 1);
        assert_eq!(drops[0].item().name(), "minecraft:diamond");
        histogram[usize::try_from(drops[0].count()).unwrap()] += 1;
    }
    assert_eq!(histogram[0], 0);
    let share = |n: u32| f64::from(n) / f64::from(rolls);
    assert!((share(histogram[1]) - 0.4).abs() < 0.02, "{histogram:?}");
    for count in histogram.iter().skip(2) {
        assert!((share(*count) - 0.2).abs() < 0.02, "{histogram:?}");
    }

    // Redstone ore: 4–5 dust, Fortune adds `uniform_bonus_count` (0..=level).
    let redstone = state("minecraft:redstone_ore");
    let mut seen_max = 0;
    for _ in 0..2000 {
        let drops = roll(&mut world, &mut random, redstone, &fortune);
        let count = drops.iter().map(ItemStack::count).sum::<i32>();
        assert!((4..=8).contains(&count), "{count}");
        seen_max = seen_max.max(count);
    }
    assert_eq!(seen_max, 8);
}

#[test]
fn leaves_shears_and_random_chances() {
    let mut world = MemoryWorld::new();
    let mut random = DropRandom::new(4);
    let leaves = state("minecraft:oak_leaves");
    let shears = tool("minecraft:shears", &[]);
    assert_eq!(
        summary(&roll(&mut world, &mut random, leaves, &shears)),
        [("minecraft:oak_leaves", 1)]
    );
    // By hand: saplings at 5 %, sticks at 2 % (1–2), apples at 0.5 %; mostly nothing.
    let mut saplings = 0;
    for _ in 0..10_000 {
        for stack in roll(&mut world, &mut random, leaves, &ItemStack::EMPTY) {
            assert_ne!(stack.item().name(), "minecraft:oak_leaves");
            if stack.item().name() == "minecraft:oak_sapling" {
                saplings += 1;
            }
        }
    }
    assert!((400..600).contains(&saplings), "{saplings}");
}

#[test]
fn location_check_and_entity_conditions() {
    let mut world = MemoryWorld::new();
    let mut random = DropRandom::new(6);
    let grass = block("minecraft:tall_grass").unwrap();
    let lower = grass.state_with(&[("half", "lower")]).unwrap();
    let upper = grass.state_with(&[("half", "upper")]).unwrap();
    world.put(BlockPos::new(0, 65, 0), upper);
    let shears = tool("minecraft:shears", &[]);
    // Lower half with the upper half above, sheared: two short grass.
    assert_eq!(
        summary(&roll(&mut world, &mut random, lower, &shears)),
        [("minecraft:short_grass", 2)]
    );
    world.put(BlockPos::new(0, 65, 0), state("minecraft:air"));
    assert!(roll(&mut world, &mut random, lower, &shears).is_empty());

    // Snow layers drop snowballs only when an entity broke them.
    let snow = block("minecraft:snow")
        .unwrap()
        .state_with(&[("layers", "3")])
        .unwrap();
    let shovel = tool("minecraft:iron_shovel", &[]);
    assert_eq!(
        summary(&roll(&mut world, &mut random, snow, &shovel)),
        [("minecraft:snowball", 3)]
    );
    let pos = BlockPos::new(0, 64, 0);
    let around = Neighbours::at(&world, pos);
    let nobody = drops::block_drops(
        &mut world,
        &mut random,
        pos,
        snow,
        None,
        around,
        Breaker::NONE,
    );
    assert!(nobody.is_empty());
}

fn block_entity(kind: &str, pos: BlockPos) -> BlockEntity {
    let kind = plank_items::registry::id_of("minecraft:block_entity_type", kind).unwrap();
    BlockEntity::new_at(kind, pos.x, pos.y, pos.z).unwrap()
}

fn items_list(entries: &[(&str, i32, i8)]) -> Tag {
    Tag::List(
        entries
            .iter()
            .map(|(name, count, slot)| {
                Tag::Compound(
                    ItemStack::of(item(name), *count)
                        .to_nbt()
                        .unwrap()
                        .with("Slot", *slot),
                )
            })
            .collect(),
    )
}

#[test]
fn shulker_box_keeps_contents() {
    let mut world = MemoryWorld::new();
    let mut random = DropRandom::new(1);
    let pos = BlockPos::new(2, 64, 2);
    let shulker = state("minecraft:red_shulker_box");
    let mut entity = block_entity("minecraft:shulker_box", pos);
    entity.nbt.insert(
        "Items",
        items_list(&[("minecraft:diamond", 3, 0), ("minecraft:stone", 64, 26)]),
    );
    entity
        .nbt
        .insert("CustomName", Tag::String("Loot".to_owned()));

    // The loot table copies the contents and the name into the dropped item.
    let around = Neighbours::at(&world, pos);
    let drops = drops::block_drops(
        &mut world,
        &mut random,
        pos,
        shulker,
        Some(&entity),
        around,
        Breaker::NONE,
    );
    assert_eq!(summary(&drops), [("minecraft:red_shulker_box", 1)]);
    let Some(ComponentValue::Container(contents)) = drops[0].get(ComponentType::CONTAINER) else {
        panic!("no container component: {:?}", drops[0]);
    };
    assert_eq!(contents.items.len(), 27);
    assert_eq!(contents.items[0].as_ref().unwrap().count, 3);
    assert_eq!(
        contents.items[26].as_ref().unwrap().item.name(),
        "minecraft:stone"
    );
    assert!(drops[0].get(ComponentType::CUSTOM_NAME).is_some());

    // Removing the block entity scatters nothing: the contents stay in the item.
    drops::pre_remove_side_effects(&mut world, &mut random.level, pos, shulker, &entity);
    assert!(world.context().events.events().is_empty());

    // A creative player's break drops the box itself with its contents.
    assert!(drops::creative_shulker_drop(
        &mut world, pos, shulker, &entity
    ));
    let events: Vec<WorldEvent> = world.context().events.drain().collect();
    let [WorldEvent::SpawnItem { stack, pos: at, .. }] = events.as_slice() else {
        panic!("{events:?}");
    };
    assert_eq!(stack.item().name(), "minecraft:red_shulker_box");
    assert!(stack.get(ComponentType::CONTAINER).is_some());
    assert_eq!(*at, [2.5, 64.5, 2.5]);
}

/// Removing an unopened shulker box (a blast, a piston) does not roll its pending table:
/// the table's random sequence is where it was, so the next container filled from it rolls
/// what it would have rolled anyway (the dropped box keeps the pending table).
#[test]
fn removing_an_unopened_shulker_box_does_not_roll_its_table() {
    use crate::loot::random::RandomSource as _;

    let mut world = MemoryWorld::new();
    let pos = BlockPos::new(2, 64, 2);
    let shulker = state("minecraft:red_shulker_box");
    let mut entity = block_entity("minecraft:shulker_box", pos);
    entity.nbt.insert(
        "LootTable",
        Tag::String("minecraft:chests/simple_dungeon".to_owned()),
    );
    entity.nbt.insert("LootTableSeed", 0_i64);
    let mut sequence_before = world
        .context()
        .loot_sequences
        .get("minecraft:chests/simple_dungeon")
        .clone();
    let mut random_before = world.context().random.clone();
    let mut random = DropRandom::new(1);
    drops::pre_remove_side_effects(&mut world, &mut random.level, pos, shulker, &entity);
    assert!(
        world.context().events.events().is_empty(),
        "nothing scatters"
    );
    let mut sequence_after = world
        .context()
        .loot_sequences
        .get("minecraft:chests/simple_dungeon")
        .clone();
    assert_eq!(
        sequence_before.next_long(),
        sequence_after.next_long(),
        "the removal did not advance the table sequence"
    );
    assert_eq!(
        random_before.next_long(),
        world.context().random.next_long(),
        "the removal did not advance the level random"
    );
}

#[test]
fn chests_scatter_their_contents_on_removal() {
    let mut world = MemoryWorld::new();
    let mut random = DropRandom::new(1);
    let pos = BlockPos::new(-3, 64, 5);
    let chest = state("minecraft:chest");
    let mut entity = block_entity("minecraft:chest", pos);
    entity.nbt.insert(
        "Items",
        items_list(&[("minecraft:stone", 64, 0), ("minecraft:apple", 2, 13)]),
    );
    drops::pre_remove_side_effects(&mut world, &mut random.level, pos, chest, &entity);
    let mut total = std::collections::HashMap::new();
    for event in world.context().events.drain() {
        let WorldEvent::SpawnItem {
            pos: at,
            stack,
            motion,
            pickup_delay,
            ..
        } = event
        else {
            panic!("unexpected {event:?}");
        };
        // Pieces of 10–30 (the rest last) inside the block, inset by half an item, no pickup delay.
        assert!((1..=30).contains(&stack.count()));
        assert!(at[0] >= -3.0 + 0.125 && at[0] < -2.0 - 0.125);
        assert!(at[1] >= 64.0 && at[1] < 64.75);
        assert!(motion.is_some());
        assert_eq!(pickup_delay, 0);
        *total.entry(stack.item().name()).or_insert(0) += stack.count();
    }
    assert_eq!(total.get("minecraft:stone"), Some(&64));
    assert_eq!(total.get("minecraft:apple"), Some(&2));

    // A chest with a pending loot table rolls it first and drops the loot.
    entity.nbt.insert(
        "LootTable",
        Tag::String("minecraft:chests/simple_dungeon".to_owned()),
    );
    entity.nbt.remove("Items");
    drops::pre_remove_side_effects(&mut world, &mut random.level, pos, chest, &entity);
    assert!(world.context().events.events().len() >= 5);
}

#[test]
fn breaking_a_chest_through_set_block_drops_contents_and_the_chest() {
    // The block behaviour hook runs the block entity's side effects on removal.
    let mut world = MemoryWorld::new();
    let pos = BlockPos::new(0, 64, 0);
    let chest = state("minecraft:chest");
    world.set_block_default(pos, chest, crate::world::flags::UpdateFlags::ALL);
    world
        .block_entity_mut(pos)
        .unwrap()
        .nbt
        .insert("Items", items_list(&[("minecraft:diamond", 5, 4)]));
    world.context().events.drain();
    crate::world::destroy_block(&mut world, pos, true, None, 512);
    let mut random = DropRandom::new(0);
    drops::resolve_drop_resources(&mut world, &mut random, true);
    let spawned: Vec<(&str, i32)> = world
        .context()
        .events
        .events()
        .iter()
        .filter_map(|e| match e {
            WorldEvent::SpawnItem { stack, .. } => Some((stack.item().name(), stack.count())),
            _ => None,
        })
        .collect();
    assert!(spawned.contains(&("minecraft:diamond", 5)), "{spawned:?}");
    assert!(spawned.contains(&("minecraft:chest", 1)), "{spawned:?}");
    assert!(
        !world
            .context()
            .events
            .events()
            .iter()
            .any(|e| matches!(e, WorldEvent::DropResources { .. }))
    );
}

#[test]
fn copy_state_and_pop_resource_offsets() {
    let mut world = MemoryWorld::new();
    let mut random = DropRandom::new(9);
    let hive = block("minecraft:beehive")
        .unwrap()
        .state_with(&[("honey_level", "3")])
        .unwrap();
    let silk = tool("minecraft:iron_axe", &[("minecraft:silk_touch", 1)]);
    let drops = roll(&mut world, &mut random, hive, &silk);
    let Some(ComponentValue::BlockState(props)) = drops[0].get(ComponentType::BLOCK_STATE) else {
        panic!("{drops:?}");
    };
    assert_eq!(
        props.properties.get("honey_level").map(String::as_str),
        Some("3")
    );

    let pos = BlockPos::new(10, 64, -10);
    let stack = ItemStack::of(item("minecraft:stone"), 1);
    for _ in 0..100 {
        let Some(WorldEvent::SpawnItem {
            pos: at,
            pickup_delay,
            motion,
            ..
        }) = drops::pop_resource(&mut random.level, pos, stack.clone(), true)
        else {
            panic!("no spawn");
        };
        assert!((10.25..=10.75).contains(&at[0]));
        assert!((64.125..=64.625).contains(&at[1]));
        assert!((-9.75..=-9.25).contains(&at[2]));
        assert_eq!(pickup_delay, 10);
        assert!(motion.is_none());
    }
    // `block_drops` off: nothing spawns.
    assert!(drops::pop_resource(&mut random.level, pos, stack, false).is_none());
}

/// `Containers.dropItemStack`: pieces of 10 to 30 items at one point inside the block, no
/// pickup delay, the constructor's motion left to the spawner to draw.
#[test]
fn container_scatter_splits_into_pieces() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let mut random = crate::loot::random::LegacyRandom::new(11);
    let mut events = Vec::new();
    let stone = ItemStack::of(item("minecraft:stone"), 64);
    drops::scatter(&mut random, &mut events, BlockPos::new(3, 64, -5), stone);
    let mut total = 0;
    for event in events {
        let WorldEvent::SpawnItem {
            stack,
            pos,
            pickup_delay,
            motion_drawn,
            ..
        } = event
        else {
            panic!("not an item: {event:?}");
        };
        assert!((1..=30).contains(&stack.count()));
        assert!(pos[0] >= 3.125 && pos[0] <= 3.875);
        assert_eq!(pickup_delay, 0);
        assert!(!motion_drawn);
        total += stack.count();
    }
    assert_eq!(total, 64);
}

#[test]
fn pop_resource_draws_x_y_z_even_when_nothing_spawns() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let at = BlockPos::new(-3, 70, 8);
    let stone = ItemStack::of(item("minecraft:stone"), 1);
    for (stack, rule, spawns) in [
        (stone.clone(), true, true),
        (stone, false, false),
        (ItemStack::EMPTY, true, false),
    ] {
        let mut random = crate::util::java_random::JavaRandom::new(17);
        let mut expect = random.clone();
        let event = drops::pop_resource(&mut random, at, stack, rule);
        let half = f64::from(0.25_f32) / 2.0;
        let x = f64::from(at.x) + 0.5 + expect.next_double_between(-0.25, 0.25);
        let y = f64::from(at.y) + 0.5 + expect.next_double_between(-0.25, 0.25) - half;
        let z = f64::from(at.z) + 0.5 + expect.next_double_between(-0.25, 0.25);
        assert_eq!(random, expect);
        match event {
            Some(WorldEvent::SpawnItem { pos, .. }) => {
                assert!(spawns);
                assert_eq!(pos, [x, y, z]);
            }
            _ => assert!(!spawns),
        }
    }
}
