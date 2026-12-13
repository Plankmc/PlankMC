//! Container minecarts (M11d MH): the chest and hopper carts' saved container, the menu
//! they open and the slowdown a loaded container has.
//!
//! `AbstractMinecartContainer` is a container entity: its `Items` (or `LootTable` and
//! `LootTableSeed`) live in the vehicle record, and the app lends them to a menu through
//! [`crate::container::Target::Entity`]. The chest cart has 27 slots and the hopper 5. Using
//! one opens its menu for any player, sneaking or not ([`interact`]); a pending loot table is
//! rolled when the menu opens ([`crate::loot::container::unpack_vehicle`]).
//!
//! The saved container is decoded into [`ContainerContents`] by [`contents`] and written back
//! by [`store_contents`]. [`apply_natural_slowdown`] is the cart's override: a factor of
//! 0.98, plus the container's emptiness when no loot is pending, times 0.95 in water.

use plank_nbt::Compound;
use plank_types::{TextComponent, Vec3};

use crate::container::block_entity::{ContainerContents, ITEMS};
use crate::container::{ContainerKind, MenuKind, OpenRequest, Opener, Target, UseBlock};
use crate::entity::EntityKind;
use crate::entity::vehicle::record::{MinecartData, MinecartKind, VehicleData};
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

/// The cart's container decoded into slots with its size; `None` when it has none or still
/// waits for its loot table (vanilla's `getItem` unpacks first: callers with a mutable world
/// run [`crate::loot::container::unpack_vehicle`] before).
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
/// the menu request of a container cart. A pending loot table is rolled by the opening; a
/// spectator is told it cannot open one.
pub fn interact(world: &dyn BlockWorld, id: i32, opener: &Opener<'_>) -> UseBlock {
    let Some(kind) = kind(world, id).filter(|kind| kind.container_size().is_some()) else {
        return UseBlock::Pass;
    };
    // A spectator cannot open a cart with a pending table; anyone else opens it and the
    // application rolls it with the player first.
    if loot_pending(world, id) && opener.spectator {
        return UseBlock::SpectatorCantOpen;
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

#[cfg(test)]
mod tests {
    use plank_items::{ItemId, ItemSlot, ItemStack};
    use plank_types::{BlockPos, Vec3};

    use super::*;
    use crate::entity::vehicle::minecart::spawn;
    use crate::menu::Storage;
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
    fn a_pending_loot_table_opens_for_players_and_is_rolled_by_the_opening() {
        let mut world = MemoryWorld::new();
        let id = cart(&mut world, MinecartKind::Chest);
        if let Some(data) = data_mut(&mut world, id)
            && let Some(container) = &mut data.container
        {
            container.loot_table = Some("minecraft:chests/simple_dungeon".to_owned());
        }
        assert!(loot_pending(&world, id));
        assert_eq!(
            interact(&world, id, &opener(true)),
            UseBlock::SpectatorCantOpen
        );
        // Anyone else opens it; the application unpacks the table with the player first.
        assert!(matches!(
            interact(&world, id, &opener(false)),
            UseBlock::Open(_)
        ));
        // The contents are not lent while the table is pending.
        assert!(loot_pending(&world, id));
        assert!(contents(&world, id).is_none());
        assert!(crate::loot::container::unpack_vehicle(&mut world, id, None));
        assert!(!loot_pending(&world, id));
        let (_, slots) = contents(&world, id).expect("the unpacked container");
        assert!(slots.slots().iter().filter(|s| !s.is_empty()).count() >= 5);
    }
}
