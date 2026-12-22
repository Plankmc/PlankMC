//! Bone meal (M9b design D34) on [`MemoryWorld`]: the target classes, every target's growth,
//! the level random's draws, Paper's capture and replay, the level event and the dispatch.

use plank_data::blocks::{BLOCKS, block, default_state};
use plank_items::{ItemId, ItemStack};
use plank_types::{BlockPos, GameMode, Vec3};

use super::*;
use crate::blocks::sign::SignEditors;
use crate::interaction::place_context::{Hand, Hit, Placer};
use crate::interaction::use_on::{ContainerUse, InteractionResult, UseContext, use_item_on};
use crate::loot::random::LegacyRandom;
use crate::world::events::WorldEvent;
use crate::world::features::{FeaturePlacer, FeatureRandom};
use crate::world::memory::MemoryWorld;
use crate::world::random::SimpleRandom;
use std::sync::Arc;

fn s(name: &str) -> u16 {
    default_state(&format!("minecraft:{name}")).unwrap()
}

fn sw(name: &str, properties: &[(&str, &str)]) -> u16 {
    block(&format!("minecraft:{name}"))
        .unwrap()
        .state_with(properties)
        .unwrap()
}

const fn p(x: i32, y: i32, z: i32) -> BlockPos {
    BlockPos::new(x, y, z)
}

/// The used-on block in most tests (chunk-local 8, 8).
const C: BlockPos = p(8, 64, 8);

fn up(pos: BlockPos) -> BlockPos {
    relative(pos, Direction::Up)
}

fn down(pos: BlockPos) -> BlockPos {
    relative(pos, Direction::Down)
}

fn bone_meal(count: i32) -> ItemStack {
    ItemStack::of(ItemId::from_name("minecraft:bone_meal").unwrap(), count)
}

fn player(mode: GameMode) -> Placer {
    Placer {
        entity_id: 7,
        uuid: 0xAB,
        mode,
        yaw: 0.0,
        pitch: 60.0,
        eyes: Vec3::new(8.5, 65.62, 6.5),
        feet: Vec3::new(8.5, 64.0, 6.5),
        secondary_use: false,
        op_level: 0,
    }
}

fn hit(pos: BlockPos, face: Direction) -> Hit {
    Hit {
        pos,
        face,
        location: Vec3::new(
            f64::from(pos.x) + 0.5,
            f64::from(pos.y) + 1.0,
            f64::from(pos.z) + 0.5,
        ),
        inside: false,
    }
}

/// Runs `f` with a survival player's use context.
fn with_context<T>(mode: GameMode, f: impl FnOnce(&mut UseContext<'_, '_>) -> T) -> T {
    let who = player(mode);
    let mut signs = SignEditors::new();
    let mut random = LegacyRandom::new(0);
    let mut no_containers = |_: &mut dyn BlockWorld, _: &Placer, _: BlockPos, _: u16| None;
    let containers: &mut ContainerUse<'_> = &mut no_containers;
    let mut context = UseContext {
        luck: 0.0,
        fall_flying: false,
        placer: &who,
        signs: &mut signs,
        random: &mut random,
        containers,
        sequences: None,
        hotbar: None,
    };
    f(&mut context)
}

/// `BoneMealItem.useOn` itself on `face` of `pos` (no block use before it).
fn meal(
    world: &mut MemoryWorld,
    stack: &mut ItemStack,
    pos: BlockPos,
    face: Direction,
) -> Option<UseOutcome> {
    with_context(GameMode::Survival, |context| {
        use_on(world, context, Hand::Main, stack, hit(pos, face))
    })
}

/// The whole use dispatch (`use_item_on`) with `stack` in the main hand.
fn click(
    world: &mut MemoryWorld,
    mode: GameMode,
    stack: &mut ItemStack,
    pos: BlockPos,
    face: Direction,
) -> UseOutcome {
    with_context(mode, |context| {
        use_item_on(
            world,
            context,
            Hand::Main,
            stack,
            &ItemStack::EMPTY,
            hit(pos, face),
        )
    })
}

/// The level events in the outbox, `(event, pos, data)`, emptying it.
fn take_level_events(world: &mut MemoryWorld) -> Vec<(i32, BlockPos, i32)> {
    world
        .context()
        .events
        .drain()
        .filter_map(|event| match event {
            WorldEvent::LevelEvent {
                event, pos, data, ..
            } => Some((event, pos, data)),
            _ => None,
        })
        .collect()
}

/// The names of the items spawned in the outbox.
fn spawned(world: &MemoryWorld) -> Vec<String> {
    world
        .context_ref()
        .events
        .events()
        .iter()
        .filter_map(|event| match event {
            WorldEvent::SpawnItem { stack, .. } => Some(stack.item().name().to_owned()),
            _ => None,
        })
        .collect()
}

/// A world with `soil` under the 3×3 around `C`.
fn on_soil(soil: &str) -> MemoryWorld {
    let mut world = MemoryWorld::new();
    for dx in -1..=1 {
        for dz in -1..=1 {
            world.put(p(C.x + dx, C.y - 1, C.z + dz), s(soil));
        }
    }
    world
}

/// The blocks that take bone meal, with their class.
const CLASSES: &[(&str, Target)] = &[
    ("wheat", Target::Crop),
    ("carrots", Target::Crop),
    ("potatoes", Target::Crop),
    ("beetroots", Target::Crop),
    ("torchflower_crop", Target::Crop),
    ("pumpkin_stem", Target::Crop),
    ("melon_stem", Target::Crop),
    ("pitcher_crop", Target::Crop),
    ("cocoa", Target::Crop),
    ("sweet_berry_bush", Target::SweetBerry),
    ("bamboo", Target::Bamboo),
    ("bamboo_sapling", Target::Bamboo),
    ("kelp", Target::Growing),
    ("kelp_plant", Target::Growing),
    ("twisting_vines", Target::Growing),
    ("twisting_vines_plant", Target::Growing),
    ("weeping_vines", Target::Growing),
    ("weeping_vines_plant", Target::Growing),
    ("cave_vines", Target::Growing),
    ("cave_vines_plant", Target::Growing),
    ("oak_sapling", Target::Sapling),
    ("spruce_sapling", Target::Sapling),
    ("birch_sapling", Target::Sapling),
    ("jungle_sapling", Target::Sapling),
    ("acacia_sapling", Target::Sapling),
    ("cherry_sapling", Target::Sapling),
    ("dark_oak_sapling", Target::Sapling),
    ("pale_oak_sapling", Target::Sapling),
    ("poplar_sapling", Target::Sapling),
    ("mangrove_propagule", Target::Sapling),
    ("short_grass", Target::TallGrass),
    ("fern", Target::TallGrass),
    ("pink_petals", Target::FlowerBed),
    ("wildflowers", Target::FlowerBed),
    ("small_dripleaf", Target::SmallDripleaf),
    ("big_dripleaf", Target::BigDripleaf),
    ("big_dripleaf_stem", Target::BigDripleafStem),
    ("sea_pickle", Target::SeaPickle),
    ("glow_lichen", Target::GlowLichen),
    ("pale_hanging_moss", Target::HangingMoss),
    ("pale_moss_carpet", Target::MossyCarpet),
    ("shelf_mushroom", Target::ShelfMushroom),
    ("mangrove_leaves", Target::MangroveLeaves),
    ("seagrass", Target::Seagrass),
    ("sunflower", Target::TallFlower),
    ("lilac", Target::TallFlower),
    ("rose_bush", Target::TallFlower),
    ("peony", Target::TallFlower),
    ("bush", Target::SpreadingBush),
    ("red_shrub", Target::SpreadingBush),
    ("firefly_bush", Target::SpreadingBush),
    ("short_dry_grass", Target::ShortDryGrass),
    ("tall_dry_grass", Target::TallDryGrass),
    ("rooted_dirt", Target::RootedDirt),
    ("netherrack", Target::Netherrack),
    ("grass_block", Target::Grass),
    ("moss_block", Target::MossBlock),
    ("pale_moss_block", Target::MossBlock),
    ("brown_mushroom", Target::Mushroom),
    ("red_mushroom", Target::Mushroom),
    ("crimson_fungus", Target::Fungus),
    ("warped_fungus", Target::Fungus),
    ("azalea", Target::Azalea),
    ("flowering_azalea", Target::Azalea),
    ("crimson_nylium", Target::Nylium),
    ("warped_nylium", Target::Nylium),
];

