//! Turning loot into item entities: `Block.dropResources`/`popResource`, container contents
//! scattered on removal (`Containers.dropContents`), the creative shulker box drop, the
//! outbox's [`WorldEvent::DropResources`] records, and the experience of broken blocks and
//! furnaces (M10 design D16).
//!
//! Item entities are spawned by the application from [`WorldEvent::SpawnItem`]. Random
//! positions and the split sizes of scattered stacks come from the level's random
//! ([`DropRandom::level`]); loot rolls from the table's random sequence.
//!
//! # Block experience (D16, S6)
//!
//! A block with an experience provider (the probe's per-block table: ores, redstone ore,
//! spawners; the sculk family's own values) pays `base + nextInt(bound)…` of the level
//! random ([`block_experience`]), run through the tool's `block_experience` enchantment effects
//! (Silk Touch sets it to 0) except for spawners. A player's break samples it **before** the
//! loot rolls (Paper's `getExpDrop`); any other break with drops (`setblock … destroy`, fluids,
//! pistons) after them (`spawnAfterBreak`, S6). Either way the orbs spawn at the block centre
//! after the item drops, and only with the `block_drops` game rule ([`pop_experience`]): the
//! award is queued in the outbox behind the item spawns ([`WorldEvent::AwardExperience`],
//! [`crate::entity::orb::award_after_drops`]), so the application adds and pairs the orbs right
//! after the items. A broken furnace pays its `RecipesUsed` the same way after its contents
//! ([`pre_remove_side_effects`]).

use plank_items::components::records::BlockStateProperties;
use plank_items::{ComponentType, ComponentValue, ItemId, ItemStack};
use plank_types::BlockPos;
use plank_world::BlockEntity;

use super::block_table;
use super::components::{block_entity_components, slots_of};
use super::eval::{LootContext, Neighbours, generate};
use super::random::{LegacyRandom, RandomSource};
use crate::world::BlockWorld;
use crate::world::events::WorldEvent;

/// `EntityType.ITEM` width and height.
pub const ITEM_SIZE: f64 = 0.25;

/// `ItemEntity.setDefaultPickUpDelay`.
pub const DEFAULT_PICKUP_DELAY: i32 = 10;

/// The level random drops draw from. Loot rolls from the table's random sequence in the
/// server's one store ([`crate::world::WorldContext::loot_sequences`]).
#[derive(Debug, Clone)]
pub struct DropRandom {
    /// The level's random (`Level.random`).
    pub level: LegacyRandom,
}

impl DropRandom {
    /// `level_seed` seeds the level's random (vanilla seeds it from the clock).
    pub fn new(level_seed: i64) -> Self {
        Self {
            level: LegacyRandom::new(level_seed),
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
    world: &mut dyn BlockWorld,
    random: &mut DropRandom,
    pos: BlockPos,
    state: u16,
    block_entity: Option<&BlockEntity>,
    around: Neighbours,
    breaker: Breaker<'_>,
) -> Vec<ItemStack> {
    let state = super::dropping_state(state, block_entity);
    let Some(table) = block_table(state) else {
        return Vec::new();
    };
    let run = |world: &dyn BlockWorld, random: &mut dyn RandomSource| {
        let ctx = LootContext {
            world,
            pos,
            state,
            block_entity,
            tool: Some(breaker.tool),
            entity_present: breaker.entity.is_some(),
            luck: 0.0,
            maps: world.exploration_maps(),
            around: Some(around),
        };
        generate(table, &ctx, random)
    };
    match &table.random_sequence {
        Some(id) => super::with_sequence(world, id, run),
        None => run(world.as_dyn(), &mut random.level),
    }
}

/// `Block.dropResources(state, level, pos, blockEntity, breaker, tool)`: the drops, each
/// popped at `pos` ([`pop_resource`]), then the block's experience (see the module
/// documentation: a breaking entity, the player, samples it before the loot rolls). The
/// caller has checked the player's tool (`hasCorrectToolForDrops`). `block_drops` is the
/// `block_drops` game rule.
#[allow(
    clippy::too_many_arguments,
    reason = "one argument per fact of the break"
)]
pub fn drop_resources(
    world: &mut dyn BlockWorld,
    random: &mut DropRandom,
    pos: BlockPos,
    state: u16,
    block_entity: Option<&BlockEntity>,
    around: Neighbours,
    breaker: Breaker<'_>,
    block_drops_rule: bool,
) {
    let sampled = breaker
        .entity
        .map(|_| block_experience(&mut random.level, state, breaker.tool));
    let stacks = block_drops(world, random, pos, state, block_entity, around, breaker);
    for stack in stacks {
        if let Some(event) = pop_resource(&mut random.level, pos, stack, block_drops_rule) {
            world.context().events.push(event);
        }
    }
    let experience =
        sampled.unwrap_or_else(|| block_experience(&mut random.level, state, breaker.tool));
    pop_experience(world, pos, experience, block_drops_rule);
    // M11c1 SP: an infested block's silverfish.
    crate::blocks::infested::spawn_after_break(world, pos, state, breaker.tool, block_drops_rule);
}

