//! Detector rail (M11d MC, `DetectorRailBlock`): powered while a minecart stands over it.
//!
//! The rail scans the box `(x+0.2, y, z+0.2)..(x+0.8, y+0.8, z+0.8)` for minecart entities
//! (`getInteractingMinecartOfType` with the vanilla search box). When the powered state
//! changes it writes it (flags 3), notifies the two rails its shape points at
//! (`updatePowerToConnected`), then the neighbours of its own cell and of the cell below;
//! while a cart is over it, it schedules its own re-check 20 ticks later. Every check also
//! tells the neighbours' comparators (`updateNeighbourForOutputSignal`).
//!
//! The weak signal is 15 while powered (every direction); the strong one only upward, as
//! vanilla's `Direction.UP` check in the receiver-to-source convention (a receiver below the
//! rail). The comparator output of a command minecart is its success count, and of a container
//! minecart its container fill.

use plank_types::BlockPos;

use super::state::RailState;
use crate::blocks::families::state::{get_bool, same_block, with_bool};
use crate::blocks::support::can_support_rigid_block;
use crate::entity::EntityKind;
use crate::redstone::signal;
use crate::world::flags::UpdateFlags;
use crate::world::ticks::schedule_block_tick;
use crate::world::{BlockWorld, Direction, block_id, relative, updater};

/// `DetectorRailBlock.PRESSED_CHECK_PERIOD`: the re-check delay while a cart is over the rail.
pub const PRESSED_CHECK_PERIOD: i32 = 20;

/// The scan box of `getSearchBB`: the rail's cell inset by 0.2 horizontally and 0.2 below the
/// top.
pub fn search_box(pos: BlockPos) -> [f64; 6] {
    let (x, y, z) = (f64::from(pos.x), f64::from(pos.y), f64::from(pos.z));
    [x + 0.2, y, z + 0.2, x + 0.8, y + 0.8, z + 0.8]
}

/// `getInteractingMinecartOfType(level, pos, AbstractMinecart.class, e -> true)`: whether a
/// vehicle's box intersects the scan box.
pub fn has_minecart_over(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    !world
        .context_ref()
        .entities
        .entities_in(&search_box(pos), |entity| {
            entity.base.is_alive() && matches!(entity.kind, EntityKind::Vehicle(_))
        })
        .is_empty()
}

/// `checkPressed(level, pos, state)`: power follows the presence of a minecart over the rail.
pub fn check_pressed(world: &mut dyn BlockWorld, pos: BlockPos, state: u16) {
    if !can_survive(world.as_dyn(), state, pos) || !same_block(world.state(pos), state) {
        return;
    }
    let was_pressed = get_bool(state, "powered");
    let should_be_pressed = has_minecart_over(world.as_dyn(), pos);
    if should_be_pressed && !was_pressed {
        let pressed = with_bool(state, "powered", true);
        world.set_block_default(pos, pressed, UpdateFlags::ALL);
        update_power_to_connected(world, pos, pressed, true);
        updater::update_neighbors_at(world, pos, block_id(state), None);
        updater::update_neighbors_at(world, relative(pos, Direction::Down), block_id(state), None);
    }
    if !should_be_pressed && was_pressed {
        let unpressed = with_bool(state, "powered", false);
        world.set_block_default(pos, unpressed, UpdateFlags::ALL);
        update_power_to_connected(world, pos, unpressed, false);
        updater::update_neighbors_at(world, pos, block_id(state), None);
        updater::update_neighbors_at(world, relative(pos, Direction::Down), block_id(state), None);
    }
    if should_be_pressed {
        schedule_block_tick(world, pos, state, PRESSED_CHECK_PERIOD);
    }
    signal::update_neighbour_for_output_signal(world, pos, block_id(state));
}

/// `onPlace`: only a newly arrived detector block gets here — a state of the same block
/// already standing changes nothing. A new detector first solves its shape through the
/// shared rail placement step, and the carts are then judged against that solved state.
pub fn on_place(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    previous_state: u16,
    piston_moved: bool,
) {
    if same_block(previous_state, state) {
        return;
    }
    let solved_state = super::update_state_on_place(world, state, pos, piston_moved);
    check_pressed(world, pos, solved_state);
}

/// The scheduled `tick`: a powered rail re-checks itself.
pub fn tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    if get_bool(state, "powered") {
        check_pressed(world, pos, state);
    }
}

/// `entityInside`: an unpowered rail checks as soon as an entity is inside it.
pub fn entity_inside(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    if !get_bool(state, "powered") {
        check_pressed(world, pos, state);
    }
}

/// `isSignalSource`: always.
pub fn is_signal_source(state: u16) -> bool {
    let _ = state;
    true
}

