//! The loot of tall grass and large fern asks for the other half beside the broken one, so it
//! must be judged by what stood there at the moment of the break, for every cause of a break;
//! and a moving piston gives the loot of the block it carries.

use plank_data::GameVersion;
use plank_data::blocks::{block, default_state};
use plank_data::game_data::with_version;
use plank_items::{ItemId, ItemStack};
use plank_types::{BlockPos, GameMode, Vec3};

use crate::entity::{EntityKind, RemovalReason};
use crate::interaction::destroy_speed::DigConditions;
use crate::interaction::dig::{DigOutcome, Digger, destroy_block as dig_block};
use crate::interaction::rules::{DEFAULT_BLOCK_INTERACTION_RANGE, SpawnProtection};
use crate::loot::drops::DropRandom;
use crate::loot::resolve_drop_resources;
use crate::world::events::WorldEvent;
use crate::world::explosion::{
    BlockInteraction, ExplosionDamage, ExplosionParams, ExplosionVisuals, explode,
};
use crate::world::flags::UPDATE_LIMIT;
use crate::world::memory::MemoryWorld;
use crate::world::{BlockWorld, Direction, destroy_block};

const LOWER: BlockPos = BlockPos::new(8, 64, 8);
const UPPER: BlockPos = BlockPos::new(8, 65, 8);
const SOIL: BlockPos = BlockPos::new(8, 63, 8);

/// Both double plants whose tables look at the other half, with what shears give.
const PLANTS: [(&str, &str); 2] = [
    ("minecraft:tall_grass", "minecraft:short_grass"),
    ("minecraft:large_fern", "minecraft:fern"),
];

const SEEDS: &str = "minecraft:wheat_seeds";

/// Plants broken for a chance, and the bounds around the expected 100 seeds (12.5 %).
const MANY: usize = 800;
const BOUNDS: std::ops::RangeInclusive<usize> = 60..=145;

type Items = Vec<(&'static str, i32)>;

fn state(name: &str) -> u16 {
    default_state(name).unwrap()
}

fn item(name: &str) -> ItemStack {
    plank_mojang::testing::install_registries().expect("official server jar");
    ItemStack::of(ItemId::from_name(name).unwrap(), 1)
}

fn half(name: &str, half: &str) -> u16 {
    block(name).unwrap().state_with(&[("half", half)]).unwrap()
}

fn plant(world: &mut MemoryWorld, name: &str) {
    world.put(SOIL, state("minecraft:dirt"));
    world.put(LOWER, half(name, "lower"));
    world.put(UPPER, half(name, "upper"));
}

fn digger(mode: GameMode, main_hand: &ItemStack) -> Digger<'_> {
    let feet = Vec3::new(8.5, 64.0, 6.5);
    Digger {
        entity_id: 7,
        uuid: 0x1234,
        mode,
        main_hand,
        secondary_use: false,
        conditions: DigConditions::default(),
        op_level: 0,
        spawn_protection: SpawnProtection {
            spawn: BlockPos::new(0, 64, 0),
            radius: 0,
            any_ops: false,
            is_op: false,
            in_spawn_dimension: true,
        },
        feet,
        eyes: Vec3::new(feet.x, feet.y + 1.62, feet.z),
        interaction_range: DEFAULT_BLOCK_INTERACTION_RANGE,
        block_drops: true,
    }
}

