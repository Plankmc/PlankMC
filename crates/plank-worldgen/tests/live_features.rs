//! The live feature adapter (M12): saplings, mushrooms, fungi, azaleas, moss blocks, grass
//! blocks and nylium growing their features in a [`MemoryWorld`] through the game's rules and
//! Paper's tree capture.

#![allow(missing_docs)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::{Arc, OnceLock};

use plank_data::blocks::{block, default_state};
use plank_game::blocks::families::state::name;
use plank_game::interaction::bone_meal::dispense;
use plank_game::world::BlockWorld;
use plank_game::world::features::{FeaturePlacer, FeatureRandom};
use plank_game::world::memory::MemoryWorld;
use plank_game::world::random::SimpleRandom;
use plank_items::{ItemId, ItemStack};
use plank_types::BlockPos;
use plank_worldgen::live::{CAN_SPAWN_FROM_BONE_MEAL, LiveFeatures};

fn s(name: &str) -> u16 {
    default_state(&format!("minecraft:{name}")).unwrap()
}

const C: BlockPos = BlockPos::new(8, 64, 8);

fn live() -> Arc<LiveFeatures> {
    static LIVE: OnceLock<Arc<LiveFeatures>> = OnceLock::new();
    Arc::clone(LIVE.get_or_init(|| Arc::new(LiveFeatures::new().expect("features compile"))))
}

/// A world with `floor` at y 63 over x, z −24..40 and the live features installed.
fn world_on(floor: &str) -> MemoryWorld {
    let mut world = MemoryWorld::new();
    for x in -24..40 {
        for z in -24..40 {
            world.put(BlockPos::new(x, 63, z), s(floor));
        }
    }
    world.context().features = live();
    world
}

/// Dispenses bone meal at `pos` up to `tries` times until `done` holds.
fn meal_until(
    world: &mut MemoryWorld,
    pos: BlockPos,
    tries: usize,
    done: impl Fn(&MemoryWorld) -> bool,
) -> bool {
    for _ in 0..tries {
        let mut stack = ItemStack::of(ItemId::from_name("minecraft:bone_meal").unwrap(), 1);
        dispense(world, pos, &mut stack);
        if done(world) {
            return true;
        }
    }
    false
}

/// How many blocks named `block` stand in the box of `radius` around `center`.
fn count(world: &MemoryWorld, center: BlockPos, radius: i32, height: i32, block: &str) -> usize {
    let mut found = 0;
    for x in -radius..=radius {
        for y in -2..=height {
            for z in -radius..=radius {
                let at = BlockPos::new(center.x + x, center.y + y, center.z + z);
                if name(world.state(at)) == block {
                    found += 1;
                }
            }
        }
    }
    found
}

#[test]
fn saplings_grow_trees_by_bone_meal() {
    plank_mojang::testing::install_templates().expect("official server jar");
    for (sapling, log, leaves) in [
        ("oak_sapling", "minecraft:oak_log", "minecraft:oak_leaves"),
        (
            "birch_sapling",
            "minecraft:birch_log",
            "minecraft:birch_leaves",
        ),
        (
            "spruce_sapling",
            "minecraft:spruce_log",
            "minecraft:spruce_leaves",
        ),
        (
            "acacia_sapling",
            "minecraft:acacia_log",
            "minecraft:acacia_leaves",
        ),
        (
            "cherry_sapling",
            "minecraft:cherry_log",
            "minecraft:cherry_leaves",
        ),
        (
            "jungle_sapling",
            "minecraft:jungle_log",
            "minecraft:jungle_leaves",
        ),
    ] {
        let mut world = world_on("grass_block");
        world.put(C, s(sapling));
        let grown = meal_until(&mut world, C, 200, |world| name(world.state(C)) == log);
        assert!(grown, "{sapling}");
        assert!(count(&world, C, 8, 30, log) >= 3, "{sapling}");
        assert!(count(&world, C, 8, 30, leaves) >= 10, "{sapling}");
        // The trunk replaced the sapling and the grass below became dirt.
        assert_eq!(
            name(world.state(BlockPos::new(C.x, 63, C.z))),
            "minecraft:dirt"
        );
    }
}