/// Block classes whose experience the tool's enchantments do not change (`SpawnerBlock`
/// pops its draws as they are).
const UNENCHANTED_EXPERIENCE: &[&str] = &["SpawnerBlock"];

/// The experience breaking `state` with `tool` gives (`spawnAfterBreak`'s amount, Paper's
/// `getExpDrop`): the provider's base plus one `nextInt` of `random` per draw, then the tool's
/// `block_experience` effects (Silk Touch: 0) unless the block is a spawner. 0 for blocks
/// without a provider (no draw).
pub fn block_experience(random: &mut dyn RandomSource, state: u16, tool: &ItemStack) -> i32 {
    let Some(physics) = plank_data::physics::block_of_state(state) else {
        return 0;
    };
    let Some(provider) = physics.experience else {
        return 0;
    };
    let mut amount = i32::from(provider.base);
    for &bound in provider.draws {
        amount += random.next_int_bounded(i32::from(bound));
    }
    if UNENCHANTED_EXPERIENCE.contains(&physics.class) {
        return amount;
    }
    crate::enchant::process_item_value(
        "block_experience",
        tool,
        tool,
        amount,
        &mut crate::enchant::value::SourceRandom(random),
    )
}

/// `Block.popExperience`: with the `block_drops` game rule and a positive amount, orbs at the
/// block centre, awarded after the outbox's item spawns queued before.
pub fn pop_experience(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    amount: i32,
    block_drops_rule: bool,
) {
    if let Some(event) = experience_event(pos, amount, block_drops_rule) {
        world.context().events.push(event);
    }
}

/// The outbox record of [`pop_experience`], if any.
fn experience_event(pos: BlockPos, amount: i32, block_drops_rule: bool) -> Option<WorldEvent> {
    (block_drops_rule && amount > 0).then(|| WorldEvent::AwardExperience {
        pos: centre(pos),
        amount,
    })
}

/// `spawnAfterBreak(level, pos, tool, dropExperience)` for the breaks that do not go through
/// [`drop_resources`] (an explosion: `drop_experience` only when a player caused it): the
/// block's experience sampled now and popped.
pub fn spawn_after_break(
    world: &mut dyn BlockWorld,
    random: &mut dyn RandomSource,
    pos: BlockPos,
    state: u16,
    tool: &ItemStack,
    drop_experience: bool,
    block_drops_rule: bool,
) {
    if drop_experience {
        let amount = block_experience(random, state, tool);
        pop_experience(world, pos, amount, block_drops_rule);
    }
    // M11c1 SP: an infested block's silverfish.
    crate::blocks::infested::spawn_after_break(world, pos, state, tool, block_drops_rule);
}