/// Every item the last break gave: the recorded drops resolved, the outbox's item spawns and
/// the item entities (an explosion's), all taken out of the world.
fn take_items(world: &mut MemoryWorld, random: &mut DropRandom, rule: bool) -> Items {
    resolve_drop_resources(world, random, rule);
    let mut items: Items = world
        .context()
        .events
        .drain()
        .filter_map(|event| match event {
            WorldEvent::SpawnItem { stack, .. } => Some((stack.item().name(), stack.count())),
            _ => None,
        })
        .collect();
    let entities: Vec<(i32, &'static str, i32)> = world
        .context_ref()
        .entities
        .iter()
        .filter_map(|entity| match &entity.kind {
            EntityKind::Item(dropped) => Some((
                entity.base.id,
                dropped.stack().item().name(),
                dropped.stack().count(),
            )),
            _ => None,
        })
        .collect();
    for (id, name, count) in entities {
        world
            .context()
            .entities
            .remove(id, RemovalReason::Discarded);
        items.push((name, count));
    }
    items.sort_unstable();
    items
}

fn assert_gone(world: &MemoryWorld, what: &str) {
    for pos in [LOWER, UPPER] {
        let name = plank_data::blocks::block_of_state(world.state(pos))
            .unwrap()
            .name;
        assert!(
            !PLANTS.iter().any(|(plant, _)| *plant == name),
            "{what}: {name} left at {pos}"
        );
    }
}

/// One plant broken by `cause`: everything it gave.
fn broken(
    world: &mut MemoryWorld,
    random: &mut DropRandom,
    name: &str,
    rule: bool,
    cause: &dyn Fn(&mut MemoryWorld, &mut DropRandom),
) -> Items {
    plant(world, name);
    world.context().events.drain();
    cause(world, random);
    let items = take_items(world, random, rule);
    assert_gone(world, name);
    items
}

fn player(
    tool: ItemStack,
    mode: GameMode,
    pos: BlockPos,
    rule: bool,
) -> impl Fn(&mut MemoryWorld, &mut DropRandom) {
    move |world, random| {
        let mut digger = digger(mode, &tool);
        digger.block_drops = rule;
        let mut out = DigOutcome::default();
        assert!(dig_block(world, random, &digger, pos, &mut out));
    }
}

/// The count of seeds over many plants: each plant gives nothing or one seed.
fn seeds(name: &str, cause: &dyn Fn(&mut MemoryWorld, &mut DropRandom)) -> usize {
    let mut world = MemoryWorld::new();
    let mut random = DropRandom::new(1);
    let mut count = 0;
    for _ in 0..MANY {
        let items = broken(&mut world, &mut random, name, true, cause);
        if !items.is_empty() {
            assert_eq!(items, [(SEEDS, 1)], "{name}");
            count += 1;
        }
    }
    count
}

fn assert_chance(name: &str, what: &str, cause: &dyn Fn(&mut MemoryWorld, &mut DropRandom)) {
    let count = seeds(name, cause);
    assert!(BOUNDS.contains(&count), "{name}, {what}: {count} of {MANY}");
}

#[test]
fn shears_on_either_half_give_two_once() {
    for (name, grass) in PLANTS {
        for pos in [LOWER, UPPER] {
            let mut world = MemoryWorld::new();
            let mut random = DropRandom::new(1);
            let shears = player(item("minecraft:shears"), GameMode::Survival, pos, true);
            let items = broken(&mut world, &mut random, name, true, &shears);
            assert_eq!(items, [(grass, 2)], "{name} at {pos}");
        }
    }
}

#[test]
fn the_hand_gives_seeds_one_time_in_eight() {
    for (name, _) in PLANTS {
        for pos in [LOWER, UPPER] {
            let hand = player(ItemStack::EMPTY, GameMode::Survival, pos, true);
            assert_chance(name, &format!("hand at {pos}"), &hand);
        }
    }
}

#[test]
fn creative_and_the_game_rule_give_nothing() {
    for (name, _) in PLANTS {
        for pos in [LOWER, UPPER] {
            let mut world = MemoryWorld::new();
            let mut random = DropRandom::new(1);
            let creative = player(item("minecraft:shears"), GameMode::Creative, pos, true);
            let items = broken(&mut world, &mut random, name, true, &creative);
            assert!(items.is_empty(), "{name} at {pos}, creative: {items:?}");
            let off = player(item("minecraft:shears"), GameMode::Survival, pos, false);
            let items = broken(&mut world, &mut random, name, false, &off);
            assert!(
                items.is_empty(),
                "{name} at {pos}, block_drops off: {items:?}"
            );
        }
    }
}

#[test]
fn removed_soil_and_destroying_give_seeds() {
    for (name, _) in PLANTS {
        assert_chance(name, "soil removed", &|world, _| {
            destroy_block(world, SOIL, false, None, UPDATE_LIMIT);
        });
        // `/setblock ... destroy` and every other `Level.destroyBlock` with drops.
        for pos in [LOWER, UPPER] {
            assert_chance(name, &format!("destroyed at {pos}"), &|world, _| {
                destroy_block(world, pos, true, None, UPDATE_LIMIT);
            });
        }
    }
}

#[test]
fn water_gives_seeds_in_both_versions() {
    for version in [GameVersion::V26_3, GameVersion::V26_4] {
        with_version(version, || {
            for (name, _) in PLANTS {
                for level in [0, 1] {
                    let from = BlockPos::new(7, 64 + level, 8);
                    let water = state("minecraft:water");
                    assert_chance(
                        name,
                        &format!("{version:?} water at {from}"),
                        &|world, _| {
                            // A level floor around the source, so that no hole draws the
                            // water from the plant, and no water left from the last one.
                            for x in from.x - 2..=from.x + 2 {
                                for z in from.z - 2..=from.z + 2 {
                                    let cell = BlockPos::new(x, from.y, z);
                                    if cell != LOWER && cell != UPPER {
                                        world.put(cell, 0);
                                        let below = BlockPos::new(x, from.y - 1, z);
                                        if below != LOWER {
                                            world.put(below, state("minecraft:stone"));
                                        }
                                    }
                                }
                            }
                            world.put(from, water);
                            crate::fluids::flow::tick(world, from, water, crate::fluids::WATER);
                        },
                    );
                }
            }
        });
    }
}

#[test]
fn a_piston_gives_seeds() {
    let base = BlockPos::new(7, 64, 8);
    let piston = block("minecraft:piston")
        .unwrap()
        .state_with(&[("facing", "east")])
        .unwrap();
    for (name, _) in PLANTS {
        assert_chance(name, "piston", &|world, _| {
            world.put(base, piston);
            for x in 9..11 {
                world.put(BlockPos::new(x, 64, 8), 0);
            }
            assert!(crate::piston::base::move_blocks(
                world,
                base,
                Direction::East,
                true,
                false
            ));
        });
    }
}

fn blast() -> ExplosionParams {
    ExplosionParams {
        center: Vec3::new(10.5, 64.5, 8.5),
        radius: 4.0,
        fire: false,
        interaction: BlockInteraction::Destroy,
        source: None,
        damage_source: None,
        damage: ExplosionDamage::DEFAULT,
        particles: ExplosionVisuals::DEFAULT,
        sets_impulse: false,
        indirect_source: None,
    }
}

#[test]
fn an_explosion_gives_seeds() {
    for (name, _) in PLANTS {
        let mut world = MemoryWorld::new();
        let mut random = DropRandom::new(1);
        let mut count = 0;
        for _ in 0..MANY {
            plant(&mut world, name);
            world.context().events.drain();
            explode(&mut world, blast());
            let items = take_items(&mut world, &mut random, true);
            // The soil may drop itself; the plant is what is counted.
            let seeds: Items = items.into_iter().filter(|(n, _)| *n == SEEDS).collect();
            assert!(seeds.len() <= 1, "{name}: {seeds:?}");
            count += seeds.len();
        }
        assert!(BOUNDS.contains(&count), "{name}: {count} of {MANY}");
    }
}

#[test]
fn the_other_two_high_plants_give_one_of_themselves() {
    let plants = [
        (
            "minecraft:sunflower",
            "minecraft:sunflower",
            ItemStack::EMPTY,
        ),
        ("minecraft:lilac", "minecraft:lilac", ItemStack::EMPTY),
        (
            "minecraft:rose_bush",
            "minecraft:rose_bush",
            ItemStack::EMPTY,
        ),
        ("minecraft:peony", "minecraft:peony", ItemStack::EMPTY),
        (
            "minecraft:pitcher_plant",
            "minecraft:pitcher_plant",
            ItemStack::EMPTY,
        ),
        (
            "minecraft:small_dripleaf",
            "minecraft:small_dripleaf",
            item("minecraft:shears"),
        ),
    ];
    for (name, dropped, tool) in plants {
        for pos in [LOWER, UPPER] {
            let mut world = MemoryWorld::new();
            let mut random = DropRandom::new(1);
            plant(&mut world, name);
            world.put(SOIL, state("minecraft:moss_block"));
            world.context().events.drain();
            player(tool.clone(), GameMode::Survival, pos, true)(&mut world, &mut random);
            let items = take_items(&mut world, &mut random, true);
            assert_eq!(items, [(dropped, 1)], "{name} at {pos}");
            assert_eq!((world.state(LOWER), world.state(UPPER)), (0, 0), "{name}");
        }
    }
}

/// A moving piston that carries `moved`, at [`LOWER`].
fn moving(world: &mut MemoryWorld, moved: u16) {
    let state = crate::piston::moving_state(Direction::East, false);
    world.put(LOWER, state);
    let kind = plank_world::expected_block_entity(state).unwrap();
    let mut entity = plank_world::BlockEntity::new_at(kind, LOWER.x, LOWER.y, LOWER.z).unwrap();
    crate::piston::moving::MovingPiston::new(moved, Direction::East, true, false)
        .encode(&mut entity.nbt);
    world.put_block_entity(LOWER, entity);
}

#[test]
fn a_moving_piston_gives_the_block_it_carries() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let carried = state("minecraft:diamond_block");
    let mut world = MemoryWorld::new();
    let mut random = DropRandom::new(1);
    moving(&mut world, carried);
    explode(&mut world, blast());
    assert_eq!(world.state(LOWER), 0);
    assert_eq!(
        take_items(&mut world, &mut random, true),
        [("minecraft:diamond_block", 1)],
        "explosion"
    );
    moving(&mut world, carried);
    world.context().events.drain();
    destroy_block(&mut world, LOWER, true, None, UPDATE_LIMIT);
    assert_eq!(
        take_items(&mut world, &mut random, true),
        [("minecraft:diamond_block", 1)],
        "destroyed"
    );
}
