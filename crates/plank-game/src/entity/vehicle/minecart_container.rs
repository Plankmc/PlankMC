//! Container minecarts (M11d MH): the chest and hopper carts' saved container, the menu
//! they open, the loot fill and the slowdown a loaded container has.
//!
//! `AbstractMinecartContainer` is a container entity: its `Items` (or `LootTable` and
//! `LootTableSeed`) live in the vehicle record, and the app lends them to a menu through
//! [`crate::container::Target::Entity`]. The chest cart has 27 slots and the hopper 5. Using
//! one opens its menu for any player, sneaking or not ([`interact`]): a spectator is refused
//! while a loot table is pending, and a pending table is otherwise filled on the first open
//! ([`unpack_loot`]; the chest tables are not embedded yet, a known difference).
//!
//! The saved container is decoded into [`ContainerContents`] by [`contents`] and written back
//! by [`store_contents`]. [`apply_natural_slowdown`] is the cart's override: a factor of
//! 0.98, plus the container's emptiness when no loot is pending, times 0.95 in water.

use plank_items::ItemSlot;
use plank_nbt::Compound;
use plank_types::{BlockPos, TextComponent, Vec3};

use crate::container::block_entity::{ContainerContents, ITEMS};
use crate::container::{ContainerKind, MenuKind, OpenRequest, Opener, Target, UseBlock};
use crate::enchant::condition::EntityFacts;
use crate::entity::EntityKind;
use crate::entity::vehicle::record::{MinecartData, MinecartKind, VehicleData};
use crate::loot::eval::{EntityRoll, LootContext, generate, generate_entity};
use crate::loot::random::{LegacyRandom, RandomSequences, RandomSource};
use crate::menu::Storage;
use crate::world::BlockWorld;

/// `AbstractMinecartContainer.applyNaturalSlowdown`'s base factor.
pub const SLOWDOWN: f32 = 0.98;
/// The emptiness factor per missing comparator signal (`0.001`).
pub const EMPTINESS_FACTOR: f32 = 0.001;
/// The water factor on top (`0.95`).
pub const WATER_FACTOR: f32 = 0.95;

/// The minecart data of the cart.
fn data(world: &dyn BlockWorld, id: i32) -> Option<&MinecartData> {
    match &world.context_ref().entities.get(id)?.kind {
        EntityKind::Vehicle(vehicle) => vehicle.minecart(),
        _ => None,
    }
}

fn data_mut(world: &mut dyn BlockWorld, id: i32) -> Option<&mut MinecartData> {
    match &mut world.context().entities.get_mut(id)?.kind {
        EntityKind::Vehicle(vehicle) => match &mut vehicle.data {
            VehicleData::Minecart(data) => Some(data),
            VehicleData::Boat(_) => None,
        },
        _ => None,
    }
}

/// The kind of the cart, for a minecart.
pub fn kind(world: &dyn BlockWorld, id: i32) -> Option<MinecartKind> {
    match &world.context_ref().entities.get(id)?.kind {
        EntityKind::Vehicle(vehicle) => match vehicle.kind {
            crate::entity::vehicle::VehicleKind::Minecart(kind) => Some(kind),
            crate::entity::vehicle::VehicleKind::Boat { .. } => None,
        },
        _ => None,
    }
}

/// The number of slots of the cart's container (27 chest, 5 hopper).
pub fn container_size(world: &dyn BlockWorld, id: i32) -> Option<usize> {
    data(world, id)?.container.as_ref()?;
    kind(world, id)?.container_size()
}

/// Whether the cart's loot table is still pending.
pub fn loot_pending(world: &dyn BlockWorld, id: i32) -> bool {
    data(world, id)
        .and_then(|data| data.container.as_ref())
        .is_some_and(|container| container.loot_table.is_some())
}

/// The cart's container decoded into slots with its size; `None` when it has none or waits
/// for its loot table (vanilla's `getItem` unpacks first; the tables are not embedded yet).
pub fn contents(world: &dyn BlockWorld, id: i32) -> Option<(usize, ContainerContents)> {
    let container = data(world, id)?.container.as_ref()?;
    let size = kind(world, id)?.container_size()?;
    if container.loot_table.is_some() {
        return None;
    }
    Some((size, decode(container, size)))
}

/// The container decoded, a pending loot table and all (`Items` kept as loaded).
fn decode(container: &crate::entity::vehicle::ContainerData, size: usize) -> ContainerContents {
    let mut nbt = Compound::new();
    if let Some(items) = &container.items {
        nbt.insert(ITEMS, items.clone());
    }
    ContainerContents::decode(&nbt, size).0
}