/// One target case: the world and position, whether bone meal takes it, and what it must look
/// like after the use.
struct Case {
    name: &'static str,
    setup: fn() -> (MemoryWorld, BlockPos),
    valid: bool,
    grown: fn(&MemoryWorld, BlockPos) -> bool,
}

fn unchanged(_: &MemoryWorld, _: BlockPos) -> bool {
    true
}

fn lichen_faces(world: &MemoryWorld) -> usize {
    let mut faces = 0;
    for dx in -2..=2 {
        for dy in -2..=2 {
            for dz in -2..=2 {
                let state = world.state(p(C.x + dx, C.y + dy, C.z + dz));
                if name(state) == "minecraft:glow_lichen" {
                    faces += Direction::ALL
                        .into_iter()
                        .filter(|face| has_face(state, *face))
                        .count();
                }
            }
        }
    }
    faces
}

fn count_around(world: &MemoryWorld, block: &str) -> usize {
    PLANE
        .into_iter()
        .filter(|direction| name(world.state(relative(C, *direction))) == block)
        .count()
}

#[allow(clippy::too_many_lines)]
fn cases() -> Vec<Case> {
    vec![
        Case {
            name: "mature wheat",
            setup: || {
                let mut world = on_soil("farmland");
                world.put(C, sw("wheat", &[("age", "7")]));
                (world, C)
            },
            valid: false,
            grown: unchanged,
        },
        Case {
            name: "pitcher crop lower half",
            setup: || {
                let mut world = on_soil("farmland");
                world.put(C, sw("pitcher_crop", &[("half", "lower"), ("age", "0")]));
                (world, C)
            },
            valid: true,
            grown: |world, pos| {
                world.state(pos) == sw("pitcher_crop", &[("half", "lower"), ("age", "1")])
            },
        },
        Case {
            name: "pitcher crop upper half grows from below",
            setup: || {
                let mut world = on_soil("farmland");
                world.put(C, sw("pitcher_crop", &[("half", "lower"), ("age", "3")]));
                world.put(
                    up(C),
                    sw("pitcher_crop", &[("half", "upper"), ("age", "3")]),
                );
                (world, up(C))
            },
            valid: true,
            grown: |world, _| {
                world.state(C) == sw("pitcher_crop", &[("half", "lower"), ("age", "4")])
                    && world.state(up(C)) == sw("pitcher_crop", &[("half", "upper"), ("age", "4")])
            },
        },
        Case {
            name: "mature pitcher crop",
            setup: || {
                let mut world = on_soil("farmland");
                world.put(C, sw("pitcher_crop", &[("half", "lower"), ("age", "4")]));
                world.put(
                    up(C),
                    sw("pitcher_crop", &[("half", "upper"), ("age", "4")]),
                );
                (world, C)
            },
            valid: false,
            grown: unchanged,
        },
        Case {
            name: "bamboo sapling",
            setup: || {
                let mut world = on_soil("dirt");
                world.put(C, s("bamboo_sapling"));
                (world, C)
            },
            valid: true,
            grown: |world, pos| {
                world.state(up(pos)) == sw("bamboo", &[("leaves", "small")])
                    && world.state(pos) == s("bamboo")
            },
        },
        Case {
            name: "bamboo stalk",
            setup: || {
                let mut world = on_soil("dirt");
                world.put(C, s("bamboo"));
                world.put(up(C), s("bamboo"));
                (world, C)
            },
            valid: true,
            grown: |world, pos| {
                let height = (0..6)
                    .filter(|dy| {
                        name(world.state(p(pos.x, pos.y + dy, pos.z))) == "minecraft:bamboo"
                    })
                    .count();
                height == 3 || height == 4
            },
        },
        Case {
            name: "bamboo under a block",
            setup: || {
                let mut world = on_soil("dirt");
                world.put(C, s("bamboo"));
                world.put(up(C), s("stone"));
                (world, C)
            },
            valid: false,
            grown: unchanged,
        },
        Case {
            name: "twisting vines head",
            setup: || {
                let mut world = on_soil("netherrack");
                world.put(C, sw("twisting_vines", &[("age", "3")]));
                (world, C)
            },
            valid: true,
            grown: |world, pos| {
                world.state(pos) == s("twisting_vines_plant")
                    && name(world.state(up(pos))).starts_with("minecraft:twisting_vines")
            },
        },
        Case {
            name: "kelp body passes to its head",
            setup: || {
                let mut world = on_soil("sand");
                for dy in 0..4 {
                    world.put(p(C.x, C.y + dy, C.z), s("water"));
                }
                world.put(C, s("kelp_plant"));
                world.put(up(C), sw("kelp", &[("age", "5")]));
                (world, C)
            },
            valid: true,
            grown: |world, pos| {
                world.state(up(pos)) == s("kelp_plant")
                    && world.state(up(up(pos))) == sw("kelp", &[("age", "6")])
            },
        },
        Case {
            name: "weeping vines with no room",
            setup: || {
                let mut world = MemoryWorld::new();
                world.put(up(C), s("netherrack"));
                world.put(C, sw("weeping_vines", &[("age", "3")]));
                world.put(down(C), s("stone"));
                (world, C)
            },
            valid: false,
            grown: unchanged,
        },
        Case {
            name: "short grass",
            setup: || {
                let mut world = on_soil("grass_block");
                world.put(C, s("short_grass"));
                (world, C)
            },
            valid: true,
            grown: |world, pos| {
                world.state(pos) == sw("tall_grass", &[("half", "lower")])
                    && world.state(up(pos)) == sw("tall_grass", &[("half", "upper")])
            },
        },
        Case {
            name: "fern",
            setup: || {
                let mut world = on_soil("grass_block");
                world.put(C, s("fern"));
                (world, C)
            },
            valid: true,
            grown: |world, pos| {
                world.state(pos) == sw("large_fern", &[("half", "lower")])
                    && world.state(up(pos)) == sw("large_fern", &[("half", "upper")])
            },
        },
        Case {
            name: "short grass under a block",
            setup: || {
                let mut world = on_soil("grass_block");
                world.put(C, s("short_grass"));
                world.put(up(C), s("stone"));
                (world, C)
            },
            valid: false,
            grown: unchanged,
        },
        Case {
            name: "pink petals",
            setup: || {
                let mut world = on_soil("grass_block");
                world.put(C, sw("pink_petals", &[("flower_amount", "2")]));
                (world, C)
            },
            valid: true,
            grown: |world, pos| world.state(pos) == sw("pink_petals", &[("flower_amount", "3")]),
        },
        Case {
            name: "full wildflowers pop one",
            setup: || {
                let mut world = on_soil("grass_block");
                world.put(C, sw("wildflowers", &[("flower_amount", "4")]));
                (world, C)
            },
            valid: true,
            grown: |world, pos| {
                world.state(pos) == sw("wildflowers", &[("flower_amount", "4")])
                    && spawned(world) == ["minecraft:wildflowers"]
            },
        },
        Case {
            name: "small dripleaf",
            setup: || {
                let mut world = on_soil("clay");
                world.put(
                    C,
                    sw("small_dripleaf", &[("half", "lower"), ("facing", "east")]),
                );
                world.put(
                    up(C),
                    sw("small_dripleaf", &[("half", "upper"), ("facing", "east")]),
                );
                (world, up(C))
            },
            valid: true,
            grown: |world, _| {
                let column: Vec<&str> = (0..6)
                    .map(|dy| name(world.state(p(C.x, C.y + dy, C.z))))
                    .collect();
                let stems = column
                    .iter()
                    .take_while(|b| **b == BIG_DRIPLEAF_STEM)
                    .count();
                (2..=5).contains(&(stems + 1))
                    && column[stems] == BIG_DRIPLEAF
                    && get(
                        world.state(p(C.x, C.y + i32::try_from(stems).unwrap(), C.z)),
                        "facing",
                    ) == Some("east")
                    && column[stems + 1] == "minecraft:air"
            },
        },
        Case {
            name: "big dripleaf",
            setup: || {
                let mut world = on_soil("clay");
                world.put(C, sw("big_dripleaf", &[("facing", "south")]));
                (world, C)
            },
            valid: true,
            grown: |world, pos| {
                world.state(pos) == sw("big_dripleaf_stem", &[("facing", "south")])
                    && world.state(up(pos)) == sw("big_dripleaf", &[("facing", "south")])
            },
        },
        Case {
            name: "big dripleaf stem",
            setup: || {
                let mut world = on_soil("clay");
                world.put(C, sw("big_dripleaf_stem", &[("facing", "west")]));
                world.put(up(C), sw("big_dripleaf", &[("facing", "north")]));
                (world, C)
            },
            valid: true,
            grown: |world, pos| {
                world.state(up(pos)) == sw("big_dripleaf_stem", &[("facing", "west")])
                    && world.state(up(up(pos))) == sw("big_dripleaf", &[("facing", "west")])
            },
        },
        Case {
            name: "waterlogged big dripleaf",
            setup: || {
                let mut world = on_soil("clay");
                world.put(
                    C,
                    sw(
                        "big_dripleaf",
                        &[("facing", "south"), ("waterlogged", "true")],
                    ),
                );
                (world, C)
            },
            valid: true,
            grown: |world, pos| {
                world.state(pos)
                    == sw(
                        "big_dripleaf_stem",
                        &[("facing", "south"), ("waterlogged", "true")],
                    )
                    && world.state(up(pos)) == sw("big_dripleaf", &[("facing", "south")])
            },
        },
        Case {
            name: "waterlogged big dripleaf stem",
            setup: || {
                let mut world = on_soil("clay");
                world.put(
                    C,
                    sw(
                        "big_dripleaf_stem",
                        &[("facing", "west"), ("waterlogged", "true")],
                    ),
                );
                world.put(
                    up(C),
                    sw(
                        "big_dripleaf",
                        &[("facing", "north"), ("waterlogged", "true")],
                    ),
                );
                (world, C)
            },
            valid: true,
            grown: |world, pos| {
                world.state(up(pos))
                    == sw(
                        "big_dripleaf_stem",
                        &[("facing", "west"), ("waterlogged", "true")],
                    )
                    && world.state(up(up(pos))) == sw("big_dripleaf", &[("facing", "west")])
            },
        },
        Case {
            name: "sea pickle on coral",
            setup: || {
                let mut world = on_soil("brain_coral_block");
                world.put(
                    C,
                    sw("sea_pickle", &[("pickles", "1"), ("waterlogged", "true")]),
                );
                (world, C)
            },
            valid: true,
            grown: |world, pos| get_int(world.state(pos), "pickles") == Some(4),
        },
        Case {
            name: "dead sea pickle",
            setup: || {
                let mut world = on_soil("brain_coral_block");
                world.put(C, sw("sea_pickle", &[("waterlogged", "false")]));
                (world, C)
            },
            valid: false,
            grown: unchanged,
        },
        Case {
            name: "glow lichen",
            setup: || {
                let mut world = on_soil("stone");
                world.put(relative(C, Direction::North), s("stone"));
                world.put(C, sw("glow_lichen", &[("down", "true")]));
                (world, C)
            },
            valid: true,
            grown: |world, _| lichen_faces(world) == 2,
        },
        Case {
            name: "pale hanging moss",
            setup: || {
                let mut world = MemoryWorld::new();
                world.put(up(C), s("stone"));
                world.put(C, sw("pale_hanging_moss", &[("tip", "false")]));
                world.put(down(C), sw("pale_hanging_moss", &[("tip", "true")]));
                (world, C)
            },
            valid: true,
            grown: |world, pos| {
                world.state(down(down(pos))) == sw("pale_hanging_moss", &[("tip", "true")])
                    && world.state(down(pos)) == sw("pale_hanging_moss", &[("tip", "false")])
            },
        },
        Case {
            name: "pale moss carpet against a wall",
            setup: || {
                let mut world = on_soil("stone");
                world.put(relative(C, Direction::North), s("stone"));
                world.put(relative(up(C), Direction::North), s("stone"));
                world.put(
                    C,
                    sw("pale_moss_carpet", &[("bottom", "true"), ("north", "low")]),
                );
                (world, C)
            },
            valid: true,
            grown: |world, pos| {
                let topper = world.state(up(pos));
                name(topper) == "minecraft:pale_moss_carpet"
                    && !get_bool(topper, "bottom")
                    && get(topper, "north") == Some("low")
            },
        },
        Case {
            name: "pale moss carpet in the open",
            setup: || {
                let mut world = on_soil("stone");
                world.put(C, sw("pale_moss_carpet", &[("bottom", "true")]));
                (world, C)
            },
            valid: false,
            grown: unchanged,
        },
        Case {
            name: "shelf mushroom",
            setup: || {
                let mut world = MemoryWorld::new();
                world.put(relative(C, Direction::South), s("oak_log"));
                world.put(
                    C,
                    sw("shelf_mushroom", &[("facing", "north"), ("age", "0")]),
                );
                (world, C)
            },
            valid: true,
            grown: |world, pos| get_int(world.state(pos), "age") == Some(1),
        },
        Case {
            name: "grown shelf mushroom",
            setup: || {
                let mut world = MemoryWorld::new();
                world.put(relative(C, Direction::South), s("oak_log"));
                world.put(
                    C,
                    sw("shelf_mushroom", &[("facing", "north"), ("age", "1")]),
                );
                (world, C)
            },
            valid: false,
            grown: unchanged,
        },
        Case {
            name: "mangrove leaves",
            setup: || {
                let mut world = MemoryWorld::new();
                world.put(C, s("mangrove_leaves"));
                (world, C)
            },
            valid: true,
            grown: |world, pos| {
                world.state(down(pos))
                    == sw(
                        "mangrove_propagule",
                        &[("hanging", "true"), ("age", "0"), ("stage", "0")],
                    )
            },
        },
        Case {
            name: "seagrass",
            setup: || {
                let mut world = on_soil("sand");
                world.put(C, s("seagrass"));
                world.put(up(C), s("water"));
                (world, C)
            },
            valid: true,
            grown: |world, pos| {
                world.state(pos) == sw("tall_seagrass", &[("half", "lower")])
                    && world.state(up(pos)) == sw("tall_seagrass", &[("half", "upper")])
            },
        },
        Case {
            name: "seagrass without water above",
            setup: || {
                let mut world = on_soil("sand");
                world.put(C, s("seagrass"));
                (world, C)
            },
            valid: false,
            grown: unchanged,
        },
        Case {
            name: "sunflower",
            setup: || {
                let mut world = on_soil("grass_block");
                world.put(C, sw("sunflower", &[("half", "lower")]));
                world.put(up(C), sw("sunflower", &[("half", "upper")]));
                (world, up(C))
            },
            valid: true,
            grown: |world, _| spawned(world) == ["minecraft:sunflower"],
        },
        Case {
            name: "bush",
            setup: || {
                let mut world = on_soil("grass_block");
                world.put(C, s("bush"));
                (world, C)
            },
            valid: true,
            grown: |world, _| count_around(world, "minecraft:bush") == 1,
        },
        Case {
            name: "firefly bush boxed in",
            setup: || {
                let mut world = on_soil("grass_block");
                world.put(C, s("firefly_bush"));
                for direction in PLANE {
                    world.put(relative(C, direction), s("stone"));
                }
                (world, C)
            },
            valid: false,
            grown: unchanged,
        },
        Case {
            name: "short dry grass",
            setup: || {
                let mut world = on_soil("sand");
                world.put(C, s("short_dry_grass"));
                (world, C)
            },
            valid: true,
            grown: |world, pos| world.state(pos) == s("tall_dry_grass"),
        },
        Case {
            name: "tall dry grass",
            setup: || {
                let mut world = on_soil("sand");
                world.put(C, s("tall_dry_grass"));
                (world, C)
            },
            valid: true,
            grown: |world, _| count_around(world, SHORT_DRY_GRASS) == 1,
        },
        Case {
            name: "rooted dirt",
            setup: || {
                let mut world = MemoryWorld::new();
                world.put(C, s("rooted_dirt"));
                (world, C)
            },
            valid: true,
            grown: |world, pos| world.state(down(pos)) == s("hanging_roots"),
        },
        Case {
            name: "rooted dirt on stone",
            setup: || {
                let mut world = MemoryWorld::new();
                world.put(C, s("rooted_dirt"));
                world.put(down(C), s("stone"));
                (world, C)
            },
            valid: false,
            grown: unchanged,
        },
        Case {
            name: "netherrack beside warped nylium",
            setup: || {
                let mut world = MemoryWorld::new();
                world.put(C, s("netherrack"));
                world.put(relative(C, Direction::East), s("warped_nylium"));
                (world, C)
            },
            valid: true,
            grown: |world, pos| world.state(pos) == s("warped_nylium"),
        },
        Case {
            name: "netherrack under stone",
            setup: || {
                let mut world = MemoryWorld::new();
                world.put(C, s("netherrack"));
                world.put(up(C), s("stone"));
                world.put(relative(C, Direction::East), s("crimson_nylium"));
                (world, C)
            },
            valid: false,
            grown: unchanged,
        },
        Case {
            name: "hanging propagule at age 4",
            setup: || {
                let mut world = MemoryWorld::new();
                world.put(up(C), s("mangrove_leaves"));
                world.put(
                    C,
                    sw("mangrove_propagule", &[("hanging", "true"), ("age", "4")]),
                );
                (world, C)
            },
            valid: false,
            grown: unchanged,
        },
    ]
}

