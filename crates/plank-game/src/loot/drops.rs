//! Turning loot into item entities: `Block.dropResources`/`popResource`, container contents
//! scattered on removal (`Containers.dropContents`), the creative shulker box drop, and the
//! outbox's [`WorldEvent::DropResources`] records.
//!
//! Item entities are spawned by the application from [`WorldEvent::SpawnItem`]. Random
//! positions and the split sizes of scattered stacks come from the level's random
//! ([`DropRandom::level`]); loot rolls from the table's random sequence.

use plank_items::{ItemId, ItemStack};
use plank_types::BlockPos;
use plank_world::BlockEntity;

use super::components::{block_entity_components, slots_of};
use super::eval::{LootContext, generate};
use super::random::{LegacyRandom, RandomSequences, RandomSource};
use super::{LootTable, block_table};
use crate::world::BlockWorld;
use crate::world::events::WorldEvent;

/// `EntityType.ITEM` width and height.
pub const ITEM_SIZE: f64 = 0.25;

/// `ItemEntity.setDefaultPickUpDelay`.
pub const DEFAULT_PICKUP_DELAY: i32 = 10;

/// The random state drops draw from: the level's random and its loot random sequences.
#[derive(Debug, Clone)]
pub struct DropRandom {
    /// The level's random (`Level.random`).
    pub level: LegacyRandom,
    /// The random sequences of loot tables.
    pub sequences: RandomSequences,
}

impl DropRandom {
    /// Random state for a world with `world_seed`; `level_seed` seeds the level's random
    /// (vanilla seeds it from the clock).
    pub fn new(world_seed: i64, level_seed: i64) -> Self {
        Self {
            level: LegacyRandom::new(level_seed),
            sequences: RandomSequences::new(world_seed),
        }
    }
}

/// What broke a block, for its drops.
#[derive(Debug, Clone, Copy)]
pub struct Breaker<'a> {
    /// Entity id of the breaking entity (`THIS_ENTITY`), if any.
    pub entity: Option<i32>,
    /// The tool (`TOOL`): the empty stack when no entity broke the block.
    pub tool: &'a ItemStack,
}

impl Breaker<'_> {
    /// No entity, empty tool (`Block.dropResources(state, level, pos, blockEntity)`).
    pub const NONE: Breaker<'static> = Breaker {
        entity: None,
        tool: &ItemStack::EMPTY,
    };
}

/// `Block.getDrops`: the stacks the loot table of `state` gives.
pub fn block_drops(
    world: &dyn BlockWorld,
    random: &mut DropRandom,
    pos: BlockPos,
    state: u16,
    block_entity: Option<&BlockEntity>,
    breaker: Breaker<'_>,
) -> Vec<ItemStack> {
    let Some(table) = block_table(state) else {
        return Vec::new();
    };
    roll(table, world, random, pos, state, block_entity, breaker)
}

fn roll(
    table: &LootTable,
    world: &dyn BlockWorld,
    random: &mut DropRandom,
    pos: BlockPos,
    state: u16,
    block_entity: Option<&BlockEntity>,
    breaker: Breaker<'_>,
) -> Vec<ItemStack> {
    let ctx = LootContext {
        world,
        pos,
        state,
        block_entity,
        tool: Some(breaker.tool),
        entity_present: breaker.entity.is_some(),
        luck: 0.0,
    };
    match &table.random_sequence {
        Some(id) => generate(table, &ctx, random.sequences.get(id)),
        None => generate(table, &ctx, &mut random.level),
    }
}

/// `Block.dropResources(state, level, pos, blockEntity, breaker, tool)`: the drops, each
/// popped at `pos` ([`pop_resource`]). `block_drops` is the `block_drops` game rule.
/// Experience (`spawnAfterBreak`) is not spawned (M10).
pub fn drop_resources(
    world: &mut dyn BlockWorld,
    random: &mut DropRandom,
    pos: BlockPos,
    state: u16,
    block_entity: Option<&BlockEntity>,
    breaker: Breaker<'_>,
    block_drops_rule: bool,
) {
    let stacks = block_drops(world.as_dyn(), random, pos, state, block_entity, breaker);
    for stack in stacks {
        if let Some(event) = pop_resource(&mut random.level, pos, stack, block_drops_rule) {
            world.context().events.push(event);
        }
    }
}

/// `Block.popResource`: an item entity at a random point around the block centre, lowered by
/// half the item height, with the default pickup delay and vanilla's random motion. The
/// position is drawn even when nothing spawns (empty stack or `block_drops` off).
pub fn pop_resource(
    random: &mut dyn RandomSource,
    pos: BlockPos,
    stack: ItemStack,
    block_drops_rule: bool,
) -> Option<WorldEvent> {
    let half_height = ITEM_SIZE / 2.0;
    let x = f64::from(pos.x) + 0.5 + random.next_double_between(-0.25, 0.25);
    let y = f64::from(pos.y) + 0.5 + random.next_double_between(-0.25, 0.25) - half_height;
    let z = f64::from(pos.z) + 0.5 + random.next_double_between(-0.25, 0.25);
    (!stack.is_empty() && block_drops_rule).then_some(WorldEvent::SpawnItem {
        pos: [x, y, z],
        stack,
        motion: None,
        pickup_delay: DEFAULT_PICKUP_DELAY,
        thrower: None,
        owner: None,
    })
}

