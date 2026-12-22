//! Hopper minecart tests (M11d MH): the item-entity suction, the container above, the
//! enabled flag from the activator and the contents drop.

use plank_items::{ItemId, ItemStack};
use plank_types::{BlockPos, Vec3};

use super::*;
use crate::entity::vehicle::minecart;
use crate::entity::vehicle::record::MinecartKind;
use crate::menu::Storage;
use crate::world::BlockWorld;
use crate::world::memory::MemoryWorld;

fn cart(world: &mut MemoryWorld, pos: Vec3) -> i32 {
    minecart::spawn(world, MinecartKind::Hopper, pos, Vec3::ZERO).expect("a hopper cart")
}

fn stack(name: &str, count: i32) -> ItemStack {
    ItemStack::of(ItemId::from_name(name).expect("item"), count)
}

/// Adds an item entity at `pos` with `stack`.
fn item(world: &mut MemoryWorld, pos: [f64; 3], stack: ItemStack) -> i32 {
    let id = world.context().entity_ids.next();
    let spawn = crate::entity::item::SpawnSpec {
        pos,
        motion: [0.0; 3],
        pickup_delay: 0,
        thrower: None,
    };
    let entity =
        crate::entity::item::new_entity(id, u128::from(id.cast_unsigned()), stack, &spawn, 0.0);
    crate::entity::add_fresh_entity(world, entity)
}

/// One stone in the cart's first slot.
fn first_slot(world: &mut MemoryWorld, cart: i32) -> Option<ItemStack> {
    cart_contents(world, cart).and_then(|(_, contents)| {
        contents
            .slots()
            .first()
            .and_then(|slot| slot.stack().cloned())
    })
}

#[test]
fn it_absorbs_item_entities_above() {
    let mut world = MemoryWorld::new();
    let cart = cart(&mut world, Vec3::new(0.5, 64.0, 0.5));
    let item = item(&mut world, [0.5, 65.0, 0.5], stack("minecraft:stone", 5));
    assert!(suck_in_items(&mut world, cart));
    assert!(world.context_ref().entities.get(item).is_none());
    assert_eq!(first_slot(&mut world, cart).map(|s| s.count()), Some(5));
    // A second pull finds nothing.
    assert!(!suck_in_items(&mut world, cart));
}

#[test]
fn the_activator_inverts_the_enabled_flag() {
    let mut world = MemoryWorld::new();
    let cart = cart(&mut world, Vec3::new(0.5, 64.0, 0.5));
    assert!(enabled(&world, cart));
    activate(&mut world, cart, true);
    assert!(!enabled(&world, cart));
    activate(&mut world, cart, false);
    assert!(enabled(&world, cart));
    // Disabled: the tick leaves the item entity alone.
    activate(&mut world, cart, true);
    let item = item(&mut world, [0.5, 65.0, 0.5], stack("minecraft:stone", 1));
    tick(&mut world, cart);
    assert!(world.context_ref().entities.get(item).is_some());
    activate(&mut world, cart, false);
    tick(&mut world, cart);
    assert!(world.context_ref().entities.get(item).is_none());
}

/// `MinecartHopper.suckInItems`: after the overhead pull fails (an empty container above), the
/// cart searches `getBoundingBox().inflate(0.25, 0.0, 0.25)`, so an item beside its wheels,
/// below the suction box, is taken.
#[test]
fn it_takes_loose_items_beside_the_cart_when_the_container_above_is_empty() {
    use crate::container::insert::testing::container;

    let mut world = MemoryWorld::new();
    let cart = cart(&mut world, Vec3::new(0.5, 64.0, 0.5));
    let above = BlockPos::new(0, 65, 0);
    let chest = plank_data::blocks::block("minecraft:chest")
        .and_then(|block| block.state_with(&[("facing", "north")]))
        .expect("chest");
    container(&mut world, above, chest, "chest", &[]);
    let item = item(&mut world, [0.5, 64.2, 1.3], stack("minecraft:stone", 2));
    assert!(suck_in_items(&mut world, cart));
    assert!(world.context_ref().entities.get(item).is_none());
    assert_eq!(first_slot(&mut world, cart).map(|s| s.count()), Some(2));
}