/// `Vec3.atCenterOf(pos)`.
fn centre(pos: BlockPos) -> plank_types::Vec3 {
    plank_types::Vec3::new(
        f64::from(pos.x) + 0.5,
        f64::from(pos.y) + 0.5,
        f64::from(pos.z) + 0.5,
    )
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
    // All three axes are drawn (x, y, z) before anything decides whether an item spawns.
    let mut jittered = |cell: i32| f64::from(cell) + 0.5 + random.next_double_between(-0.25, 0.25);
    let x = jittered(pos.x);
    let y = jittered(pos.y) - half_height;
    let z = jittered(pos.z);
    (!stack.is_empty() && block_drops_rule).then_some(WorldEvent::SpawnItem {
        pos: [x, y, z],
        stack,
        motion: None,
        pickup_delay: DEFAULT_PICKUP_DELAY,
        thrower: None,
        owner: None,
        motion_drawn: false,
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
            motion_drawn: false,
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

/// The registry name of a block entity type.
fn type_name(kind: u32) -> &'static str {
    plank_items::registry::entry_of("minecraft:block_entity_type", kind).unwrap_or("")
}

/// Whether `entity` holds a stack Plank cannot decode (a locked slot). Removing it would drop
/// the rest and destroy that stack, so its block is not broken or replaced.
pub fn holds_locked_stack(entity: &BlockEntity) -> bool {
    let name = type_name(entity.kind);
    let locked = |key: &str| {
        entity
            .nbt
            .compound(key)
            .is_some_and(|stored| plank_items::ItemSlot::from_nbt(stored).is_locked())
    };
    match name {
        "minecraft:decorated_pot" => locked("item"),
        "minecraft:lectern" => locked("Book"),
        "minecraft:jukebox" => locked("RecordItem"),
        _ if name == "minecraft:shulker_box" || container_size(name).is_some() => entity
            .nbt
            .list("Items")
            .is_some_and(|items| slots_of(items).iter().any(plank_items::ItemSlot::is_locked)),
        _ => false,
    }
}

/// [`holds_locked_stack`] for the block at `pos`.
pub fn keeps_locked_stack(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    crate::blocks::has_block_entity(world.state(pos))
        && world.block_entity(pos).is_some_and(holds_locked_stack)
}

/// Discards the locked stacks of the block entity at `pos`, for a block command that
/// destroys the block: the command removes it either way (it writes its own block next,
/// without the removal drops), so the block and every readable stack have to drop first.
pub fn discard_locked_stacks(world: &mut dyn BlockWorld, pos: BlockPos) {
    if !keeps_locked_stack(world.as_dyn(), pos) {
        return;
    }
    let Some(entity) = world.block_entity_mut(pos) else {
        return;
    };
    let locked = |stored: &plank_nbt::Compound| {
        let mut stack = stored.clone();
        stack.remove("Slot");
        plank_items::ItemSlot::from_nbt(&stack).is_locked()
    };
    for key in ["item", "Book", "RecordItem"] {
        if entity.nbt.compound(key).is_some_and(locked) {
            entity.nbt.remove(key);
        }
    }
    if let Some(items) = entity.nbt.list("Items") {
        let readable = items
            .iter()
            .filter(|entry| !entry.as_compound().is_some_and(locked))
            .cloned()
            .collect();
        entity.nbt.insert("Items", plank_nbt::Tag::List(readable));
    }
}

/// `BlockEntity.preRemoveSideEffects`: what a removed block entity drops. Containers scatter
/// every slot (shulker boxes keep theirs in the item), jukeboxes pop their disc (a playing
/// song stops first, [`crate::block_entity::jukebox::pop_on_removal`]), lecterns their book.
/// A container that still has a pending `LootTable` rolls it first, with no player
/// ([`crate::loot::container`]: `Containers.dropContents` reads every slot). A block holding an
/// undecodable (locked) stack never gets here ([`holds_locked_stack`]; a command that
/// destroys such a block discards that stack first, [`discard_locked_stacks`]).
pub fn pre_remove_side_effects(
    world: &mut dyn BlockWorld,
    random: &mut dyn RandomSource,
    pos: BlockPos,
    old_state: u16,
    entity: &BlockEntity,
) {
    let mut events = Vec::new();
    let name = type_name(entity.kind);
    let mut unpacked = None;
    // Only a container that scatters its contents unpacks here: a shulker box keeps its
    // contents (and its pending table) in the dropped item, so rolling its table on this
    // discarded copy would only advance the table's random sequence.
    if entity.nbt.contains_key("LootTable") && container_size(name).is_some() {
        let mut nbt = entity.nbt.clone();
        super::container::unpack_nbt(world, pos, name, &mut nbt, None);
        unpacked = Some(nbt);
    }
    let nbt = unpacked.as_ref().unwrap_or(&entity.nbt);
    if let Some(size) = container_size(name) {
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
        // `popOutTheItem`: the song stops and the disc drops, in order with its events.
        crate::block_entity::jukebox::pop_on_removal(world, random, pos, old_state, nbt);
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
            motion_drawn: false,
        });
    }
    let outbox = &mut world.context().events;
    for event in events {
        outbox.push(event);
    }
    // `AbstractFurnaceBlockEntity.preRemoveSideEffects`: after the contents, the experience
    // of `RecipesUsed` at the block centre (S6).
    if matches!(
        name,
        "minecraft:furnace" | "minecraft:smoker" | "minecraft:blast_furnace"
    ) {
        let used = crate::block_entity::furnace::FurnaceLive::decode(nbt).recipes_used;
        crate::block_entity::furnace::pop_recipe_experience(world, centre(pos), &used, false);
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

/// `BeehiveBlock.playerWillDestroy` for a creative player: a hive with bees or honey drops
/// itself with them (its components and honey level) at the block's corner.
pub fn creative_hive_drop(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    state: u16,
    hive: &BlockEntity,
) {
    if !crate::blocks::beehive::is_hive(state) {
        return;
    }
    let honey = plank_data::blocks::property_of(state, "honey_level").unwrap_or("0");
    let empty = crate::block_entity::beehive::BeehiveLive::decode(&hive.nbt).is_empty();
    if empty && honey == "0" {
        return;
    }
    let Some(item) = plank_data::physics::block_of_state(state)
        .and_then(|b| ItemId::from_raw(u32::from(b.item)))
        .filter(|item| !item.is_air())
    else {
        return;
    };
    let mut stack = ItemStack::of(item, 1);
    for (ty, value) in block_entity_components(hive) {
        stack.set(ty, value);
    }
    let mut properties = BlockStateProperties::default();
    properties
        .properties
        .insert("honey_level".to_owned(), honey.to_owned());
    stack.set(
        ComponentType::BLOCK_STATE,
        ComponentValue::BlockState(std::sync::Arc::new(properties)),
    );
    world.context().events.push(WorldEvent::SpawnItem {
        pos: [f64::from(pos.x), f64::from(pos.y), f64::from(pos.z)],
        stack,
        motion: None,
        pickup_delay: DEFAULT_PICKUP_DELAY,
        thrower: None,
        owner: None,
        motion_drawn: false,
    });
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
    // `isEmpty` unpacks a pending loot table first.
    let mut unpacked = None;
    if entity.nbt.contains_key("LootTable") {
        let mut nbt = entity.nbt.clone();
        super::container::unpack_nbt(world, pos, "minecraft:shulker_box", &mut nbt, None);
        unpacked = Some(BlockEntity {
            kind: entity.kind,
            nbt,
        });
    }
    let entity = unpacked.as_ref().unwrap_or(entity);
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
        motion_drawn: false,
    });
    true
}

