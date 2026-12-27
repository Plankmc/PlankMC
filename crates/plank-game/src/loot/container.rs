//! Container loot: `RandomizableContainer.unpackLootTable` and `LootTable.fill`.
//!
//! A container block entity (chest, trapped chest, copper chest, barrel, shulker box,
//! dispenser, dropper, hopper, crafter, decorated pot) or container entity (chest and hopper
//! minecart, chest boat) with a `LootTable` is filled the first time it is unpacked. Vanilla
//! unpacks it when a player opens it (with the player's luck), and with no player on every
//! other access: `isEmpty`, `getItem`, `removeItem`, `setItem`, a dispenser's random slot, a
//! hopper or a comparator reading it, and the contents dropped when it is removed.
//!
//! The roll is vanilla's: the table's random is a fresh `LegacyRandom` for a non-zero
//! `LootTableSeed`, else the table's own sequence of the level (the level random for a table
//! without one); the table gives its stacks, then the same random shuffles the empty slots and
//! splits the stacks over them ([`fill_slots`]). The `LootTable` key goes away before the roll
//! and `LootTableSeed` with it (vanilla saves the seed only next to a table).
//!
//! Paper's lootable refresh (`lootables.auto-replenish`, off by default) is not modelled: with
//! its default configuration a container fills once and forgets its table, as in vanilla.
//!
//! Plank unpacks block entities at the access points that matter: [`crate::block_entity::ensure`]
//! (every hopper, dropper, dispenser, comparator and container menu reads the live container
//! through it) unpacks a pending table with no player; the application unpacks with the
//! player just before a menu opens ([`unpack_block_entity`]); and
//! [`crate::loot::drops::pre_remove_side_effects`] unpacks a removed container before its
//! contents scatter.

use plank_data::registry::full_name;
use plank_items::{ItemSlot, ItemStack};
use plank_nbt::{Compound, Tag};
use plank_types::BlockPos;

use super::entity::entity_table;
use super::eval::{LootContext, generate};
use super::random::{LegacyRandom, RandomSource};
use super::table::LootTable;
use crate::container::block_entity::items_tag;
use crate::entity::EntityKind;
use crate::entity::vehicle::VehicleKind;
use crate::entity::vehicle::record::VehicleData;
use crate::world::BlockWorld;

/// The NBT key of a pending table.
pub const LOOT_TABLE: &str = "LootTable";
/// The NBT key of the seed of a pending table.
pub const LOOT_TABLE_SEED: &str = "LootTableSeed";

/// The player that unpacks a table (`THIS_ENTITY` and the luck of the context).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Looter {
    /// The player's entity id (the advancement trigger's recipient).
    pub entity: i32,
    /// `Player.getLuck()`.
    pub luck: f32,
}

/// How a randomizable block entity type stores its slots.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Storage {
    /// An `Items` list of `size` slots.
    Items(usize),
    /// A decorated pot's single `item`.
    Pot,
}

/// The storage of a block entity type that implements `RandomizableContainer`.
fn storage_of(name: &str) -> Option<Storage> {
    Some(match name {
        "minecraft:chest"
        | "minecraft:trapped_chest"
        | "minecraft:copper_chest"
        | "minecraft:barrel"
        | "minecraft:shulker_box" => Storage::Items(27),
        "minecraft:dispenser" | "minecraft:dropper" | "minecraft:crafter" => Storage::Items(9),
        "minecraft:hopper" => Storage::Items(5),
        "minecraft:decorated_pot" => Storage::Pot,
        _ => return None,
    })
}

/// Whether the block entity type `name` is a `RandomizableContainer`.
pub fn is_randomizable(name: &str) -> bool {
    storage_of(name).is_some()
}

/// `Util.shuffle`: the Fisher-Yates pass from the end, one `nextInt(i)` per position.
pub fn shuffle<T>(list: &mut [T], random: &mut dyn RandomSource) {
    let mut i = list.len();
    while i > 1 {
        let target = usize::try_from(random.next_int_bounded(i32::try_from(i).unwrap_or(i32::MAX)))
            .unwrap_or(0);
        list.swap(i - 1, target);
        i -= 1;
    }
}

