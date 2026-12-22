#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::float_cmp,
    reason = "test data"
)]
//! Detector rail tests (M11d MC) on [`MemoryWorld`]: the scan box, the powered state from
//! a minecart, the 20-tick re-check, the signal and direct signal, and the neighbour output.

use plank_types::{BlockPos, Vec3};

use super::{check_pressed, direct_signal, has_minecart_over, on_place, search_box, signal};
use crate::blocks::families::state::get_bool;
use crate::entity::EntityKind;
use crate::entity::vehicle::minecart;
use crate::entity::vehicle::record::MinecartKind;
use crate::redstone::signal as redstone_signal;
use crate::world::memory::MemoryWorld;
use crate::world::ticks::{TickKind, has_scheduled_tick};
use crate::world::{BlockWorld, Direction, block_id};

const POS: BlockPos = BlockPos::new(0, 64, 0);

fn detector(state: &str) -> u16 {
    plank_data::blocks::block("minecraft:detector_rail")
        .and_then(|block| block.state_with(&[("shape", state)]))
        .expect("a detector rail")
}

fn stone(world: &mut MemoryWorld, pos: BlockPos) {
    world.put(
        pos,
        plank_data::blocks::default_state("minecraft:stone").expect("stone"),
    );
}

fn cart(world: &mut MemoryWorld, pos: Vec3, motion: Vec3) -> i32 {
    minecart::spawn(world, MinecartKind::Rideable, pos, motion).expect("a minecart")
}

#[test]
fn search_box_is_the_vanilla_scan_area() {
    assert_eq!(search_box(POS), [0.2, 64.0, 0.2, 0.8, 64.8, 0.8]);
}

#[test]
fn a_minecart_over_the_rail_powers_it_and_schedules_the_recheck() {
    let mut world = MemoryWorld::new();
    stone(&mut world, BlockPos::new(0, 63, 0));
    let state = detector("east_west");
    world.put(POS, state);
    assert!(!has_minecart_over(&world, POS));
    let cart = cart(&mut world, Vec3::new(0.5, 64.0, 0.5), Vec3::ZERO);
    assert!(has_minecart_over(&world, POS));
    check_pressed(&mut world, POS, state);
    let powered = world.state(POS);
    assert!(get_bool(powered, "powered"));
    assert!(has_scheduled_tick(
        &world,
        TickKind::Block,
        POS,
        block_id(state)
    ));
    // The weak signal is 15 to every side; the strong one only toward a receiver below.
    for direction in Direction::ALL {
        assert_eq!(redstone_signal::get_signal(&world, POS, direction), 15);
    }
    assert_eq!(direct_signal(powered, Direction::Up), 15);
    assert_eq!(direct_signal(powered, Direction::Down), 0);
    // The cart leaves: 20 ticks later the scheduled tick unpowers the rail.
    if let Some(entity) = world.context().entities.get_mut(cart) {
        entity.base.pos = Vec3::new(8.5, 64.0, 0.5);
    }
    world.step(20);
    assert!(!get_bool(world.state(POS), "powered"));
    assert!(!has_scheduled_tick(
        &world,
        TickKind::Block,
        POS,
        block_id(state)
    ));
}

/// The comparator output reads a container minecart's fill (one full stack: 1 in a chest's
/// 27 slots, 3 in a hopper's 5).
#[test]
fn the_detector_reads_a_container_minecarts_fill() {
    use crate::entity::vehicle::record::MinecartKind;
    use crate::entity::vehicle::record::{ContainerData, VehicleData};
    use plank_items::{ItemId, ItemSlot, ItemStack};

    let mut world = MemoryWorld::new();
    stone(&mut world, BlockPos::new(0, 63, 0));
    let state = detector("east_west");
    world.put(POS, state);
    let stack = ItemStack::of(ItemId::from_name("minecraft:stone").expect("stone"), 64);
    let items = crate::container::block_entity::items_tag(&[ItemSlot::Stack(stack)], false)
        .expect("items")
        .expect("a list");
    let mut previous: Option<i32> = None;
    let mut fill = |world: &mut MemoryWorld, kind: MinecartKind| {
        if let Some(previous) = previous.take() {
            world
                .context()
                .entities
                .remove(previous, crate::entity::RemovalReason::Discarded);
        }
        let cart =
            minecart::spawn(world, kind, Vec3::new(0.5, 64.0, 0.5), Vec3::ZERO).expect("cart");
        previous = Some(cart);
        if let Some(entity) = world.context().entities.get_mut(cart)
            && let EntityKind::Vehicle(vehicle) = &mut entity.kind
            && let VehicleData::Minecart(data) = &mut vehicle.data
        {
            data.container = Some(ContainerData {
                items: Some(items.clone()),
                ..ContainerData::default()
            });
        }
        let state = powered(world);
        super::analog_output(world, state, POS)
    };
    assert_eq!(fill(&mut world, MinecartKind::Chest), 1);
    assert_eq!(fill(&mut world, MinecartKind::Hopper), 3);
}

/// Sets the detector at `POS` powered and returns its state.
fn powered(world: &mut MemoryWorld) -> u16 {
    let state = world.state(POS);
    world.put(
        POS,
        crate::blocks::families::state::with_bool(state, "powered", true),
    );
    world.state(POS)
}

/// A placement over the same detector block (another shape) is not a new rail: it neither
/// solves the shape nor checks the carts, even with a cart standing over it.
#[test]
fn same_block_placement_neither_solves_nor_checks_the_carts() {
    let mut world = MemoryWorld::new();
    stone(&mut world, BlockPos::new(0, 63, 0));
    let placed = detector("east_west");
    world.put(POS, placed);
    cart(&mut world, Vec3::new(0.5, 64.0, 0.5), Vec3::ZERO);
    on_place(&mut world, placed, POS, detector("north_south"), false);
    assert_eq!(world.state(POS), placed);
    assert!(!get_bool(world.state(POS), "powered"));
    assert!(!has_scheduled_tick(
        &world,
        TickKind::Block,
        POS,
        block_id(placed)
    ));
}

#[test]
fn the_rail_does_not_power_without_a_minecart() {
    let mut world = MemoryWorld::new();
    stone(&mut world, BlockPos::new(0, 63, 0));
    let state = detector("north_south");
    world.put(POS, state);
    // Another entity kind is not a minecart.
    let item = plank_items::ItemStack::of(
        plank_items::ItemId::from_name("minecraft:stone").expect("stone item"),
        1,
    );
    let id = world.context().entity_ids.next();
    world.context().entities.add(crate::entity::Entity {
        base: crate::entity::EntityBase::new(
            id,
            1,
            i32::from(plank_data::entities::entity_type_id("minecraft:item").expect("item type")),
            Vec3::new(0.5, 64.0, 0.5),
            0.25,
            0.25,
        ),
        kind: crate::entity::EntityKind::Item(Box::new(crate::entity::item::ItemEntity::new(item))),
    });
    check_pressed(&mut world, POS, state);
    assert!(!get_bool(world.state(POS), "powered"));
    assert_eq!(signal(state), 0);
}
