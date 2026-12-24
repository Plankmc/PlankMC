//! Vehicles in the game loop (M11d SK-V): the tracker view of boats, chest boats, rafts and
//! minecarts, built from the vehicle record and its stored compound
//! ([`plank_game::entity::vehicle`]) every tracker pass.
//!
//! It mirrors what the M10 static view did for these types, so their captures do not change:
//! * Spigot's tracking range of the type and its update interval come from the probe.
//! * The pairing sends `add_entity` at the record's position, then `set_entity_data` with the
//!   values that differ from the defaults: a minecart's display block and offset, a command
//!   block's command, and, once a hit changes them, the hurt wobble and damage every vehicle
//!   syncs.
//! * The values the load set are dirty in Paper when the tracker starts, so the first update
//!   repeats `set_entity_data` after the position sync.
//! * A boat or minecart always sends its position precisely (`entity_position_sync`), which
//!   the M10 capture pinned as one update every three ticks while resting.
//!
//! The family physics (a boat's float, a minecart's rails) is BT's and MC's; this view only
//! shows what the record holds.

use uuid::Uuid;

use plank_game::entity::data::{DataValue, index as entity_index};
use plank_game::entity::static_entity::StaticValue;
use plank_game::entity::vehicle::tick::shows_fire;
use plank_game::entity::vehicle::{MinecartKind, Vehicle, VehicleKind};
use plank_game::entity::{Entity, EntityBase, EntityKind};
use plank_protocol::packets::play::SetPassengers;
use plank_protocol::types::VarInt;

use super::super::tracking::{EntityView, Pairing};
use super::static_view::wire_value;
use super::{encode, tracking_range, type_info};

/// The tracker view of a vehicle record.
pub(super) fn view(entity: &Entity) -> Option<EntityView> {
    let EntityKind::Vehicle(vehicle) = &entity.kind else {
        return None;
    };
    let base = &entity.base;
    let range = tracking_range(type_info(base.type_id)?.tracking)?;
    let mut view = EntityView {
        id: base.id,
        uuid: Uuid::from_u128(base.uuid),
        kind: base.type_id,
        pos: base.pos,
        motion: base.motion,
        yaw: base.yaw,
        pitch: base.pitch,
        on_ground: base.on_ground,
        vertical_collision: base.vertical_collision,
        horizontal_collision: base.horizontal_collision,
        needs_sync: base.needs_sync,
        data: data_items(vehicle, base),
        // A hit changes the record's synched values and marks the base: the update then
        // repeats them.
        data_dirty: base.needs_sync,
        range,
        is_item: false,
        pairing: Pairing::default(),
    };
    view.pairing.dirty_on_add = true;
    // Synched fields that change on their own, often back to their defaults: a command
    // cart's command and last output (the editor and the output capture set them), and the
    // wobble and damage of a vehicle that was hit (they decay every tick). Give the tracker
    // the full indexed list so each change diffs against the last update and goes out,
    // while the pairing above still sends only the non-default values.
    // A furnace cart is on the list so that a change sends what changed: without it, any
    // update of a pushed cart would repeat the fuel flag to the viewers who have it.
    if vehicle.wobbled
        || matches!(
            vehicle.kind,
            VehicleKind::Minecart(MinecartKind::CommandBlock | MinecartKind::Furnace)
        )
    {
        view.pairing.kind_values = Some(
            with_fire(vehicle.indexed_values(base.type_id), base)
                .into_iter()
                .filter_map(|(index, value)| {
                    Some(plank_protocol::packets::play::EntityDataItem {
                        index,
                        value: wire_value(value)?,
                    })
                })
                .collect(),
        );
    }
    // Boats and minecarts interpolate precisely (M10 capture: entity_position_sync).
    view.pairing.precise_position = true;
    // M11d MC/BT: the passenger diff (a mounted player or mob) is sent like a mob's.
    view.pairing.passengers.clone_from(&base.passenger_ids);
    view.pairing.vehicle = base.vehicle;
    // Tracking review 2: the pairing also carries `set_passengers` of the vehicle itself
    // (a viewer that starts tracking it now must see the links inside the bundle, before
    // any diff runs). The packet of the vehicle it rides, with that vehicle's full
    // passenger list, is added by the tracker at pairing time.
    if !base.passenger_ids.is_empty()
        && let Some(packet) = encode(&SetPassengers {
            vehicle: VarInt(base.id),
            passengers: base.passenger_ids.iter().copied().map(VarInt).collect(),
        })
    {
        view.pairing.packets.push(packet);
    }
    // Tracking review 1: a leashed vehicle (a boat in 26.x) pairs with its leash link too;
    // the tracker resolves the holder to its entity id at pairing time.
    view.pairing.leash_holder = vehicle
        .leash
        .as_ref()
        .and_then(plank_game::entity::leash::LeashData::holder);
    Some(view)
}

/// The synched values of a vehicle on the wire, in index order.
fn data_items(
    vehicle: &Vehicle,
    base: &EntityBase,
) -> Vec<plank_protocol::packets::play::EntityDataItem> {
    let mut values = with_fire(vehicle.synched_values(base.type_id), base);
    if shows_fuel(base)
        && let Some(index) = entity_index(base.type_id, "DATA_ID_FUEL")
    {
        values.push((index, StaticValue::Boolean(true)));
        values.sort_by_key(|(index, _)| *index);
    }
    values
        .into_iter()
        .filter_map(|(index, value)| {
            Some(plank_protocol::packets::play::EntityDataItem {
                index,
                value: wire_value(value)?,
            })
        })
        .collect()
}

/// Whether the furnace cart's synched fuel flag is set, as its tick left it (`setHasFuel`).
/// It lives in the record's synced data only: a loaded cart has it from its first tick.
fn shows_fuel(base: &EntityBase) -> bool {
    entity_index(base.type_id, "DATA_ID_FUEL")
        .is_some_and(|index| base.data.get(index) == Some(&DataValue::Boolean(true)))
}

/// `values` with the on-fire bit the base tick set in the shared flags (the first entry; a
/// list that leaves the flags out as default gets them).
fn with_fire(mut values: Vec<(u8, StaticValue)>, base: &EntityBase) -> Vec<(u8, StaticValue)> {
    if !shows_fire(base) {
        return values;
    }
    match values.first_mut() {
        Some((0, StaticValue::Byte(flags))) => *flags |= 1,
        _ => values.insert(0, (0, StaticValue::Byte(1))),
    }
    values
}

#[cfg(test)]
mod tests;