/// `ownSignal` (the weak signal, every direction): 15 while powered.
pub fn signal(state: u16) -> i32 {
    15 * i32::from(get_bool(state, "powered"))
}

/// `getDirectSignal`: the strong signal only upward (a receiver below the rail).
pub fn direct_signal(state: u16, direction: Direction) -> i32 {
    15 * i32::from(get_bool(state, "powered") && direction == Direction::Up)
}

/// `getAnalogOutputSignal` of the detector: the first command block minecart's success count,
/// else the first container minecart's comparator output (`AbstractContainerMenu
/// .getRedstoneSignalFromContainer` over its slots), 0 when unpowered or without either cart.
pub fn analog_output(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) -> i32 {
    if !get_bool(state, "powered") {
        return 0;
    }
    let carts = minecarts_over(world.as_dyn(), pos);
    for &cart in &carts {
        if matches!(
            minecart_kind(world.as_dyn(), cart),
            Some(crate::entity::vehicle::MinecartKind::CommandBlock)
        ) {
            return crate::entity::vehicle::command_minecart::success_count(world.as_dyn(), cart);
        }
    }
    for cart in carts {
        // Reading the slots rolls a pending loot table (`getItem` unpacks it).
        crate::loot::container::unpack_vehicle(world, cart, None);
        let Some(container) = vehicle_container(world.as_dyn(), cart) else {
            continue;
        };
        if container.loot_table.is_some() {
            return 0;
        }
        let nbt = container_compound(container);
        let size = vehicle_container_size(world.as_dyn(), cart).unwrap_or(27);
        let (contents, _) = crate::container::block_entity::ContainerContents::decode(&nbt, size);
        return crate::redstone::analog::fill_signal(contents.slots());
    }
    0
}

/// The kind of a stored minecart.
fn minecart_kind(world: &dyn BlockWorld, id: i32) -> Option<crate::entity::vehicle::MinecartKind> {
    match &world.context_ref().entities.get(id)?.kind {
        EntityKind::Vehicle(vehicle) => match vehicle.kind {
            crate::entity::vehicle::VehicleKind::Minecart(kind) => Some(kind),
            crate::entity::vehicle::VehicleKind::Boat { .. } => None,
        },
        _ => None,
    }
}

/// The minecart ids whose box intersects the scan box.
fn minecarts_over(world: &dyn BlockWorld, pos: BlockPos) -> Vec<i32> {
    world
        .context_ref()
        .entities
        .entities_in(&search_box(pos), |entity| {
            entity.base.is_alive() && matches!(entity.kind, EntityKind::Vehicle(_))
        })
}

/// A container minecart's saved container.
fn vehicle_container(
    world: &dyn BlockWorld,
    id: i32,
) -> Option<&crate::entity::vehicle::ContainerData> {
    match &world.context_ref().entities.get(id)?.kind {
        EntityKind::Vehicle(vehicle) => vehicle.container(),
        _ => None,
    }
}

/// The number of slots of the vehicle's container.
fn vehicle_container_size(world: &dyn BlockWorld, id: i32) -> Option<usize> {
    match &world.context_ref().entities.get(id)?.kind {
        EntityKind::Vehicle(vehicle) => vehicle.container_size(),
        _ => None,
    }
}

/// The saved container keys as the compound the block-entity decoder reads.
fn container_compound(data: &crate::entity::vehicle::ContainerData) -> plank_nbt::Compound {
    let mut nbt = plank_nbt::Compound::new();
    if let Some(table) = &data.loot_table {
        nbt.insert("LootTable", plank_nbt::Tag::String(table.clone()));
    }
    if data.loot_table_seed != 0 {
        nbt.insert("LootTableSeed", plank_nbt::Tag::Long(data.loot_table_seed));
    }
    if let Some(items) = &data.items {
        nbt.insert("Items", items.clone());
    }
    nbt
}

/// `BaseRailBlock.canSurvive`: a rigid top below.
fn can_survive(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    let _ = state;
    can_support_rigid_block(world, relative(pos, Direction::Down))
}

/// `updatePowerToConnected(level, pos, state, powered)`: every rail the shape points at gets
/// a neighbour update from its own block.
fn update_power_to_connected(world: &mut dyn BlockWorld, pos: BlockPos, state: u16, powered: bool) {
    let _ = powered;
    for connection in RailState::new(pos, state).connections().to_vec() {
        let connection_state = world.state(connection);
        updater::neighbor_changed_with_state(
            world,
            connection_state,
            connection,
            block_id(connection_state),
            false,
        );
    }
}

#[cfg(test)]
mod tests;