#[test]
fn two_by_two_trees_grow_at_the_north_west_corner() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let mut world = world_on("grass_block");
    for (dx, dz) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
        world.put(
            BlockPos::new(C.x + dx, C.y, C.z + dz),
            s("dark_oak_sapling"),
        );
    }
    let grown = meal_until(&mut world, C, 200, |world| {
        name(world.state(C)) == "minecraft:dark_oak_log"
    });
    assert!(grown);
    for (dx, dz) in [(1, 0), (0, 1), (1, 1)] {
        let at = BlockPos::new(C.x + dx, C.y, C.z + dz);
        assert_eq!(name(world.state(at)), "minecraft:dark_oak_log");
    }
    // A lone dark oak sapling takes no bone meal.
    let mut world = world_on("grass_block");
    world.put(C, s("dark_oak_sapling"));
    let mut stack = ItemStack::of(ItemId::from_name("minecraft:bone_meal").unwrap(), 1);
    assert!(!dispense(&mut world, C, &mut stack));
}

#[test]
fn obstructed_tree_puts_the_sapling_back() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let mut world = world_on("grass_block");
    let stage1 = block("minecraft:oak_sapling")
        .unwrap()
        .state_with(&[("stage", "1")])
        .unwrap();
    world.put(C, stage1);
    world.put(BlockPos::new(C.x, C.y + 1, C.z), s("glass"));
    for _ in 0..30 {
        let mut stack = ItemStack::of(ItemId::from_name("minecraft:bone_meal").unwrap(), 1);
        dispense(&mut world, C, &mut stack);
    }
    assert_eq!(world.state(C), stage1);
    assert_eq!(count(&world, C, 8, 30, "minecraft:oak_log"), 0);
}

#[test]
fn random_ticks_grow_a_stage_one_sapling() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let mut world = world_on("grass_block");
    let stage1 = block("minecraft:oak_sapling")
        .unwrap()
        .state_with(&[("stage", "1")])
        .unwrap();
    world.put(C, stage1);
    let mut random = SimpleRandom::new(7);
    for _ in 0..2_000 {
        let state = world.state(C);
        if name(state) != "minecraft:oak_sapling" {
            break;
        }
        world
            .behaviour()
            .random_tick(&mut world, state, C, &mut random);
    }
    assert_eq!(name(world.state(C)), "minecraft:oak_log");
    assert!(world.changed().contains(&C));
}

#[test]
fn mushrooms_and_fungi_grow_huge() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let mut world = world_on("dirt");
    world.put(C, s("brown_mushroom"));
    assert!(meal_until(&mut world, C, 200, |world| {
        name(world.state(C)) == "minecraft:mushroom_stem"
    }));
    assert!(count(&world, C, 4, 12, "minecraft:brown_mushroom_block") > 8);

    let mut world = world_on("dirt");
    world.put(C, s("red_mushroom"));
    assert!(meal_until(&mut world, C, 200, |world| {
        name(world.state(C)) == "minecraft:mushroom_stem"
    }));
    assert!(count(&world, C, 4, 12, "minecraft:red_mushroom_block") > 8);

    let mut world = world_on("crimson_nylium");
    world.put(C, s("crimson_fungus"));
    assert!(meal_until(&mut world, C, 200, |world| {
        name(world.state(C)) == "minecraft:crimson_stem"
    }));
    assert!(count(&world, C, 4, 30, "minecraft:nether_wart_block") > 4);
}