/// Writes `contents` back into the cart's saved container (`Items`, the empty list kept).
pub fn store_contents(world: &mut dyn BlockWorld, id: i32, contents: &ContainerContents) {
    let items = crate::container::block_entity::items_tag(contents.slots(), false)
        .ok()
        .flatten();
    if let Some(data) = data_mut(world, id)
        && let Some(container) = &mut data.container
    {
        container.items = items;
    }
}

/// The comparator signal of the cart's container (`getRedstoneSignalFromContainer`), 0 while
/// its loot table is pending (the detector's rule) or without a container.
pub fn analog_output(world: &dyn BlockWorld, id: i32) -> i32 {
    if loot_pending(world, id) {
        return 0;
    }
    let Some((_, contents)) = contents(world, id) else {
        return 0;
    };
    crate::redstone::analog::fill_signal(contents.slots())
}

/// `AbstractMinecartContainer.applyNaturalSlowdown`: the container's own factor, with no
/// rider factor on top.
pub fn apply_natural_slowdown(world: &dyn BlockWorld, id: i32, movement: Vec3) -> Vec3 {
    let mut keep = SLOWDOWN;
    if !loot_pending(world, id) {
        #[allow(clippy::cast_precision_loss, reason = "the signal is 0..15")]
        let emptiness = (15 - analog_output(world, id)) as f32;
        keep += emptiness * EMPTINESS_FACTOR;
    }
    if super::minecart::in_water(world, id) {
        keep *= WATER_FACTOR;
    }
    let keep = f64::from(keep);
    Vec3::new(movement.x * keep, movement.y * 0.0, movement.z * keep)
}

/// The display name of the cart's menu (`Container.getName`): its custom name, else the
/// default title of the container kind.
pub fn title(world: &dyn BlockWorld, id: i32) -> TextComponent {
    let custom = world
        .context_ref()
        .entities
        .get(id)
        .and_then(|entity| entity.base.custom_name.as_ref())
        .and_then(|tag| {
            plank_items::components::text::decode_component(&plank_items::ops::NbtOps, tag, 0).ok()
        });
    custom.unwrap_or_else(|| {
        TextComponent::translatable(
            match kind(world, id) {
                Some(MinecartKind::Hopper) => "container.hopper",
                _ => "container.chest",
            },
            Vec::new(),
        )
    })
}

/// `MinecartChest.interact` / `MinecartHopper.interact` (`interactWithContainerVehicle`):
/// the menu request of a container cart, or `Consumed` for a spectator while the loot table
/// is pending (vanilla's `createMenu` returns null, and `openMenu` does nothing).
pub fn interact(world: &dyn BlockWorld, id: i32, opener: &Opener<'_>) -> UseBlock {
    let Some(kind) = kind(world, id).filter(|kind| kind.container_size().is_some()) else {
        return UseBlock::Pass;
    };
    if loot_pending(world, id) && opener.spectator {
        return UseBlock::Consumed;
    }
    let (container_kind, menu) = match kind {
        MinecartKind::Hopper => (ContainerKind::Hopper, MenuKind::Hopper),
        _ => (ContainerKind::Chest, MenuKind::Generic9x3),
    };
    UseBlock::Open(OpenRequest {
        kind: container_kind,
        target: Target::Entity { id },
        menu,
        title: title(world, id),
    })
}