/// Every class of bone meal target, then each target's validity and growth.
#[test]
fn targets_table() {
    for (block_name, expected) in CLASSES {
        let state = s(block_name);
        assert_eq!(target(state), Some(*expected), "{block_name}");
    }
    // No other block takes bone meal.
    let mapped = BLOCKS
        .iter()
        .filter(|block| target(block.default_state).is_some())
        .count();
    assert_eq!(mapped, CLASSES.len());
    for block_name in [
        "stone",
        "dirt",
        "nether_wart",
        "sugar_cane",
        "cactus",
        "vine",
        "tall_grass",
        "tall_seagrass",
        "attached_pumpkin_stem",
        "oak_leaves",
        "hanging_roots",
        "leaf_litter",
        "pitcher_plant",
    ] {
        assert_eq!(target(s(block_name)), None, "{block_name}");
    }

    for case in cases() {
        let (mut world, pos) = (case.setup)();
        let before = world.state(pos);
        let mut stack = bone_meal(5);
        let outcome = meal(&mut world, &mut stack, pos, Direction::Up);
        assert_eq!(outcome.is_some(), case.valid, "{}", case.name);
        assert_eq!(
            stack.count(),
            if case.valid { 4 } else { 5 },
            "{}",
            case.name
        );
        if !case.valid {
            assert_eq!(world.state(pos), before, "{}", case.name);
        }
        assert!((case.grown)(&world, pos), "{}: {:#?}", case.name, {
            let column: Vec<&str> = (-1..4)
                .map(|dy| name(world.state(p(pos.x, pos.y + dy, pos.z))))
                .collect();
            column
        });
    }
}