/// `LootTable.shuffleAndSplitItems`: empty stacks are dropped, stacks of more than one item
/// are split in two (at a random point, the halves possibly split again) while there are more
/// free slots than stacks, then everything is shuffled.
pub fn shuffle_and_split(
    result: &mut Vec<ItemStack>,
    available_slots: usize,
    random: &mut dyn RandomSource,
) {
    result.retain(|stack| !stack.is_empty());
    // Piles of several items leave the list, both sides keeping their order.
    let mut piles: Vec<ItemStack> = result.extract_if(.., |stack| stack.count() > 1).collect();
    while !piles.is_empty() && result.len() + piles.len() < available_slots {
        let last = i32::try_from(piles.len() - 1).unwrap_or(i32::MAX);
        let picked = usize::try_from(random.next_int_in_range(0, last)).unwrap_or(0);
        let mut rest = piles.remove(picked);
        let amount = random.next_int_in_range(1, rest.count() / 2);
        let part = rest.split(amount);
        // Draw order: the remainder's coin before the part's; single items draw none.
        for half in [rest, part] {
            if half.count() > 1 && random.next_boolean() {
                piles.push(half);
            } else {
                result.push(half);
            }
        }
    }
    result.append(&mut piles);
    shuffle(result, random);
}

/// The tail of `LootTable.fill`: the free slots are shuffled, `items` are shuffled and split
/// over them ([`shuffle_and_split`]) and placed from the last free slot of the shuffled list
/// backwards. Slots that hold something (a locked stack included) are left alone.
pub fn fill_slots(items: Vec<ItemStack>, slots: &mut [ItemSlot], random: &mut dyn RandomSource) {
    let mut available: Vec<usize> = (0..slots.len()).filter(|&i| slots[i].is_empty()).collect();
    shuffle(&mut available, random);
    let mut items = items;
    shuffle_and_split(&mut items, available.len(), random);
    for stack in items {
        let Some(slot) = available.pop() else {
            // "Tried to over-fill a container".
            return;
        };
        slots[slot] = if stack.is_empty() {
            ItemSlot::Empty
        } else {
            ItemSlot::from_stack(stack)
        };
    }
}

/// Runs `f` with the random a table draws from: a fresh [`LegacyRandom`] for a non-zero
/// `seed`, else the table's sequence of the level (the level random without one); the state
/// the draws leave is kept.
fn with_random<R>(
    world: &mut dyn BlockWorld,
    table: &LootTable,
    seed: i64,
    f: impl FnOnce(&dyn BlockWorld, &mut dyn RandomSource) -> R,
) -> R {
    if seed != 0 {
        let mut random = LegacyRandom::new(seed);
        return f(&*world, &mut random);
    }
    if let Some(sequence) = &table.random_sequence {
        super::with_sequence(world, sequence, |world, random| f(world, random))
    } else {
        let mut random = world.context().random.clone();
        let out = f(&*world, &mut random);
        world.context().random = random;
        out
    }
}

/// `LootTable.fill(container, params, seed)` for the table `table_id` (an unknown table is
/// vanilla's empty table and fills nothing): the table's stacks go into the empty slots of
/// `slots`. The origin is `ORIGIN` (the container's centre); a `looter` adds `THIS_ENTITY` and
/// the luck.
pub fn fill(
    world: &mut dyn BlockWorld,
    table_id: &str,
    seed: i64,
    origin: BlockPos,
    looter: Option<Looter>,
    slots: &mut [ItemSlot],
) {
    let Some(table) = entity_table(table_id) else {
        return;
    };
    with_random(world, table, seed, |world, random| {
        let ctx = LootContext {
            world,
            pos: origin,
            state: 0,
            block_entity: None,
            tool: None,
            entity_present: looter.is_some(),
            luck: looter.map_or(0.0, |l| l.luck),
            maps: world.exploration_maps(),
            around: None,
        };
        let items = generate(table, &ctx, random);
        fill_slots(items, slots, random);
    });
}

/// `CriteriaTriggers.GENERATE_LOOT` for a player's unpacking.
fn award(world: &mut dyn BlockWorld, looter: Option<Looter>, table: &str) {
    if let Some(looter) = looter {
        world.context().award.trigger_loot(looter.entity, table);
    }
}