/// `Containers.dropItemStack`: a random point in the block (inset by half an item), then the
/// stack in pieces of 10–30 items, each with a triangular random motion and no pickup delay.
pub fn scatter(
    random: &mut dyn RandomSource,
    events: &mut Vec<WorldEvent>,
    pos: BlockPos,
    mut stack: ItemStack,
) {
    let range = 1.0 - ITEM_SIZE;
    let half = ITEM_SIZE / 2.0;
    let x = f64::from(pos.x) + random.next_double() * range + half;
    let y = f64::from(pos.y) + random.next_double() * range;
    let z = f64::from(pos.z) + random.next_double() * range + half;
    while !stack.is_empty() {
        let piece = stack.split(random.next_int_bounded(21) + 10);
        let spread = 0.114_850_001_711_398_36;
        let motion = [
            random.triangle(0.0, spread),
            random.triangle(0.2, spread),
            random.triangle(0.0, spread),
        ];
        events.push(WorldEvent::SpawnItem {
            pos: [x, y, z],
            stack: piece,
            motion: Some(motion),
            pickup_delay: 0,
            thrower: None,
            owner: None,
        });
    }
}

/// The number of slots of a container block entity type that drops its contents on removal
/// (`Container.getContainerSize`); `None` for every other type.
fn container_size(name: &str) -> Option<usize> {
    Some(match name {
        "minecraft:chest" | "minecraft:trapped_chest" | "minecraft:barrel" => 27,
        "minecraft:dispenser" | "minecraft:dropper" | "minecraft:crafter" => 9,
        "minecraft:hopper" | "minecraft:brewing_stand" => 5,
        "minecraft:furnace"
        | "minecraft:smoker"
        | "minecraft:blast_furnace"
        | "minecraft:shelf" => 3,
        "minecraft:chiseled_bookshelf" => 6,
        "minecraft:campfire" => 4,
        "minecraft:decorated_pot" => 1,
        _ => return None,
    })
}

/// Vanilla's `RandomizableContainer` block entity types: the containers a `LootTable` fills.
const RANDOMIZABLE_CONTAINERS: &[&str] = &[
    "minecraft:chest",
    "minecraft:trapped_chest",
    "minecraft:barrel",
    "minecraft:dispenser",
    "minecraft:dropper",
    "minecraft:hopper",
    "minecraft:shulker_box",
    "minecraft:crafter",
    "minecraft:decorated_pot",
];

/// Whether `entity` is a container whose `LootTable` was never rolled (D23: survival players
/// may not break it, and it drops nothing when removed otherwise).
pub fn holds_pending_loot(entity: &BlockEntity) -> bool {
    RANDOMIZABLE_CONTAINERS.contains(&type_name(entity.kind))
        && entity.nbt.contains_key("LootTable")
}

/// The registry name of a block entity type.
fn type_name(kind: u32) -> &'static str {
    plank_items::registry::entry_of("minecraft:block_entity_type", kind).unwrap_or("")
}

/// `BlockEntity.preRemoveSideEffects`: what a removed block entity drops. Containers scatter
/// every slot (shulker boxes keep theirs in the item), jukeboxes pop their disc, lecterns
/// their book. A container that still has a pending `LootTable` drops nothing (D23: its loot
/// is not generated). Undecodable (locked) stacks are not dropped.
pub fn pre_remove_side_effects(
    world: &mut dyn BlockWorld,
    random: &mut dyn RandomSource,
    pos: BlockPos,
    old_state: u16,
    entity: &BlockEntity,
) {
    let mut events = Vec::new();
    let name = type_name(entity.kind);
    let nbt = &entity.nbt;
    if let Some(size) = container_size(name) {
        if nbt.contains_key("LootTable") {
            return;
        }
        let mut slots = match (name, nbt.get("item")) {
            ("minecraft:decorated_pot", Some(plank_nbt::Tag::Compound(item))) => {
                vec![plank_items::ItemSlot::from_nbt(item)]
            }
            _ => nbt.list("Items").map_or_else(Vec::new, slots_of),
        };
        slots.resize(size.max(slots.len()), plank_items::ItemSlot::Empty);
        for slot in slots {
            let stack = slot.stack().cloned().unwrap_or(ItemStack::EMPTY);
            scatter(random, &mut events, pos, stack);
        }
    } else if name == "minecraft:jukebox" {
        if let Some(stack) = nbt
            .compound("RecordItem")
            .and_then(|c| ItemStack::from_nbt(c).ok())
            .filter(|s| !s.is_empty())
        {
            // `atLowerCornerWithOffset(0.5, 1.01, 0.5).offsetRandomXZ(random, 0.7)`.
            let dx = f64::from((random.next_float() - 0.5) * 0.7);
            let dz = f64::from((random.next_float() - 0.5) * 0.7);
            events.push(WorldEvent::SpawnItem {
                pos: [
                    f64::from(pos.x) + 0.5 + dx,
                    f64::from(pos.y) + 1.01,
                    f64::from(pos.z) + 0.5 + dz,
                ],
                stack,
                motion: None,
                pickup_delay: DEFAULT_PICKUP_DELAY,
                thrower: None,
                owner: None,
            });
        }
    } else if name == "minecraft:lectern"
        && plank_data::blocks::property_of(old_state, "has_book") == Some("true")
        && let Some(stack) = nbt
            .compound("Book")
            .and_then(|c| ItemStack::from_nbt(c).ok())
            .filter(|s| !s.is_empty())
    {
        let (sx, sz) = match plank_data::blocks::property_of(old_state, "facing") {
            Some("north") => (0.0, -1.0),
            Some("south") => (0.0, 1.0),
            Some("west") => (-1.0, 0.0),
            Some("east") => (1.0, 0.0),
            _ => (0.0, 0.0),
        };
        events.push(WorldEvent::SpawnItem {
            pos: [
                f64::from(pos.x) + 0.5 + 0.25 * sx,
                f64::from(pos.y) + 1.0,
                f64::from(pos.z) + 0.5 + 0.25 * sz,
            ],
            stack,
            motion: None,
            pickup_delay: DEFAULT_PICKUP_DELAY,
            thrower: None,
            owner: None,
        });
    }
    let outbox = &mut world.context().events;
    for event in events {
        outbox.push(event);
    }
}