/// Crops grow by `Mth.nextInt(2, 5)` of the level random (all four values seen), capped at
/// the maximum; beetroots by a third of it; torchflower crops by one without a draw; stems
/// like crops, and a stem reaching 7 runs its random tick with the level random.
#[allow(clippy::too_many_lines)]
#[test]
fn crop_age_2_to_5() {
    let mut seen = [false; 4];
    // Seeds spread by a seeder: `java.util.Random`'s first `nextInt(4)` barely changes over
    // small consecutive seeds.
    let mut seeder = LegacyRandom::new(99);
    for _ in 0..64 {
        let seed = seeder.next_long();
        let mut world = on_soil("farmland");
        world.put(C, s("wheat"));
        world.context().random = LegacyRandom::new(seed);
        let mut replay = LegacyRandom::new(seed);
        let increase = replay.next_int_in_range(2, 5);
        let mut stack = bone_meal(64);
        let outcome = click(&mut world, GameMode::Survival, &mut stack, C, Direction::Up);
        assert_eq!(
            outcome.result,
            InteractionResult::Success(SwingSource::Server)
        );
        assert_eq!(
            get_int(world.state(C), "age"),
            Some(increase),
            "seed {seed}"
        );
        assert_eq!(world.context_ref().random, replay, "seed {seed}");
        assert_eq!(stack.count(), 63);
        assert!(world.changed().contains(&C), "flags 2 sends the change");
        seen[usize::try_from(increase - 2).unwrap()] = true;
    }
    assert_eq!(seen, [true; 4]);

    // Capped at 7; a mature crop takes nothing.
    let mut world = on_soil("farmland");
    world.put(C, sw("carrots", &[("age", "6")]));
    let mut stack = bone_meal(2);
    assert!(meal(&mut world, &mut stack, C, Direction::Up).is_some());
    assert_eq!(world.state(C), sw("carrots", &[("age", "7")]));
    assert!(meal(&mut world, &mut stack, C, Direction::Up).is_none());
    assert_eq!(stack.count(), 1);

    // Beetroots: a third of the draw, so possibly nothing (the bone meal is still used).
    let mut seen = [false; 2];
    for _ in 0..32 {
        let seed = seeder.next_long();
        let mut world = on_soil("farmland");
        world.put(C, s("beetroots"));
        world.context().random = LegacyRandom::new(seed);
        let mut replay = LegacyRandom::new(seed);
        let increase = replay.next_int_in_range(2, 5) / 3;
        let mut stack = bone_meal(1);
        assert!(meal(&mut world, &mut stack, C, Direction::Up).is_some());
        assert_eq!(
            get_int(world.state(C), "age"),
            Some(increase),
            "seed {seed}"
        );
        assert!(stack.is_empty());
        seen[usize::try_from(increase).unwrap()] = true;
    }
    assert_eq!(seen, [true; 2]);

    // Torchflower crops: one age per use, no draw; age 2 is the flower.
    let mut world = on_soil("farmland");
    world.put(C, s("torchflower_crop"));
    world.context().random = LegacyRandom::new(3);
    let mut stack = bone_meal(3);
    assert!(meal(&mut world, &mut stack, C, Direction::Up).is_some());
    assert_eq!(world.state(C), sw("torchflower_crop", &[("age", "1")]));
    assert!(meal(&mut world, &mut stack, C, Direction::Up).is_some());
    assert_eq!(world.state(C), s("torchflower"));
    assert_eq!(world.context_ref().random, LegacyRandom::new(3));
    assert!(meal(&mut world, &mut stack, C, Direction::Up).is_none());

    // Stems: + 2..5 below 7.
    let mut world = on_soil("farmland");
    world.put(C, s("pumpkin_stem"));
    world.context().random = LegacyRandom::new(11);
    let mut replay = LegacyRandom::new(11);
    let increase = replay.next_int_in_range(2, 5);
    let mut stack = bone_meal(1);
    assert!(meal(&mut world, &mut stack, C, Direction::Up).is_some());
    assert_eq!(get_int(world.state(C), "age"), Some(increase));

    // A stem reaching 7: its random tick with the level random (light, the growth roll, a
    // side); a passing roll puts the fruit there and the stem attaches to it.
    let speed = crops::growth_speed(on_soil("farmland").as_dyn(), s("pumpkin_stem"), C);
    let draws = |seed: i64| {
        let mut replay = LegacyRandom::new(seed);
        let _ = replay.next_int_in_range(2, 5);
        let grows = f64::from(replay.next_float()) < crops::growth_chance(speed);
        let side = grows.then(|| PLANE[usize::try_from(replay.next_int_bounded(4)).unwrap()]);
        (side, replay)
    };
    let seed = (0..10_000).find(|seed| draws(*seed).0.is_some()).unwrap();
    let (side, replay) = draws(seed);
    let side = side.unwrap();
    let mut world = on_soil("farmland");
    world.put(C, sw("pumpkin_stem", &[("age", "5")]));
    world.context().random = LegacyRandom::new(seed);
    let mut stack = bone_meal(1);
    assert!(meal(&mut world, &mut stack, C, Direction::Up).is_some());
    assert_eq!(world.state(relative(C, side)), s("pumpkin"));
    assert_eq!(
        world.state(C),
        with_dir(s("attached_pumpkin_stem"), "facing", side)
    );
    assert_eq!(world.context_ref().random, replay);
    // A failing roll leaves the stem at 7.
    let seed = (0..10_000).find(|seed| draws(*seed).0.is_none()).unwrap();
    let mut world = on_soil("farmland");
    world.put(C, sw("pumpkin_stem", &[("age", "6")]));
    world.context().random = LegacyRandom::new(seed);
    let mut stack = bone_meal(1);
    assert!(meal(&mut world, &mut stack, C, Direction::Up).is_some());
    assert_eq!(world.state(C), sw("pumpkin_stem", &[("age", "7")]));
    assert_eq!(world.context_ref().random, draws(seed).1);
}

