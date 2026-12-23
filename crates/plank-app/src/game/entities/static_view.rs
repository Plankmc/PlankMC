//! Static entities in the game loop (M10 design D41): the tracker view of item frames,
//! paintings, armor stands, end crystals, leash knots and cushions, built from the stored compound
//! ([`plank_game::entity::static_entity`]) every tracker pass. Boats and minecarts left this
//! path for the live vehicle view in M11d (SK-V).
//!
//! * Spigot's tracking range of the type and its update interval come from the probe (the
//!   record's generic extras in `entities`); static entities never move on their own, so after
//!   the pairing only the forced first update (and the periodic one of types with an interval)
//!   goes out.
//! * The pairing (Paper's M10 W4 captures): `add_entity` at the record's position, or at the
//!   block a frame, painting or leash knot hangs on, with the direction of a frame or painting
//!   as its data; `set_entity_data` with the values that differ from the defaults; an armor
//!   stand's `update_attributes` (only when a syncable instance exists: a plain stand has none)
//!   and `set_equipment` (non-empty slots).
//! * The values the load set are dirty in Paper when the tracker starts, so the first update
//!   repeats `set_entity_data` (and an armor stand's `update_attributes`) after the position
//!   sync; an item frame sends them before it (its `sendChanges` branch). A painting is tracked
//!   at its block's corner.
//!
//! A cushion is paired at its own position, with its color and its rider (`set_passengers`,
//! diffed by the tracker as a mob's is). Static records of other types (`/summon`'s
//! mannequins) fall back to the generic view.

use bytes::Bytes;
use plank_game::entity::static_entity::{StaticEntity, StaticKind, StaticValue};
use plank_game::entity::{Entity, EntityKind};
use plank_items::ItemStack;
use plank_items::components::equippable::EquipmentSlot;
use plank_protocol::packets::play::entity::{
    EquipmentEntry, SetEquipment, entity_data_serializer, equipment_slot,
};
use plank_protocol::packets::play::{
    EntityDataItem, EntityDataValue, SetPassengers, UpdateAttributes,
};
use plank_protocol::types::{EncodedStack, VarInt};
use plank_types::Vec3;
use tracing::warn;
use uuid::Uuid;

use super::super::tracking::{EntityView, Pairing, changed_snapshots};
use super::{encode, tracking_range, type_info};

/// The tracker view of a static entity, `None` for a record that is not one of D41's kinds.
pub(super) fn view(entity: &Entity) -> Option<EntityView> {
    let EntityKind::Static(stored) = &entity.kind else {
        return None;
    };
    let kind = stored.kind()?;
    let base = &entity.base;
    let range = tracking_range(type_info(base.type_id)?.tracking)?;
    let (yaw, pitch) = stored.rotation(base.yaw, base.pitch);
    let mut view = EntityView {
        id: base.id,
        uuid: Uuid::from_u128(base.uuid),
        kind: base.type_id,
        pos: stored.tracking_pos(base.pos),
        motion: base.motion,
        yaw,
        pitch,
        on_ground: base.on_ground,
        vertical_collision: false,
        horizontal_collision: false,
        needs_sync: base.needs_sync,
        data: data_items(stored, base.type_id),
        data_dirty: false,
        range,
        is_item: false,
        pairing: Pairing::default(),
    };
    // A cushion belongs to a block too, but is paired at its own position.
    view.pairing.spawn_pos = stored
        .block_pos()
        .filter(|_| kind != StaticKind::Cushion)
        .map(|block| Vec3::new(f64::from(block.x), f64::from(block.y), f64::from(block.z)));
    // A stand is the one living static: Paper's `snapTo` and `load` set its head yaw with
    // its yaw.
    if kind == StaticKind::ArmorStand {
        view.pairing.head_yaw = Some(yaw);
    }
    view.pairing.dirty_on_add = true;
    view.pairing.data_before_move = kind.is_item_frame();
    // v1.0: a frame's item and rotation, a painting's variant and a stand's flags and poses
    // change after the pairing: the tracker compares every value (the defaults too) with the
    // last update's, so a value that reverts to its default is sent.
    if matches!(
        kind,
        StaticKind::ItemFrame
            | StaticKind::GlowItemFrame
            | StaticKind::Painting
            | StaticKind::ArmorStand
            | StaticKind::Cushion
    ) {
        view.pairing.kind_values = Some(
            stored
                .all_values(base.type_id)
                .into_iter()
                .filter_map(|(index, value)| {
                    Some(EntityDataItem {
                        index,
                        value: wire_value(value)?,
                    })
                })
                .collect(),
        );
    }
    if kind.is_item_frame()
        && let (Some(item), Some(rotation)) = (
            plank_game::entity::data::index(base.type_id, "DATA_ITEM"),
            plank_game::entity::data::index(base.type_id, "DATA_ROTATION"),
        )
    {
        view.pairing.kind_links.push((rotation, item));
    }
    if let Some(map) = stored.attributes(base.type_id) {
        view.pairing.add_attributes(base.id, &map);
    }
    if let Some(packet) = equipment_packet(base.id, &stored.equipment()) {
        view.pairing.packets.push(packet);
    }
    view.pairing.passengers.clone_from(&base.passenger_ids);
    view.pairing.vehicle = base.vehicle;
    if !base.passenger_ids.is_empty()
        && let Some(packet) = encode(&SetPassengers {
            vehicle: VarInt(base.id),
            passengers: base.passenger_ids.iter().copied().map(VarInt).collect(),
        })
    {
        view.pairing.packets.push(packet);
    }
    Some(view)
}