/// [`pre_remove_side_effects`] for the block behaviour hook, which has no random of its own:
/// the scatter draws from a level random seeded by the position and the game time (vanilla's
/// level random is seeded from the clock, so no sequence of it can be matched anyway).
pub fn on_block_entity_removed(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    old_state: u16,
    entity: &BlockEntity,
) {
    let seed = super::random::mix_stafford13(
        (i64::from(pos.x).wrapping_mul(3_129_871)
            ^ i64::from(pos.z).wrapping_mul(116_129_781)
            ^ i64::from(pos.y))
        .cast_unsigned()
            ^ world.game_time().cast_unsigned(),
    );
    let mut random = LegacyRandom::new(seed.cast_signed());
    pre_remove_side_effects(world, &mut random, pos, old_state, entity);
}

/// `ShulkerBoxBlock.playerWillDestroy` for a creative player: a non-empty shulker box drops
/// itself with its components (contents, name, lock) at the block centre. Returns whether it
/// dropped.
pub fn creative_shulker_drop(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    state: u16,
    entity: &BlockEntity,
) -> bool {
    if type_name(entity.kind) != "minecraft:shulker_box" {
        return false;
    }
    let has_items = entity
        .nbt
        .list("Items")
        .is_some_and(|items| slots_of(items).iter().any(|s| !s.is_empty()));
    if !has_items {
        return false;
    }
    let Some(item) = plank_data::physics::block_of_state(state)
        .and_then(|b| ItemId::from_raw(u32::from(b.item)))
        .filter(|item| !item.is_air())
    else {
        return false;
    };
    let mut stack = ItemStack::of(item, 1);
    for (ty, value) in block_entity_components(entity) {
        stack.set(ty, value);
    }
    world.context().events.push(WorldEvent::SpawnItem {
        pos: [
            f64::from(pos.x) + 0.5,
            f64::from(pos.y) + 0.5,
            f64::from(pos.z) + 0.5,
        ],
        stack,
        motion: None,
        pickup_delay: DEFAULT_PICKUP_DELAY,
        thrower: None,
        owner: None,
    });
    true
}

/// Replaces every [`WorldEvent::DropResources`] in the outbox with the item spawns of its
/// loot (no tool; the breaker entity counts as present), keeping the order of everything else.
///
/// The loot is rolled now, against the world as it is now: a `location_check` (double
/// plants) sees the neighbour after the change, where vanilla rolls before it. Player breaks
/// do not go through this (they roll at once with their tool).
pub fn resolve_drop_resources(
    world: &mut dyn BlockWorld,
    random: &mut DropRandom,
    block_drops_rule: bool,
) {
    if !world
        .context()
        .events
        .events()
        .iter()
        .any(|e| matches!(e, WorldEvent::DropResources { .. }))
    {
        return;
    }
    let events: Vec<WorldEvent> = world.context().events.drain().collect();
    let mut out = Vec::with_capacity(events.len());
    for event in events {
        let WorldEvent::DropResources {
            pos,
            state,
            block_entity,
            breaker,
        } = event
        else {
            out.push(event);
            continue;
        };
        let stacks = block_drops(
            world.as_dyn(),
            random,
            pos,
            state,
            block_entity.as_ref(),
            Breaker {
                entity: breaker,
                tool: &ItemStack::EMPTY,
            },
        );
        for stack in stacks {
            out.extend(pop_resource(
                &mut random.level,
                pos,
                stack,
                block_drops_rule,
            ));
        }
    }
    let outbox = &mut world.context().events;
    for event in out {
        outbox.push(event);
    }
}