#[test]
fn azaleas_grow_azalea_trees() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let mut world = world_on("moss_block");
    world.put(C, s("flowering_azalea"));
    assert!(meal_until(&mut world, C, 200, |world| {
        name(world.state(C)) == "minecraft:oak_log"
    }));
    assert!(
        count(&world, C, 4, 10, "minecraft:azalea_leaves")
            + count(&world, C, 4, 10, "minecraft:flowering_azalea_leaves")
            > 8
    );
}

#[test]
fn spreaders_grow_vegetation() {
    plank_mojang::testing::install_templates().expect("official server jar");
    // A moss block turns the grass around into moss and grows plants on it.
    let mut world = world_on("stone");
    let floor = BlockPos::new(C.x, 63, C.z);
    world.put(floor, s("moss_block"));
    let mut stack = ItemStack::of(ItemId::from_name("minecraft:bone_meal").unwrap(), 1);
    assert!(dispense(&mut world, floor, &mut stack));
    assert!(count(&world, floor, 4, 0, "minecraft:moss_block") > 4);

    // A grass block grows grass (and maybe flowers) above itself and its neighbours.
    let mut world = world_on("grass_block");
    let mut stack = ItemStack::of(ItemId::from_name("minecraft:bone_meal").unwrap(), 1);
    assert!(dispense(&mut world, floor, &mut stack));
    assert!(count(&world, C, 6, 0, "minecraft:short_grass") > 4);

    // Nylium grows roots and fungi.
    let mut world = world_on("crimson_nylium");
    let mut stack = ItemStack::of(ItemId::from_name("minecraft:bone_meal").unwrap(), 1);
    assert!(dispense(&mut world, floor, &mut stack));
    assert!(count(&world, C, 4, 0, "minecraft:crimson_roots") > 2);
}

#[test]
fn bone_meal_flowers_follow_the_biome() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let plains = plank_data::registry::synced_registry("minecraft:worldgen/biome")
        .and_then(|registry| registry.id_of("minecraft:plains"))
        .unwrap();
    let flowers = live().bone_meal_features(plains);
    assert!(!flowers.is_empty());
    assert!(
        flowers.iter().all(|id| id == "minecraft:flower_plain"),
        "{flowers:?}"
    );

    // The tag list is the data's.
    let tags: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../data/26.3/tags.json"
        ))
        .unwrap(),
    )
    .unwrap();
    let listed: Vec<&str> =
        tags["minecraft:worldgen/feature"]["minecraft:can_spawn_from_bone_meal"]
            .as_array()
            .unwrap()
            .iter()
            .map(|id| id.as_str().unwrap())
            .collect();
    assert_eq!(listed, CAN_SPAWN_FROM_BONE_MEAL);
}

/// A multiface block grown into water is waterlogged by a source only, in both versions.
fn glow_lichen_in_water(version: plank_data::GameVersion) {
    plank_mojang::testing::install_templates().expect("official server jar");
    plank_data::game_data::with_version(version, || {
        for (level, waterlogged) in [("0", "true"), ("1", "false")] {
            let mut world = world_on("stone");
            let water = block("minecraft:water")
                .unwrap()
                .state_with(&[("level", level)])
                .unwrap();
            world.put(C, water);
            // It grows on walls and ceilings only.
            world.put(BlockPos::new(C.x, C.y + 1, C.z), s("stone"));
            assert!(live().place_configured(
                &mut world,
                "minecraft:glow_lichen",
                C,
                FeatureRandom::Level
            ));
            let placed = world.state(C);
            assert_eq!(name(placed), "minecraft:glow_lichen", "{version} {level}");
            assert_eq!(
                plank_game::blocks::families::state::get(placed, "waterlogged"),
                Some(waterlogged),
                "{version}: water level {level}"
            );
        }
    });
}

#[test]
fn glow_lichen_is_dry_in_flowing_water_in_26_3() {
    glow_lichen_in_water(plank_data::GameVersion::V26_3);
}

#[test]
fn glow_lichen_is_dry_in_flowing_water_in_26_4() {
    glow_lichen_in_water(plank_data::GameVersion::V26_4);
}