/// Cocoa, sweet berry bushes and cave vines grow one step per use without touching the level
/// random, until they no longer take bone meal.
#[test]
fn cocoa_berries_deterministic() {
    let untouched = LegacyRandom::new(21);
    // Cocoa on a jungle log: 0 → 1 → 2, then nothing is used.
    let mut world = MemoryWorld::new();
    world.put(relative(C, Direction::North), s("jungle_log"));
    let cocoa = |age: &str| sw("cocoa", &[("facing", "north"), ("age", age)]);
    world.put(C, cocoa("0"));
    world.context().random = untouched.clone();
    let mut stack = bone_meal(3);
    for age in ["1", "2"] {
        let outcome = click(&mut world, GameMode::Survival, &mut stack, C, Direction::Up);
        assert!(outcome.result.consumes_action());
        assert_eq!(world.state(C), cocoa(age));
    }
    let outcome = click(&mut world, GameMode::Survival, &mut stack, C, Direction::Up);
    assert_eq!(outcome.result, InteractionResult::Pass);
    assert_eq!(stack.count(), 1);
    assert_eq!(world.context_ref().random, untouched);

    // Sweet berry bushes: 0 → 1 → 2 → 3 (the bush passes bone meal to the item), then no
    // longer a target (a click at 3 is the harvest's, not bone meal's).
    let mut world = on_soil("grass_block");
    let bush = |age: i32| with_int(s("sweet_berry_bush"), "age", age);
    world.put(C, bush(0));
    world.context().random = untouched.clone();
    let mut stack = bone_meal(3);
    for age in 1..=3 {
        let outcome = click(&mut world, GameMode::Survival, &mut stack, C, Direction::Up);
        assert!(outcome.result.consumes_action());
        assert_eq!(world.state(C), bush(age));
        assert_eq!(take_level_events(&mut world), [(GROWTH_EVENT, C, 15)]);
    }
    assert!(stack.is_empty());
    assert!(!is_valid_target(&mut world, bush(3), C));
    assert_eq!(world.context_ref().random, untouched);

    // Cave vines, head and body: berries (flags 2); with berries, not a target.
    for vines in ["cave_vines", "cave_vines_plant"] {
        let mut world = MemoryWorld::new();
        world.put(up(C), s("stone"));
        world.put(C, sw(vines, &[("berries", "false")]));
        world.context().random = untouched.clone();
        let mut stack = bone_meal(1);
        assert!(meal(&mut world, &mut stack, C, Direction::Down).is_some());
        assert_eq!(world.state(C), sw(vines, &[("berries", "true")]), "{vines}");
        assert!(world.changed().contains(&C));
        let with_berries = world.state(C);
        assert!(!is_valid_target(&mut world, with_berries, C));
        assert_eq!(world.context_ref().random, untouched, "{vines}");
    }
}

/// Saplings (design D13): the canGrow draws, the 0.45 roll, stage 0 → 1 invisibly, and at
/// stage 1 the bone meal used for nothing but the neighbours' shape updates of Paper's
/// observer notification. Grower rules: dark and pale oak only as a 2×2, the build height,
/// propagules.
#[allow(clippy::too_many_lines)]
#[test]
fn sapling_stage_then_consumed_fail() {
    // Oak: validity draws `nextInt(10)` (its tree list), then the roll.
    let oak_seed = |pass: bool| {
        (0..10_000)
            .find(|seed| {
                let mut random = LegacyRandom::new(*seed);
                random.next_int_bounded(10);
                (f64::from(random.next_float()) < 0.45) == pass
            })
            .unwrap()
    };
    let sapling = |stage: &str| sw("oak_sapling", &[("stage", stage)]);
    // A failed roll: the bone meal is used, 1505 sent, nothing grows.
    let mut world = on_soil("grass_block");
    world.put(C, sapling("0"));
    let seed = oak_seed(false);
    world.context().random = LegacyRandom::new(seed);
    let mut stack = bone_meal(2);
    let outcome = meal(&mut world, &mut stack, C, Direction::Up).unwrap();
    assert_eq!(
        outcome.result,
        InteractionResult::Success(SwingSource::Server)
    );
    assert_eq!(world.state(C), sapling("0"));
    assert_eq!(stack.count(), 1);
    assert_eq!(take_level_events(&mut world), [(GROWTH_EVENT, C, 15)]);
    // A passing roll: stage 1 with flags 260 (nothing sent).
    let seed = oak_seed(true);
    world.context().random = LegacyRandom::new(seed);
    assert!(meal(&mut world, &mut stack, C, Direction::Up).is_some());
    assert_eq!(world.state(C), sapling("1"));
    assert!(world.changed().is_empty());
    let mut replay = LegacyRandom::new(seed);
    replay.next_int_bounded(10);
    replay.next_float();
    assert_eq!(world.context_ref().random, replay);
    assert!(stack.is_empty());

    // Stage 1: the tree fails. The sapling stays, nothing is sent, the bone meal is used, and
    // an observer watching the sapling still fires (Paper's notification of the neighbours).
    let mut world = on_soil("grass_block");
    world.context().rules.random_tick_speed = 0;
    world.put(C, sapling("1"));
    let observer_at = relative(C, Direction::South);
    world.put(observer_at, sw("observer", &[("facing", "north")]));
    let seed = oak_seed(true);
    world.context().random = LegacyRandom::new(seed);
    let mut stack = bone_meal(1);
    assert!(meal(&mut world, &mut stack, C, Direction::Up).is_some());
    assert_eq!(world.state(C), sapling("1"));
    assert!(world.changed().is_empty());
    assert!(stack.is_empty());
    let mut replay = LegacyRandom::new(seed);
    replay.next_int_bounded(10);
    replay.next_float();
    replay.next_int_bounded(10); // The grower's tree draw.
    assert_eq!(world.context_ref().random, replay);
    world.step(2);
    assert!(get_bool(world.state(observer_at), "powered"));

    // Dark oak alone is no target (its only trees are 2×2): nothing used, but the canGrow
    // draw of its 2×2 list is made.
    let mut world = on_soil("grass_block");
    world.put(C, s("dark_oak_sapling"));
    world.context().random = LegacyRandom::new(5);
    let mut stack = bone_meal(1);
    assert!(meal(&mut world, &mut stack, C, Direction::Up).is_none());
    assert_eq!(stack.count(), 1);
    assert!(take_level_events(&mut world).is_empty());
    let mut replay = LegacyRandom::new(5);
    replay.next_int_bounded(1);
    assert_eq!(world.context_ref().random, replay);
    // As a 2×2 it is: at stage 1 the four saplings are written back as they were and each
    // notifies its neighbours (an observer beside the far one fires).
    world.context().rules.random_tick_speed = 0;
    for (dx, dz) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
        world.put(
            p(C.x + dx, C.y, C.z + dz),
            sw("dark_oak_sapling", &[("stage", "1")]),
        );
    }
    let far = p(C.x + 1, C.y, C.z + 1);
    let watcher = relative(far, Direction::East);
    world.put(watcher, sw("observer", &[("facing", "west")]));
    let seed = (0..10_000)
        .find(|seed| {
            let mut random = LegacyRandom::new(*seed);
            random.next_int_bounded(1);
            f64::from(random.next_float()) < 0.45
        })
        .unwrap();
    world.context().random = LegacyRandom::new(seed);
    assert!(meal(&mut world, &mut stack, C, Direction::Up).is_some());
    assert!(stack.is_empty());
    for (dx, dz) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
        assert_eq!(
            world.state(p(C.x + dx, C.y, C.z + dz)),
            sw("dark_oak_sapling", &[("stage", "1")])
        );
    }
    assert!(world.changed().is_empty());
    world.step(2);
    assert!(get_bool(world.state(watcher), "powered"));

    // The shortest oak is 4 high: the top must be inside the build height.
    let top = MemoryWorld::new().min_y() + MemoryWorld::new().height() - 1;
    for (y, valid) in [(top - 4, true), (top - 3, false)] {
        let mut world = MemoryWorld::new();
        let at = p(C.x, y, C.z);
        world.put(at, sapling("0"));
        assert_eq!(
            is_valid_target(&mut world, sapling("0"), at),
            valid,
            "y {y}"
        );
    }

    // Planted propagules always take it (the 0.45 roll); hanging ones grow age without a
    // draw until 4.
    let mut world = on_soil("mud");
    let planted = sw(
        "mangrove_propagule",
        &[("hanging", "false"), ("stage", "0")],
    );
    world.put(C, planted);
    world.context().random = LegacyRandom::new(9);
    assert!(is_valid_target(&mut world, planted, C));
    assert_eq!(world.context_ref().random, LegacyRandom::new(9));
    let mut world = MemoryWorld::new();
    world.put(up(C), s("mangrove_leaves"));
    let hanging = |age: &str| sw("mangrove_propagule", &[("hanging", "true"), ("age", age)]);
    world.put(C, hanging("2"));
    world.context().random = LegacyRandom::new(9);
    let mut stack = bone_meal(1);
    assert!(meal(&mut world, &mut stack, C, Direction::Up).is_some());
    assert_eq!(world.state(C), hanging("3"));
    assert_eq!(world.context_ref().random, LegacyRandom::new(9));
}