/// Replaces every [`WorldEvent::DropResources`] in the outbox with the item spawns of its
/// loot (no tool; the breaker entity counts as present), keeping the order of everything else.
///
/// The loot is rolled now, after the block changed, where the game rolls it before: what a
/// table asks about the block below or above (the two-high grass and fern) is answered from
/// the record's [`Neighbours`]. Player breaks do not go through this (they roll with their
/// tool, with the same record).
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
    let mut infested = Vec::new();
    for event in events {
        let WorldEvent::DropResources {
            pos,
            state,
            block_entity,
            breaker,
            around,
        } = event
        else {
            out.push(event);
            continue;
        };
        // `BeehiveBlock.getDrops`: the break of a wither (and the like) lets the bees out.
        if let Some(entity) = breaker
            && let Some(hive) = &block_entity
            && crate::blocks::beehive::is_hive(state)
            && crate::block_entity::beehive::releases_on_drops(world.as_dyn(), entity)
        {
            crate::block_entity::beehive::release_removed(world, pos, state, &hive.nbt, None);
            out.extend(world.context().events.drain());
        }
        let stacks = block_drops(
            world,
            random,
            pos,
            state,
            block_entity.as_ref(),
            around,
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
        // `spawnAfterBreak(level, pos, ItemStack.EMPTY, true)`: after the drops (S6).
        let experience = block_experience(&mut random.level, state, &ItemStack::EMPTY);
        out.extend(experience_event(pos, experience, block_drops_rule));
        infested.push((pos, state));
    }
    let outbox = &mut world.context().events;
    for event in out {
        outbox.push(event);
    }
    // M11c1 SP: an infested block's silverfish (`spawnAfterBreak` with no tool).
    for (pos, state) in infested {
        crate::blocks::infested::spawn_after_break(
            world,
            pos,
            state,
            &ItemStack::EMPTY,
            block_drops_rule,
        );
    }
}