/// The synched values of a static record on the wire, in index order.
pub(super) fn data_items(stored: &StaticEntity, type_id: i32) -> Vec<EntityDataItem> {
    stored
        .synched_values(type_id)
        .into_iter()
        .filter_map(|(index, value)| {
            Some(EntityDataItem {
                index,
                value: wire_value(value)?,
            })
        })
        .collect()
}

/// The wire form of one static value (a text component that does not convert is left out).
pub(super) fn wire_value(value: StaticValue) -> Option<EntityDataValue> {
    Some(match value {
        StaticValue::Byte(v) => EntityDataValue::Byte(v),
        StaticValue::Int(v) => EntityDataValue::Int(v),
        StaticValue::Float(v) => EntityDataValue::Float(v),
        StaticValue::Boolean(v) => EntityDataValue::Boolean(v),
        StaticValue::String(v) => EntityDataValue::String(v),
        StaticValue::Component(tag) => {
            EntityDataValue::Component(plank_protocol::text::from_nbt(&tag).ok()?)
        }
        StaticValue::OptionalComponent(tag) => {
            EntityDataValue::OptionalComponent(Some(plank_protocol::text::from_nbt(&tag).ok()?))
        }
        StaticValue::Item(stack) => EntityDataValue::ItemStack(encoded(&stack)),
        StaticValue::Rotations(v) => EntityDataValue::Rotations(v),
        StaticValue::OptionalBlockPos(pos) => EntityDataValue::OptionalBlockPos(pos),
        StaticValue::OptionalBlockState(state) => {
            EntityDataValue::OptionalBlockState(state.map(i32::from))
        }
        StaticValue::Direction(v) => EntityDataValue::Direction(v),
        // The plain registry id; the painting codec writes it plus one on the wire
        // (0 would be an inline variant), M10 W4 capture.
        StaticValue::PaintingVariant(id) => EntityDataValue::Variant {
            serializer: entity_data_serializer::PAINTING_VARIANT,
            id,
        },
        StaticValue::DyeColor(id) => EntityDataValue::Enum {
            serializer: entity_data_serializer::DYE_COLOR,
            id,
        },
    })
}

/// A stack's wire form (`ItemStack.OPTIONAL_STREAM_CODEC`).
fn encoded(stack: &ItemStack) -> EncodedStack {
    match plank_items::wire::encode_optional_stack(stack) {
        Ok(bytes) => EncodedStack::from_wire(bytes),
        Err(e) => {
            warn!("static entity stack {stack:?} could not be encoded: {e}");
            EncodedStack::EMPTY
        }
    }
}