/// Without a container above, the suction box is searched first and the widened body box
/// after it: this item (beside the wheels, below the suction box) is taken too.
#[test]
fn it_takes_loose_items_beside_the_cart_without_a_container() {
    let mut world = MemoryWorld::new();
    let cart = cart(&mut world, Vec3::new(0.5, 64.0, 0.5));
    let item = item(&mut world, [0.5, 64.2, 1.3], stack("minecraft:stone", 2));
    assert!(suck_in_items(&mut world, cart));
    assert!(world.context_ref().entities.get(item).is_none());
    assert_eq!(first_slot(&mut world, cart).map(|s| s.count()), Some(2));
}

/// `HopperBlockEntity.addItem(container, itemEntity)` reports true only when the whole stack
/// went in: a partly taken item keeps its rest and the scan goes on, so the cart's pull
/// reports nothing consumed.
#[test]
fn a_partly_taken_item_does_not_end_the_scan() {
    let mut world = MemoryWorld::new();
    let cart = cart(&mut world, Vec3::new(0.5, 64.0, 0.5));
    // One free place in the first slot, no empty slot anywhere.
    let mut contents = crate::container::block_entity::ContainerContents::empty(5);
    contents.set(
        0,
        plank_items::ItemSlot::from_stack(stack("minecraft:stone", 63)),
    );
    for index in 1..5 {
        contents.set(
            index,
            plank_items::ItemSlot::from_stack(stack("minecraft:dirt", 64)),
        );
    }
    crate::entity::vehicle::minecart_container::store_contents(&mut world, cart, &contents);
    let item = item(&mut world, [0.5, 65.0, 0.5], stack("minecraft:stone", 2));
    assert!(!suck_in_items(&mut world, cart));
    assert_eq!(first_slot(&mut world, cart).map(|s| s.count()), Some(64));
    let left = world
        .context_ref()
        .entities
        .get(item)
        .and_then(|e| match &e.kind {
            crate::entity::EntityKind::Item(item) => Some(item.stack().count()),
            _ => None,
        });
    assert_eq!(left, Some(1));
}

#[test]
fn it_pulls_from_a_container_above() {
    use crate::container::insert::testing::{container, summary};

    let mut world = MemoryWorld::new();
    let cart = cart(&mut world, Vec3::new(0.5, 64.0, 0.5));
    let above = BlockPos::new(0, 65, 0);
    let chest = plank_data::blocks::block("minecraft:chest")
        .and_then(|block| block.state_with(&[("facing", "north")]))
        .expect("chest");
    container(
        &mut world,
        above,
        chest,
        "chest",
        &[(0, stack("minecraft:stone", 3))],
    );
    assert!(suck_in_items(&mut world, cart));
    assert_eq!(summary(&mut world, above), vec![(0, "stone".to_owned(), 2)]);
    assert_eq!(first_slot(&mut world, cart).map(|s| s.count()), Some(1));
}

#[test]
fn it_pulls_from_a_container_minecart_above() {
    let mut world = MemoryWorld::new();
    let cart = cart(&mut world, Vec3::new(0.5, 64.0, 0.5));
    let above = minecart::spawn(
        &mut world,
        MinecartKind::Chest,
        Vec3::new(0.5, 65.0, 0.5),
        Vec3::ZERO,
    )
    .expect("a chest cart");
    let mut contents = crate::container::block_entity::ContainerContents::empty(27);
    contents.set(
        2,
        plank_items::ItemSlot::from_stack(stack("minecraft:stone", 3)),
    );
    crate::entity::vehicle::minecart_container::store_contents(&mut world, above, &contents);
    assert!(suck_in_items(&mut world, cart));
    let (_, back) = crate::entity::vehicle::minecart_container::contents(&world, above)
        .expect("the chest cart");
    assert_eq!(back.slots()[2].stack().map(ItemStack::count), Some(2));
    assert_eq!(first_slot(&mut world, cart).map(|s| s.count()), Some(1));
}

#[test]
fn destroying_scatters_its_contents() {
    let mut world = MemoryWorld::new();
    let cart = cart(&mut world, Vec3::new(0.5, 64.0, 0.5));
    let _ = add_to_cart(&mut world, cart, stack("minecraft:stone", 3));
    drop_contents(&mut world, cart);
    let spawned = world
        .context_ref()
        .events
        .events()
        .iter()
        .filter(|event| matches!(event, crate::world::events::WorldEvent::SpawnItem { .. }))
        .count();
    assert!(spawned >= 1, "the contents scattered");
}