#[cfg(test)]
mod experience_tests {
    //! Block and furnace experience (D16, S6).

    use plank_data::blocks::default_state;
    use plank_items::{ItemId, ItemStack};
    use plank_nbt::{Compound, Tag};
    use plank_types::{BlockPos, Vec3};
    use plank_world::BlockEntity;

    use super::*;
    use crate::loot::tests::tool;
    use crate::world::memory::MemoryWorld;

    fn st(name: &str) -> u16 {
        default_state(name).unwrap()
    }

    /// The queued experience awards: position and amount, in outbox order. Each follows the
    /// item spawns of its break (the application awards it after them).
    fn orbs(world: &MemoryWorld) -> Vec<(Vec3, i32)> {
        let events = world.context_ref().events.events();
        let mut awards = Vec::new();
        for (i, event) in events.iter().enumerate() {
            if let WorldEvent::AwardExperience { pos, amount } = event {
                assert!(
                    !events[i + 1..]
                        .iter()
                        .any(|e| matches!(e, WorldEvent::SpawnItem { .. })),
                    "{events:?}"
                );
                awards.push((*pos, *amount));
            }
        }
        assert!(world.context_ref().entities.is_empty());
        awards
    }

    fn total(world: &MemoryWorld) -> i32 {
        orbs(world).iter().map(|(_, amount)| amount).sum()
    }