/// A [`FeaturePlacer`] for the rules' tests: records each feature asked for, draws one
/// `nextInt(7)` from the feature's random, and, when it succeeds, writes `block` at the
/// origin with flags 19 (as trees do).
#[derive(Debug)]
struct FakeFeatures {
    calls: std::sync::Mutex<Vec<(String, BlockPos)>>,
    succeed: bool,
    block: &'static str,
    flowers: Vec<String>,
}

impl FakeFeatures {
    fn install(world: &mut MemoryWorld, succeed: bool, block: &'static str) -> Arc<Self> {
        let fake = Arc::new(Self {
            calls: std::sync::Mutex::new(Vec::new()),
            succeed,
            block,
            flowers: vec!["minecraft:flower_default".to_owned()],
        });
        world.context().features = fake.clone();
        fake
    }

    fn calls(&self) -> Vec<(String, BlockPos)> {
        self.calls.lock().unwrap().clone()
    }

    fn place(
        &self,
        world: &mut dyn BlockWorld,
        id: String,
        origin: BlockPos,
        mut random: FeatureRandom<'_>,
    ) -> bool {
        random.with(world, |random| random.next_int_bounded(7));
        self.calls.lock().unwrap().push((id, origin));
        if self.succeed {
            world.set_block_default(origin, s(self.block), UpdateFlags(19));
        }
        self.succeed
    }
}

impl FeaturePlacer for FakeFeatures {
    fn place_configured(
        &self,
        world: &mut dyn BlockWorld,
        id: &str,
        origin: BlockPos,
        random: FeatureRandom<'_>,
    ) -> bool {
        self.place(world, id.to_owned(), origin, random)
    }

    fn place_placed(
        &self,
        world: &mut dyn BlockWorld,
        id: &str,
        origin: BlockPos,
        random: FeatureRandom<'_>,
    ) -> bool {
        self.place(world, format!("placed {id}"), origin, random)
    }

    fn bone_meal_features(&self, _: u32) -> Vec<String> {
        self.flowers.clone()
    }
}

/// A level random seed whose first `float` after `skip` bounded draws is below (or not)
/// `chance`.
fn roll_seed(skip: &[i32], chance: f64, pass: bool) -> i64 {
    (0..100_000)
        .find(|seed| {
            let mut random = LegacyRandom::new(*seed);
            for bound in skip {
                random.next_int_bounded(*bound);
            }
            (f64::from(random.next_float()) < chance) == pass
        })
        .unwrap()
}

/// Mushrooms, fungi and azaleas (M12): their validity, their roll (0.4, 0.45), the feature
/// placed at the block, and a failed mushroom put back. Moss blocks and nylium place their
/// patch above; a grass block walks and places grass. Without a feature adapter
/// ([`NoFeatures`]) the bone meal is still used and nothing grows.
#[allow(clippy::too_many_lines)]
#[test]
fn feature_targets_grow() {
    for (block_name, soil, feature, chance) in [
        (
            "brown_mushroom",
            "dirt",
            "minecraft:huge_brown_mushroom",
            0.4,
        ),
        ("red_mushroom", "dirt", "minecraft:huge_red_mushroom", 0.4),
        (
            "crimson_fungus",
            "crimson_nylium",
            "minecraft:crimson_fungus_planted",
            0.4,
        ),
        (
            "warped_fungus",
            "warped_nylium",
            "minecraft:warped_fungus_planted",
            0.4,
        ),
        ("azalea", "moss_block", "minecraft:azalea_tree", 0.45),
        (
            "flowering_azalea",
            "moss_block",
            "minecraft:azalea_tree",
            0.45,
        ),
    ] {
        // A passing roll: one bone meal, 1505, the feature at the block.
        let mut world = on_soil(soil);
        let fake = FakeFeatures::install(&mut world, true, "stone");
        world.put(C, s(block_name));
        world.context().random = LegacyRandom::new(roll_seed(&[], chance, true));
        let mut stack = bone_meal(2);
        assert!(
            meal(&mut world, &mut stack, C, Direction::Up).is_some(),
            "{block_name}"
        );
        assert_eq!(stack.count(), 1, "{block_name}");
        assert_eq!(fake.calls(), [(feature.to_owned(), C)], "{block_name}");
        assert_eq!(world.state(C), s("stone"), "{block_name}");
        assert_eq!(take_level_events(&mut world), [(GROWTH_EVENT, C, 15)]);
        // A failed roll: used, nothing placed.
        let mut world = on_soil(soil);
        let fake = FakeFeatures::install(&mut world, true, "stone");
        world.put(C, s(block_name));
        world.context().random = LegacyRandom::new(roll_seed(&[], chance, false));
        assert!(meal(&mut world, &mut stack, C, Direction::Up).is_some());
        assert!(stack.is_empty(), "{block_name}");
        assert!(fake.calls().is_empty(), "{block_name}");
        assert_eq!(world.state(C), s(block_name), "{block_name}");
    }

    // A huge mushroom that fails: the mushroom is back (flags 3, so it is sent).
    let mut world = on_soil("dirt");
    let fake = FakeFeatures::install(&mut world, false, "stone");
    world.put(C, s("red_mushroom"));
    world.context().random = LegacyRandom::new(roll_seed(&[], 0.4, true));
    assert!(meal(&mut world, &mut bone_meal(1), C, Direction::Up).is_some());
    assert_eq!(fake.calls().len(), 1);
    assert_eq!(world.state(C), s("red_mushroom"));

    // A fungus off its nylium is no target; a mushroom too close to the top neither.
    let mut world = on_soil("warped_nylium");
    world.put(C, s("crimson_fungus"));
    assert!(!is_valid_target(&mut world, s("crimson_fungus"), C));
    let top = world.min_y() + world.height() - 1;
    for (block_name, y, valid) in [
        ("brown_mushroom", top - 7, true),
        ("brown_mushroom", top - 6, false),
        ("red_mushroom", top - 6, true),
        ("red_mushroom", top - 5, false),
    ] {
        let at = p(C.x, y, C.z);
        world.put(at, s(block_name));
        assert_eq!(
            is_valid_target(&mut world, s(block_name), at),
            valid,
            "{block_name} at {y}"
        );
    }
    // An azalea under water is no target.
    let mut world = on_soil("moss_block");
    world.put(C, s("azalea"));
    world.put(up(C), s("water"));
    assert!(!is_valid_target(&mut world, s("azalea"), C));

    // Moss blocks and nylium: their patch above, no roll; refused under a block.
    for (block_name, feature) in [
        ("moss_block", "minecraft:moss_patch_bonemeal"),
        ("pale_moss_block", "minecraft:pale_moss_patch_bonemeal"),
        ("crimson_nylium", "minecraft:nylium_bonemeal"),
        ("warped_nylium", "minecraft:nylium_bonemeal"),
    ] {
        let mut world = MemoryWorld::new();
        let fake = FakeFeatures::install(&mut world, true, "short_grass");
        world.put(C, s(block_name));
        world.context().random = LegacyRandom::new(3);
        assert!(meal(&mut world, &mut bone_meal(1), C, Direction::Up).is_some());
        assert_eq!(fake.calls(), [(feature.to_owned(), up(C))], "{block_name}");
        let mut world = MemoryWorld::new();
        world.put(C, s(block_name));
        world.put(up(C), s("stone"));
        assert!(
            !is_valid_target(&mut world, s(block_name), C),
            "{block_name}"
        );
    }

    // A grass block: 128 walks; the first starts above the block without a step, and every
    // place is grass (`grass_bonemeal`) or a flower of the biome's list.
    let mut world = MemoryWorld::new();
    for dx in -8..=8 {
        for dz in -8..=8 {
            world.put(p(C.x + dx, C.y, C.z + dz), s("grass_block"));
        }
    }
    let fake = FakeFeatures::install(&mut world, false, "stone");
    world.context().random = LegacyRandom::new(11);
    assert!(meal(&mut world, &mut bone_meal(1), C, Direction::Up).is_some());
    let calls = fake.calls();
    assert!(calls.len() > 40, "{}", calls.len());
    assert_eq!(calls[0].1, up(C));
    assert!(calls.iter().all(|(id, at)| {
        (id == "placed minecraft:grass_bonemeal" || id == "minecraft:flower_default")
            && at.y == C.y + 1
    }));
    assert!(calls.iter().any(|(id, _)| id == "minecraft:flower_default"));

    // Without an adapter the targets still take the bone meal; nothing grows.
    let mut world = on_soil("dirt");
    world.put(C, s("brown_mushroom"));
    world.context().random = LegacyRandom::new(roll_seed(&[], 0.4, true));
    let mut stack = bone_meal(1);
    assert!(meal(&mut world, &mut stack, C, Direction::Up).is_some());
    assert!(stack.is_empty());
    assert_eq!(world.state(C), s("brown_mushroom"));
}