/// `EquipmentSlot.ordinal()`, the `set_equipment` slot.
const fn slot_ordinal(slot: EquipmentSlot) -> u8 {
    match slot {
        EquipmentSlot::Mainhand => equipment_slot::MAINHAND,
        EquipmentSlot::Offhand => equipment_slot::OFFHAND,
        EquipmentSlot::Feet => equipment_slot::FEET,
        EquipmentSlot::Legs => equipment_slot::LEGS,
        EquipmentSlot::Chest => equipment_slot::CHEST,
        EquipmentSlot::Head => equipment_slot::HEAD,
        EquipmentSlot::Body => equipment_slot::BODY,
        EquipmentSlot::Saddle => equipment_slot::SADDLE,
    }
}

/// The pairing's `set_equipment` of a living entity: its non-empty slots in slot order;
/// `None` without any.
pub(in crate::game) fn equipment_packet(
    entity_id: i32,
    equipment: &[(EquipmentSlot, ItemStack)],
) -> Option<Bytes> {
    if equipment.is_empty() {
        return None;
    }
    encode(&SetEquipment {
        entity_id: VarInt(entity_id),
        entries: equipment
            .iter()
            .map(|(slot, stack)| EquipmentEntry {
                slot: slot_ordinal(*slot),
                stack: encoded(stack),
            })
            .collect(),
    })
}

/// What a stand's equipment detection found.
#[derive(Default)]
pub(super) struct StandChanges {
    /// The `set_equipment` of every slot that differs from the last stacks seen.
    pub equipment: Option<Bytes>,
    /// The `update_attributes` of the syncable instances whose modifiers it changed.
    pub attributes: Option<Bytes>,
}

/// `detectEquipmentUpdates` of the armor stand `entity`: the `set_equipment` of every slot
/// that differs from the last stacks seen (emptied ones included), which become the current
/// ones, and the `update_attributes` of the attribute instances the equipment's modifiers
/// changed. The first call only takes the current equipment and attributes (the pairing sent
/// them).
pub(super) fn equipment_changes(entity: &mut Entity) -> StandChanges {
    let id = entity.base.id;
    let type_id = entity.base.type_id;
    let (current, mut current_attributes) = {
        let EntityKind::Static(stored) = &entity.kind else {
            return StandChanges::default();
        };
        if stored.kind() != Some(plank_game::entity::static_entity::StaticKind::ArmorStand) {
            return StandChanges::default();
        }
        (stored.equipment(), stored.attributes(type_id))
    };
    let Some(current_attributes) = current_attributes.as_mut() else {
        return StandChanges::default();
    };
    // An instance the last map had stays, even with every modifier gone (vanilla's map
    // keeps it): the recomputed map must show it to report the empty modifier list.
    if let Some(last) = &entity.base.last_attributes {
        let names: Vec<&'static str> = last.instances().map(|(name, _)| name).collect();
        for name in names {
            current_attributes.ensure_instance(name);
        }
    }
    let current_attributes = current_attributes.clone();
    let last_attributes = entity
        .base
        .last_attributes
        .replace(current_attributes.clone());
    let Some(last) = entity.base.last_equipment.replace(current.clone()) else {
        return StandChanges::default();
    };
    let stack_in = |list: &[(EquipmentSlot, ItemStack)], slot: EquipmentSlot| {
        list.iter()
            .find(|(s, _)| *s == slot)
            .map_or_else(ItemStack::default, |(_, stack)| stack.clone())
    };
    let slots = [
        EquipmentSlot::Mainhand,
        EquipmentSlot::Offhand,
        EquipmentSlot::Feet,
        EquipmentSlot::Legs,
        EquipmentSlot::Chest,
        EquipmentSlot::Head,
        EquipmentSlot::Body,
        EquipmentSlot::Saddle,
    ];
    let changed: Vec<(EquipmentSlot, ItemStack)> = slots
        .into_iter()
        .filter(|&slot| stack_in(&current, slot) != stack_in(&last, slot))
        .map(|slot| (slot, stack_in(&current, slot)))
        .collect();
    let attributes = last_attributes
        .map(|last| changed_snapshots(&last, &current_attributes))
        .filter(|changed| !changed.is_empty())
        .and_then(|attributes| {
            encode(&UpdateAttributes {
                entity_id: VarInt(id),
                attributes,
            })
        });
    StandChanges {
        equipment: equipment_packet(id, &changed),
        attributes,
    }
}

#[cfg(test)]
mod tests;