    fn items(world: &MemoryWorld) -> Vec<String> {
        world
            .context_ref()
            .events
            .events()
            .iter()
            .filter_map(|e| match e {
                WorldEvent::SpawnItem { stack, .. } => Some(stack.item().name().to_owned()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn ore_xp_before_loot_after_drops() {
        let ore = st("minecraft:diamond_ore");
        let pos = BlockPos::new(6, -60, 6);
        let centre = Vec3::new(6.5, -59.5, 6.5);
        let pickaxe = tool("minecraft:diamond_pickaxe", &[]);
        // A player's break: the amount is the level random's first draw (before the loot),
        // the item goes to the outbox, the award after it.
        for seed in 0..20 {
            let mut world = MemoryWorld::new();
            let mut random = DropRandom::new(seed);
            let expected = 3 + random.level.clone().next_int_bounded(5);
            let breaker = Breaker {
                entity: Some(1),
                tool: &pickaxe,
            };
            let around = Neighbours::at(&world, pos);
            drop_resources(
                &mut world,
                &mut random,
                pos,
                ore,
                None,
                around,
                breaker,
                true,
            );
            assert_eq!(items(&world), ["minecraft:diamond"]);
            assert_eq!(total(&world), expected, "seed {seed}");
            assert!(orbs(&world).iter().all(|(at, _)| *at == centre));
            assert!(world.context_ref().events.entities.is_empty());
        }
        // `setblock … destroy` (no breaker): the drops' positions first, then the amount.
        for seed in 0..20 {
            let mut world = MemoryWorld::new();
            let record = WorldEvent::drop_resources(&mut world, pos, ore, None);
            world.context().events.push(record);
            let mut random = DropRandom::new(seed);
            let mut level = random.level.clone();
            let diamond = ItemStack::of(ItemId::from_name("minecraft:diamond").unwrap(), 1);
            let _ = pop_resource(&mut level, pos, diamond, true);
            let expected = 3 + level.next_int_bounded(5);
            resolve_drop_resources(&mut world, &mut random, true);
            assert_eq!(items(&world), ["minecraft:diamond"]);
            assert_eq!(total(&world), expected, "seed {seed}");
            // S6: 6 is paid as two orbs of 3.
            if expected == 6 {
                assert_eq!(crate::entity::orb::split(orbs(&world)[0].1), [3, 3]);
            }
        }
        // `block_drops` off: neither items nor orbs; a block without a provider: no draw.
        let mut world = MemoryWorld::new();
        let mut random = DropRandom::new(1);
        let breaker = Breaker {
            entity: Some(1),
            tool: &pickaxe,
        };
        let around = Neighbours::at(&world, pos);
        drop_resources(
            &mut world,
            &mut random,
            pos,
            ore,
            None,
            around,
            breaker,
            false,
        );
        assert!(items(&world).is_empty() && orbs(&world).is_empty());
        let mut level = random.level.clone();
        assert_eq!(
            block_experience(&mut random.level, st("minecraft:stone"), &pickaxe),
            0
        );
        assert_eq!(random.level.next_long(), level.next_long());
    }

    #[test]
    fn silk_touch_no_xp() {
        let silk = tool("minecraft:diamond_pickaxe", &[("silk_touch", 1)]);
        let plain = tool("minecraft:diamond_pickaxe", &[("fortune", 3)]);
        let mut random = crate::loot::random::LegacyRandom::new(8);
        for _ in 0..50 {
            assert_eq!(
                block_experience(&mut random, st("minecraft:diamond_ore"), &silk),
                0
            );
            let coal = block_experience(&mut random, st("minecraft:coal_ore"), &plain);
            assert!((0..=2).contains(&coal));
            let redstone =
                block_experience(&mut random, st("minecraft:redstone_ore"), &ItemStack::EMPTY);
            assert!((1..=5).contains(&redstone));
            // Spawners ignore the tool's enchantments.
            let spawner = block_experience(&mut random, st("minecraft:spawner"), &silk);
            assert!((15..=43).contains(&spawner));
            // The sculk family drops its vanilla experience (M11c2 SC).
            assert_eq!(
                block_experience(&mut random, st("minecraft:sculk_catalyst"), &plain),
                5
            );
            assert_eq!(
                block_experience(&mut random, st("minecraft:sculk"), &plain),
                1
            );
            assert_eq!(
                block_experience(&mut random, st("minecraft:sculk_sensor"), &silk),
                0
            );
        }
        // A silk-touch break pops the ore itself and no orb.
        let mut world = MemoryWorld::new();
        let mut random = DropRandom::new(3);
        let breaker = Breaker {
            entity: Some(1),
            tool: &silk,
        };
        let ore = st("minecraft:diamond_ore");
        let around = Neighbours::at(&world, BlockPos::new(0, 0, 0));
        drop_resources(
            &mut world,
            &mut random,
            BlockPos::new(0, 0, 0),
            ore,
            None,
            around,
            breaker,
            true,
        );
        assert_eq!(items(&world), ["minecraft:diamond_ore"]);
        assert!(orbs(&world).is_empty());
    }

    #[test]
    fn furnace_break_pays() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let pos = BlockPos::new(2, -60, 2);
        let kind = plank_items::registry::id_of("minecraft:block_entity_type", "minecraft:furnace")
            .unwrap();
        let mut entity = BlockEntity::new_at(kind, pos.x, pos.y, pos.z).unwrap();
        let mut used = Compound::new();
        used.insert("minecraft:iron_ingot_from_smelting_raw_iron", Tag::Int(10));
        entity.nbt.insert("RecipesUsed", Tag::Compound(used));
        let ingots = ItemStack::of(ItemId::from_name("minecraft:iron_ingot").unwrap(), 3);
        let slot = ingots.to_nbt().unwrap().with("Slot", 2_i8);
        entity
            .nbt
            .insert("Items", Tag::List(vec![Tag::Compound(slot)]));
        let mut world = MemoryWorld::new();
        let state = st("minecraft:furnace");
        let mut random = crate::loot::random::LegacyRandom::new(4);
        pre_remove_side_effects(&mut world, &mut random, pos, state, &entity);
        // S6: the contents, then one orb of 7 (10 × 0.7) at the block centre, awarded after.
        assert_eq!(items(&world), ["minecraft:iron_ingot"]);
        assert_eq!(orbs(&world), [(Vec3::new(2.5, -59.5, 2.5), 7)]);
        assert!(world.context_ref().events.entities.is_empty());
        // A furnace that cooked nothing pays nothing.
        let mut world = MemoryWorld::new();
        let empty = BlockEntity::new_at(kind, pos.x, pos.y, pos.z).unwrap();
        pre_remove_side_effects(&mut world, &mut random, pos, state, &empty);
        assert!(orbs(&world).is_empty());
    }
}