/// `unpackChestVehicleLootTable(player)`: clears the pending table and fills the cart's
/// container from it (with the player as `THIS_ENTITY` when one opens it). The chest tables
/// are not embedded in Plank yet, so an unknown table fills nothing (M7 D23's known
/// difference); the keys are cleared like vanilla's. Returns whether a table was pending.
pub fn unpack_loot(world: &mut dyn BlockWorld, id: i32, player: Option<i32>) -> bool {
    let Some((table_id, seed)) = data(world, id)
        .and_then(|data| data.container.as_ref())
        .and_then(|container| {
            container
                .loot_table
                .clone()
                .map(|table| (table, container.loot_table_seed))
        })
    else {
        return false;
    };
    let Some(size) = kind(world, id).and_then(MinecartKind::container_size) else {
        return false;
    };
    let mut contents = data(world, id)
        .and_then(|data| data.container.as_ref())
        .map_or_else(
            || ContainerContents::empty(size),
            |container| decode(container, size),
        );
    if let Some(data) = data_mut(world, id)
        && let Some(container) = &mut data.container
    {
        container.loot_table = None;
    }
    let pos = world
        .context_ref()
        .entities
        .get(id)
        .map_or(Vec3::ZERO, |entity| entity.base.pos);
    #[allow(clippy::cast_possible_truncation, reason = "Mth.floor of a coordinate")]
    let origin = BlockPos::new(
        pos.x.floor() as i32,
        pos.y.floor() as i32,
        pos.z.floor() as i32,
    );
    let this = player.map(|player| EntityFacts::of_ref(crate::entity::EntityRef::Player(player)));
    let Some(table) = crate::loot::entity::entity_table(&table_id) else {
        store_contents(world, id, &contents);
        return true;
    };
    let mut slots = contents.slots().to_vec();
    let mut run = |world: &dyn BlockWorld, random: &mut dyn RandomSource| {
        let ctx = LootContext {
            world,
            pos: origin,
            state: 0,
            block_entity: None,
            tool: None,
            entity_present: this.is_some(),
            luck: 0.0,
        };
        let mut items = match &this {
            Some(facts) => generate_entity(
                table,
                &ctx,
                &EntityRoll {
                    this: facts,
                    attacker: None,
                    direct_attacker: None,
                    source: None,
                    killed_by_player: false,
                },
                random,
            ),
            None => generate(table, &ctx, random),
        };
        fill_slots(&mut items, &mut slots, random);
    };
    if seed != 0 {
        let mut random = LegacyRandom::new(seed);
        run(world, &mut random);
    } else if let Some(sequence) = table.random_sequence.clone() {
        let mut sequences =
            std::mem::replace(&mut world.context().loot_sequences, RandomSequences::new(0));
        let mut random = sequences.get(&sequence).clone();
        run(world, &mut random);
        *sequences.get(&sequence) = random;
        world.context().loot_sequences = sequences;
    } else {
        let mut random = world.context().random.clone();
        run(world, &mut random);
        world.context().random = random;
    }
    for (index, slot) in slots.into_iter().enumerate() {
        contents.set(index, slot);
    }
    store_contents(world, id, &contents);
    true
}

/// `LootTable.fill`'s slot spread: the empty slots shuffled, the items shuffled and split
/// while free slots remain, then the slots popped from the end.
fn fill_slots(
    items: &mut Vec<plank_items::ItemStack>,
    slots: &mut [ItemSlot],
    random: &mut dyn RandomSource,
) {
    let mut available: Vec<usize> = (0..slots.len())
        .filter(|&index| slots[index].is_empty())
        .collect();
    shuffle(&mut available, random);
    shuffle_and_split(items, available.len(), random);
    for stack in items.drain(..) {
        let Some(index) = available.pop() else {
            return;
        };
        if !stack.is_empty() {
            slots[index] = ItemSlot::from_stack(stack);
        }
    }
}

/// `Util.shuffle`: the Fisher-Yates pass from the end.
fn shuffle<T>(list: &mut [T], random: &mut dyn RandomSource) {
    for index in (1..list.len()).rev() {
        let bound = i32::try_from(index + 1).unwrap_or(i32::MAX);
        let other = usize::try_from(random.next_int_bounded(bound)).unwrap_or(0);
        list.swap(index, other);
    }
}

/// `LootTable.shuffleAndSplitItems`: stacks above one are split while free slots remain.
/// The re-add booleans draw `nextInt(2)` (the trait has no `nextBoolean`; a known
/// difference that no embedded table exercises yet).
fn shuffle_and_split(
    items: &mut Vec<plank_items::ItemStack>,
    available: usize,
    random: &mut dyn RandomSource,
) {
    let (mut result, mut splittable): (Vec<_>, Vec<_>) = (Vec::new(), Vec::new());
    for stack in items.drain(..) {
        if stack.is_empty() {
            continue;
        }
        if stack.count() > 1 {
            splittable.push(stack);
        } else {
            result.push(stack);
        }
    }
    loop {
        let free = available.saturating_sub(result.len() + splittable.len());
        if free == 0 || splittable.is_empty() {
            break;
        }
        let bound = i32::try_from(splittable.len()).unwrap_or(i32::MAX);
        let pick = usize::try_from(random.next_int_bounded(bound)).unwrap_or(0);
        let mut stack = splittable.swap_remove(pick);
        let half = stack.count() / 2;
        let bound = half.max(1);
        let remove = random.next_int_bounded(bound) + 1;
        let copy = stack.split(remove);
        if stack.count() > 1 && random.next_int_bounded(2) == 0 {
            splittable.push(stack);
        } else {
            result.push(stack);
        }
        if copy.count() > 1 && random.next_int_bounded(2) == 0 {
            splittable.push(copy);
        } else {
            result.push(copy);
        }
    }
    result.append(&mut splittable);
    shuffle(&mut result, random);
    items.append(&mut result);
}

#[cfg(test)]
mod tests {
    use plank_items::{ItemId, ItemStack};
    use plank_types::{BlockPos, Vec3};