/// Unpacks the table of a block entity's `nbt` (type `name`) at `pos`: the keys go away, the
/// table's loot fills the empty slots of its `Items` (or a decorated pot's `item`). Returns
/// whether a table was pending.
pub fn unpack_nbt(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    name: &str,
    nbt: &mut Compound,
    looter: Option<Looter>,
) -> bool {
    let Some(storage) = storage_of(name) else {
        return false;
    };
    let Some(table) = nbt
        .string(LOOT_TABLE)
        .map(|name| full_name(name).into_owned())
    else {
        return false;
    };
    let seed = nbt.long(LOOT_TABLE_SEED).unwrap_or(0);
    award(world, looter, &table);
    nbt.remove(LOOT_TABLE);
    nbt.remove(LOOT_TABLE_SEED);
    match storage {
        Storage::Items(size) => {
            let mut slots = match nbt.list("Items") {
                Some(list) => plank_items::slot::decode_slot_list(list, size).0,
                None => vec![ItemSlot::Empty; size],
            };
            fill(world, &table, seed, pos, looter, &mut slots);
            let omit_when_empty = name == "minecraft:shulker_box";
            match items_tag(&slots, omit_when_empty) {
                Ok(Some(tag)) => {
                    nbt.insert("Items", tag);
                }
                _ => {
                    nbt.remove("Items");
                }
            }
        }
        Storage::Pot => {
            let mut slots = vec![
                nbt.compound("item")
                    .map_or(ItemSlot::Empty, ItemSlot::from_nbt),
            ];
            fill(world, &table, seed, pos, looter, &mut slots);
            match slots[0].to_nbt() {
                Ok(Some(item)) => {
                    nbt.insert("item", Tag::Compound(item));
                }
                _ => {
                    nbt.remove("item");
                }
            }
        }
    }
    true
}

/// Unpacks the table of the block entity at `pos`, if it has one (see the module
/// documentation). A container's NBT changes through the mutator that drops its live
/// entry, so the next [`crate::block_entity::ensure`] decodes the filled contents; a
/// decorated pot, which has no live entry, changes without its chunk becoming unsaved.
/// Returns whether a table was unpacked.
pub fn unpack_block_entity(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    looter: Option<Looter>,
) -> bool {
    let Some(entity) = world.block_entity(pos) else {
        return false;
    };
    if !entity.nbt.contains_key(LOOT_TABLE) {
        return false;
    }
    let name = plank_items::registry::entry_of("minecraft:block_entity_type", entity.kind)
        .unwrap_or_default();
    if !is_randomizable(name) {
        return false;
    }
    let mut nbt = entity.nbt.clone();
    if !unpack_nbt(world, pos, name, &mut nbt, looter) {
        return false;
    }
    // A decorated pot's unpack calls no `setChanged` (`ContainerSingleItem.setItem` only sets
    // the item, where a chest's `setItem` marks it): the chunk stays as saved until something
    // else changes it.
    let entity = if name == "minecraft:decorated_pot" {
        world.block_entity_quiet_mut(pos)
    } else {
        world.block_entity_mut(pos)
    };
    if let Some(entity) = entity {
        entity.nbt = nbt;
    }
    true
}

/// The saved container of a vehicle with its size and origin, cloned.
fn vehicle_container(
    world: &dyn BlockWorld,
    id: i32,
) -> Option<(crate::entity::vehicle::ContainerData, usize, BlockPos)> {
    let entity = world.context_ref().entities.get(id)?;
    let EntityKind::Vehicle(vehicle) = &entity.kind else {
        return None;
    };
    let (container, size) = match (&vehicle.kind, &vehicle.data) {
        (VehicleKind::Minecart(kind), VehicleData::Minecart(data)) => {
            (data.container.clone()?, kind.container_size()?)
        }
        (_, VehicleData::Boat(data)) => (data.container.clone()?, 27),
        _ => return None,
    };
    Some((container, size, entity.base.block_pos()))
}

/// Unpacks the table of a container entity (`unpackChestVehicleLootTable`): the origin is the
/// entity's position. Returns whether a table was unpacked.
pub fn unpack_vehicle(world: &mut dyn BlockWorld, id: i32, looter: Option<Looter>) -> bool {
    let Some((mut container, size, origin)) = vehicle_container(world, id) else {
        return false;
    };
    let Some(table) = container.loot_table.take() else {
        return false;
    };
    let seed = container.loot_table_seed;
    award(world, looter, &table);
    let mut slots = container.slots(size);
    fill(world, &table, seed, origin, looter, &mut slots);
    container.set_slots(&slots);
    if let Some(entity) = world.context().entities.get_mut(id)
        && let EntityKind::Vehicle(vehicle) = &mut entity.kind
    {
        match &mut vehicle.data {
            VehicleData::Minecart(data) => data.container = Some(container),
            VehicleData::Boat(data) => data.container = Some(container),
        }
    }
    true
}

#[cfg(test)]
mod tests;