/// Saplings growing into trees (M12): the tree list (with flowers nearby the bee list), a
/// 2×2 tree at the square's north-west corner, the sapling replaced, and a random tick at
/// stage 1 placing the tree under its own capture.
#[test]
fn saplings_grow_trees() {
    // Oak, stage 1, by bone meal: canGrow draws `nextInt(10)`, the roll, the tree draw.
    let oak = sw("oak_sapling", &[("stage", "1")]);
    let seed = roll_seed(&[10], 0.45, true);
    for (flower, trees) in [
        (false, ["minecraft:oak", "minecraft:fancy_oak"]),
        (
            true,
            ["minecraft:oak_bees_005", "minecraft:fancy_oak_bees_005"],
        ),
    ] {
        let mut world = on_soil("grass_block");
        let fake = FakeFeatures::install(&mut world, true, "oak_log");
        world.put(C, oak);
        if flower {
            world.put(p(C.x + 1, C.y, C.z + 1), s("dandelion"));
        }
        world.context().random = LegacyRandom::new(seed);
        assert!(meal(&mut world, &mut bone_meal(1), C, Direction::Up).is_some());
        let calls = fake.calls();
        assert_eq!(calls.len(), 1);
        assert!(trees.contains(&calls[0].0.as_str()), "{calls:?}");
        assert_eq!(calls[0].1, C);
        assert_eq!(world.state(C), s("oak_log"));
        assert!(world.changed().contains(&C));
    }

    // Dark oak as a 2×2 (C is the south-east cell): the tree at the north-west one.
    let mut world = on_soil("grass_block");
    let fake = FakeFeatures::install(&mut world, true, "dark_oak_log");
    let dark = sw("dark_oak_sapling", &[("stage", "1")]);
    for (dx, dz) in [(0, 0), (-1, 0), (0, -1), (-1, -1)] {
        world.put(p(C.x + dx, C.y, C.z + dz), dark);
    }
    world.context().random = LegacyRandom::new(roll_seed(&[1], 0.45, true));
    assert!(meal(&mut world, &mut bone_meal(1), C, Direction::Up).is_some());
    let corner = p(C.x - 1, C.y, C.z - 1);
    assert_eq!(fake.calls(), [("minecraft:dark_oak".to_owned(), corner)]);
    assert_eq!(world.state(corner), s("dark_oak_log"));
    // The other three saplings were removed for the tree (air: the fake writes one block).
    assert!(plank_data::blocks::is_air(world.state(C)));

    // A random tick at stage 1: the tree from the tick random, replayed at once.
    let mut world = on_soil("grass_block");
    let fake = FakeFeatures::install(&mut world, true, "oak_log");
    world.put(C, oak);
    let mut random = (0..100_000)
        .map(SimpleRandom::new)
        .find(|random| random.clone().next_float() < 1.0 / 7.0)
        .unwrap();
    let state = world.state(C);
    let untouched = world.context_ref().random.clone();
    world
        .behaviour()
        .random_tick(&mut world, state, C, &mut random);
    assert_eq!(fake.calls().len(), 1);
    assert_eq!(world.state(C), s("oak_log"));
    assert!(world.changed().contains(&C));
    assert_eq!(
        world.context_ref().random,
        untouched,
        "the tick random draws"
    );
}

/// Paper's capture after a tree: a recorded bee nest gets two or three bees, each with
/// `nextInt(599)` ticks in the hive, from the level random.
#[test]
fn captured_bee_nests_get_bees() {
    let mut world = on_soil("grass_block");
    let at = up(C);
    let mut capture = Captured::new(&mut world);
    capture.set_block_default(at, sw("bee_nest", &[("facing", "south")]), UpdateFlags(19));
    let entries = capture.finish();
    world.context().random = LegacyRandom::new(42);
    replay(&mut world, entries, C);
    let mut expected = LegacyRandom::new(42);
    let count = 2 + expected.next_int_bounded(2);
    let ticks: Vec<i32> = (0..count).map(|_| expected.next_int_bounded(599)).collect();
    let bees = match world
        .block_entity(at)
        .and_then(|entity| entity.nbt.get("bees"))
    {
        Some(plank_nbt::Tag::List(list)) => list.clone(),
        other => panic!("no bees: {other:?}"),
    };
    assert_eq!(bees.len(), ticks.len());
    for (bee, ticks) in bees.iter().zip(ticks) {
        let plank_nbt::Tag::Compound(bee) = bee else {
            panic!("not a compound");
        };
        assert_eq!(bee.get("ticks_in_hive"), Some(&plank_nbt::Tag::Int(ticks)));
    }
    assert_eq!(world.context_ref().random, expected);
}

/// Level event 1505 (data 15): at the grown block with a server swing; at the water in front
/// of a sturdy clicked face with a client swing; none when nothing happens. Creative players
/// keep their bone meal.
#[test]
fn level_event_1505() {
    let mut world = on_soil("farmland");
    world.put(C, s("potatoes"));
    let mut stack = bone_meal(1);
    let outcome = click(&mut world, GameMode::Survival, &mut stack, C, Direction::Up);
    assert_eq!(
        outcome.result,
        InteractionResult::Success(SwingSource::Server)
    );
    assert_eq!(take_level_events(&mut world), [(GROWTH_EVENT, C, 15)]);
    assert!(stack.is_empty());

    // Creative: the same growth and event, the count kept.
    let mut world = on_soil("farmland");
    world.put(C, s("potatoes"));
    let mut stack = bone_meal(1);
    let outcome = click(&mut world, GameMode::Creative, &mut stack, C, Direction::Up);
    assert!(outcome.result.consumes_action());
    assert_ne!(world.state(C), s("potatoes"));
    assert_eq!(take_level_events(&mut world), [(GROWTH_EVENT, C, 15)]);
    assert_eq!(stack.count(), 1);

    // The top of sand under water: seagrass grows in the water, the event is there.
    let mut world = MemoryWorld::new();
    world.put(C, s("sand"));
    world.put(up(C), s("water"));
    let mut stack = bone_meal(2);
    let outcome = click(&mut world, GameMode::Survival, &mut stack, C, Direction::Up);
    assert_eq!(
        outcome.result,
        InteractionResult::Success(SwingSource::Client)
    );
    assert_eq!(world.state(up(C)), s("seagrass"));
    assert_eq!(take_level_events(&mut world), [(GROWTH_EVENT, up(C), 15)]);
    assert_eq!(stack.count(), 1);
    // A face that is not sturdy (the seagrass itself, clicked from the side) or no water:
    // nothing.
    for (pos, face) in [(up(C), Direction::North), (C, Direction::North)] {
        let outcome = click(&mut world, GameMode::Survival, &mut stack, pos, face);
        assert_eq!(outcome.result, InteractionResult::Pass);
        assert!(take_level_events(&mut world).is_empty());
        assert_eq!(stack.count(), 1);
    }
}