    use super::*;
    use crate::entity::vehicle::minecart::spawn;
    use crate::world::memory::MemoryWorld;

    fn cart(world: &mut MemoryWorld, kind: MinecartKind) -> i32 {
        spawn(world, kind, Vec3::new(0.5, 64.0, 0.5), Vec3::ZERO).expect("a cart")
    }

    fn stack(name: &str, count: i32) -> ItemStack {
        ItemStack::of(ItemId::from_name(name).unwrap(), count)
    }

    fn opener(spectator: bool) -> Opener<'static> {
        let empty: &'static ItemStack = Box::leak(Box::new(ItemStack::EMPTY));
        Opener {
            spectator,
            main_hand: empty,
            shulker_closed: &|_| true,
        }
    }

    #[test]
    fn contents_round_trip_and_drive_the_comparator() {
        let mut world = MemoryWorld::new();
        let id = cart(&mut world, MinecartKind::Chest);
        let (size, mut slots) = contents(&world, id).expect("the chest container");
        assert_eq!(size, 27);
        assert!(slots.is_empty());
        slots.set(0, ItemSlot::from_stack(stack("minecraft:stone", 64)));
        store_contents(&mut world, id, &slots);
        let (_, back) = contents(&world, id).expect("the stored chest");
        assert_eq!(
            back.slots()[0],
            ItemSlot::from_stack(stack("minecraft:stone", 64))
        );
        // One full stack of 27 slots: 1 + floor(14 / 27).
        assert_eq!(analog_output(&world, id), 1);
        // The container slowdown: 0.98 + (15 - 1) * 0.001, y zeroed.
        let slowed = apply_natural_slowdown(&world, id, Vec3::new(1.0, 2.0, 1.0));
        assert!((slowed.x - 0.994).abs() < 1e-6, "{slowed:?}");
        assert_eq!(slowed.y, 0.0);
        assert!((slowed.z - 0.994).abs() < 1e-6);
    }

    #[test]
    fn water_scales_the_container_slowdown() {
        let mut world = MemoryWorld::new();
        let id = cart(&mut world, MinecartKind::Hopper);
        let water = plank_data::blocks::default_state("minecraft:water").expect("water");
        world.put(BlockPos::new(0, 64, 0), water);
        let slowed = apply_natural_slowdown(&world, id, Vec3::new(1.0, 0.0, 0.0));
        // Empty hopper: 0.98 + 15 * 0.001 = 0.995, times 0.95 in water.
        let expected = f64::from(0.995_f32 * 0.95_f32);
        assert!((slowed.x - expected).abs() < 1e-9, "{slowed:?}");
    }

    #[test]
    fn interact_opens_the_menu_with_the_cart_title() {
        let mut world = MemoryWorld::new();
        let chest = cart(&mut world, MinecartKind::Chest);
        let request = match interact(&world, chest, &opener(false)) {
            UseBlock::Open(request) => request,
            other => panic!("not opened: {other:?}"),
        };
        assert_eq!(request.target, Target::Entity { id: chest });
        assert_eq!(request.menu, MenuKind::Generic9x3);
        assert_eq!(
            request.title,
            TextComponent::translatable("container.chest", Vec::new())
        );
        let hopper = cart(&mut world, MinecartKind::Hopper);
        let request = match interact(&world, hopper, &opener(false)) {
            UseBlock::Open(request) => request,
            other => panic!("not opened: {other:?}"),
        };
        assert_eq!(request.menu, MenuKind::Hopper);
        assert_eq!(
            request.title,
            TextComponent::translatable("container.hopper", Vec::new())
        );
        // A custom name wins.
        if let Some(entity) = world.context().entities.get_mut(hopper) {
            entity.base.custom_name = Some(plank_nbt::Tag::String("Hoards".into()));
        }
        let request = match interact(&world, hopper, &opener(false)) {
            UseBlock::Open(request) => request,
            other => panic!("not opened: {other:?}"),
        };
        assert_eq!(request.title, TextComponent::text("Hoards"));
    }

    #[test]
    fn a_spectator_is_refused_while_the_loot_table_is_pending() {
        let mut world = MemoryWorld::new();
        let id = cart(&mut world, MinecartKind::Chest);
        if let Some(data) = data_mut(&mut world, id)
            && let Some(container) = &mut data.container
        {
            container.loot_table = Some("minecraft:chests/simple_dungeon".to_owned());
        }
        assert!(loot_pending(&world, id));
        assert_eq!(interact(&world, id, &opener(true)), UseBlock::Consumed);
        assert!(matches!(
            interact(&world, id, &opener(false)),
            UseBlock::Open(_)
        ));
        // The contents are not lent while the table is pending.
        assert!(contents(&world, id).is_none());
    }
}