/// `growWaterPlant` in a warm ocean: the first attempt on a clicked side puts a random wall
/// coral fan there facing out of the clicked face; seagrass with water above may grow tall.
#[test]
fn water_plants_corals_in_warm_ocean() {
    let mut world = MemoryWorld::new();
    world.fill_biome(crate::environment::climate::biome_id("minecraft:warm_ocean").unwrap());
    world.put(C, s("stone"));
    let front = relative(C, Direction::East);
    world.put(front, s("water"));
    let mut stack = bone_meal(1);
    let outcome = click(
        &mut world,
        GameMode::Survival,
        &mut stack,
        C,
        Direction::East,
    );
    assert!(outcome.result.consumes_action());
    let coral = world.state(front);
    assert!(in_tag(coral, "minecraft:wall_corals"), "{}", name(coral));
    assert_eq!(get_dir(coral, "facing"), Some(Direction::East));
    assert!(get_bool(coral, "waterlogged"));
    assert_eq!(take_level_events(&mut world), [(GROWTH_EVENT, front, 15)]);
    assert!(stack.is_empty());
}

/// Paper's capture: during the use the world is untouched and reads see the recorded writes;
/// a position keeps its first place and takes its last state and flags; the replay sets them
/// in that order.
#[test]
fn capture_records_then_replays() {
    let mut world = MemoryWorld::new();
    let a = C;
    let b = up(C);
    let mut capture = Captured::new(&mut world);
    assert!(capture.set_block_default(a, s("stone"), UpdateFlags::ALL));
    assert!(capture.set_block_default(b, s("dirt"), UpdateFlags::CLIENTS));
    assert!(capture.set_block_default(a, s("glass"), UpdateFlags::NONE));
    assert_eq!(capture.state(a), s("glass"));
    assert_eq!(capture.world.state(a), 0);
    let entries = capture.finish();
    assert_eq!(
        entries,
        [
            (a, s("glass"), UpdateFlags::NONE),
            (b, s("dirt"), UpdateFlags::CLIENTS)
        ]
    );
    assert!(world.changed().is_empty());
    replay(&mut world, entries, a);
    assert_eq!(world.state(a), s("glass"));
    assert_eq!(world.state(b), s("dirt"));
    // `a` (flags 260) is not sent; `b` is, once (it is not at the used-on height).
    assert_eq!(world.changed(), [b]);
}

/// `popResource` respects `block_drops`: with the rule off, bone meal on a tall flower
/// (directly or from a dispenser) spawns no item but still draws the position from the
/// level random.
#[test]
fn popped_items_respect_block_drops() {
    for dispensed in [false, true] {
        let mut world = on_soil("grass_block");
        world.put(C, sw("sunflower", &[("half", "lower")]));
        world.put(up(C), sw("sunflower", &[("half", "upper")]));
        world.context().rules.block_drops = false;
        world.context().random = LegacyRandom::new(3);
        let mut stack = bone_meal(2);
        if dispensed {
            assert!(dispense(&mut world, C, &mut stack));
        } else {
            let outcome = click(&mut world, GameMode::Survival, &mut stack, C, Direction::Up);
            assert!(outcome.result.consumes_action());
        }
        assert_eq!(stack.count(), 1, "dispensed {dispensed}");
        assert!(spawned(&world).is_empty(), "dispensed {dispensed}");
        let mut expected = LegacyRandom::new(3);
        for _ in 0..3 {
            expected.next_double_between(-0.25, 0.25);
        }
        assert_eq!(
            world.context_ref().random,
            expected,
            "dispensed {dispensed}"
        );
    }
}

/// A successful bone meal use posts `item_interact_finish` at the player's feet with the
/// player as its source (`BoneMealItem.useOn`'s `causeUseVibration`); a meal that grows
/// nothing posts nothing.
#[test]
fn bone_meal_posts_interact_finish() {
    use crate::entity::EntityRef;
    use crate::world::game_event::GameEvent;

    let mut world = on_soil("grass_block");
    world.put(C, s("grass_block"));
    world.listen(p(8, 64, 6), 16);
    let mut stack = bone_meal(3);
    assert!(meal(&mut world, &mut stack, C, Direction::Up).is_some());
    let posts = world.take_game_events();
    assert_eq!(
        posts.iter().map(|post| post.event).collect::<Vec<_>>(),
        [GameEvent::ITEM_INTERACT_FINISH]
    );
    assert_eq!(posts[0].origin, Vec3::new(8.5, 64.0, 6.5));
    assert_eq!(
        posts[0].context.source,
        Some(EntityRef::Player(7)),
        "the player is the source"
    );

    let mut world = on_soil("stone");
    world.put(C, s("stone"));
    world.listen(p(8, 64, 6), 16);
    let mut stack = bone_meal(3);
    assert!(meal(&mut world, &mut stack, C, Direction::Up).is_none());
    assert!(world.take_game_events().is_empty(), "nothing grew, no post");
}

/// A sneaking player's bone-meal finish carries the stepping-carefully flag
/// (`item_interact_finish` is in `#ignore_vibrations_sneaking`).
#[test]
fn bone_meal_finish_carries_the_sneaking_flag() {
    use crate::world::game_event::GameEvent;

    let mut world = on_soil("grass_block");
    world.put(C, s("grass_block"));
    world.listen(p(8, 64, 6), 16);
    let mut who = player(GameMode::Survival);
    who.secondary_use = true;
    let mut signs = SignEditors::new();
    let mut random = LegacyRandom::new(0);
    let mut no_containers = |_: &mut dyn BlockWorld, _: &Placer, _: BlockPos, _: u16| None;
    let containers: &mut ContainerUse<'_> = &mut no_containers;
    let mut context = UseContext {
        luck: 0.0,
        fall_flying: false,
        placer: &who,
        signs: &mut signs,
        random: &mut random,
        containers,
        sequences: None,
        hotbar: None,
    };
    let mut stack = bone_meal(2);
    assert!(
        use_on(
            &mut world,
            &mut context,
            Hand::Main,
            &mut stack,
            hit(C, Direction::Up)
        )
        .is_some()
    );
    let posts = world.take_game_events();
    assert_eq!(
        posts.iter().map(|post| post.event).collect::<Vec<_>>(),
        [GameEvent::ITEM_INTERACT_FINISH]
    );
    assert!(
        posts[0].context.source_flags.stepping_carefully,
        "the sneaking finish is marked"
    );
}

/// MV-B2: 26.4 refuses bone meal on a small dripleaf half whose other half is missing (and
/// grows nothing); 26.3 accepts it.
#[test]
fn mv_b2_small_dripleaf_bone_meal_needs_the_other_half_in_26_4() {
    use plank_data::{GameVersion, game_data};

    let lone = || {
        let mut world = on_soil("clay");
        world.put(
            C,
            sw("small_dripleaf", &[("half", "lower"), ("facing", "east")]),
        );
        world
    };
    let mut world = lone();
    let mut stack = bone_meal(5);
    assert!(meal(&mut world, &mut stack, C, Direction::Up).is_some());
    game_data::with_version(GameVersion::V26_4, || {
        let mut world = lone();
        let before = world.state(C);
        let mut stack = bone_meal(5);
        assert!(meal(&mut world, &mut stack, C, Direction::Up).is_none());
        assert_eq!(stack.count(), 5, "the meal is kept");
        assert_eq!(world.state(C), before);
        assert_eq!(name(world.state(up(C))), "minecraft:air");
    });
}
