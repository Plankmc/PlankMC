//! The tracker view of a mob (M11a design §5 TK, research M2.11): `ServerEntity` for a living
//! entity.
//!
//! * The pairing (`sendPairingData`): `add_entity` with the last sent head yaw, then
//!   `set_entity_data` with the values that differ from the type's defaults, then
//!   `update_attributes` with every syncable instance (`getSyncableAttributes`), then
//!   `set_equipment` with the non-empty slots in `EquipmentSlot` order.
//! * The first update after the pairing repeats the data and the attributes behind its
//!   position sync (spike X0, as M10's static entities).
//! * Each update: moves and rotations as for other entities (the body yaw is never sent),
//!   then the dirty data, the attributes to sync (`getAttributesToSync`, drained only by an
//!   update that runs: [`take_dirty_attributes`] and [`keep_dirty_attributes`]), and
//!   `rotate_head` when the packed head yaw moved by one step.
//! * Equipment changes (`detectEquipmentUpdates`, [`equipment_changes`]): every slot that
//!   differs from the last stacks sent, empty ones included, goes to the viewers in one
//!   `set_equipment`, after the entity phase.

use bytes::Bytes;
use plank_data::entities::DataDefault;
use plank_game::entity::data::{DataValue, index as entity_index, slot};
use plank_game::entity::mob::Mob;
use plank_game::entity::mob::kinds::warden::WardenPose;
use plank_game::entity::mob::species::Species;
use plank_game::entity::{Entity, EntityKind};
use plank_game::living::effects::EffectParticle;
use plank_items::ItemStack;
use plank_items::components::equippable::EquipmentSlot;
use plank_protocol::packets::play::entity::{EquipmentEntry, SetEquipment, equipment_slot};
use plank_protocol::packets::play::{
    EntityDataItem, EntityDataValue, ParticleOptions, SetPassengers, UpdateAttributes,
};
use plank_protocol::types::VarInt;
use plank_protocol::{Decode, Encode};
use uuid::Uuid;

use super::super::inventory::equipment::sanitized;
use super::super::tracking::{EntityView, Pairing, attribute_snapshots, dirty_attribute_names};
use super::{encode, wire_values};

/// Every equipment slot in `EquipmentSlot.VALUES` order (declaration order).
const SLOTS: [EquipmentSlot; 8] = [
    EquipmentSlot::Mainhand,
    EquipmentSlot::Offhand,
    EquipmentSlot::Feet,
    EquipmentSlot::Legs,
    EquipmentSlot::Chest,
    EquipmentSlot::Head,
    EquipmentSlot::Body,
    EquipmentSlot::Saddle,
];

/// The tracker view of the mob `entity` (see the module documentation).
#[allow(
    clippy::unnecessary_wraps,
    reason = "the kinds' view signature: `None` gives the generic view"
)]
pub(super) fn view(entity: &Entity, mob: &Mob, range: i32) -> Option<EntityView> {
    let mut view = outline(entity, mob, range);
    view.data = data_values(entity);
    add_pairing_packets(&mut view, entity, mob);
    Some(view)
}

/// [`view`] without the synced values and without the pairing and dirty packets: all that an
/// update of a mob the tracker already has reads while no viewer is added and no dirty data
/// is sent. The tracker pass builds the rest when it is asked for.
pub(super) fn outline(entity: &Entity, mob: &Mob, range: i32) -> EntityView {
    let base = &entity.base;
    let mut pairing = Pairing {
        head_yaw: Some(mob.mob.body.head_yaw),
        // Paper (spike X0): the first update after the pairing repeats the data and the
        // attributes behind its position sync.
        dirty_on_add: true,
        ..Pairing::default()
    };
    // M11b (design D11): `set_passengers` of the mob as a vehicle in its pairing; the
    // packet of its vehicle carries that vehicle's full passenger list and is added by
    // the tracker at pairing time.
    pairing.passengers.clone_from(&base.passenger_ids);
    pairing.vehicle = base.vehicle;
    // `Warden.getAddEntityPacket`: 1 while it emerges, asked at each pairing of the synched
    // pose, which a death replaces.
    if matches!(mob.species, Species::Warden(_)) {
        let emerging = entity_index(base.type_id, "DATA_POSE").and_then(|slot| base.data.get(slot))
            == Some(&DataValue::Int(WardenPose::Emerging.id()));
        pairing.spawn_data = Some(i32::from(emerging));
    }
    // Tracking review 1: the pairing ends with the leash link when the mob is leashed; the
    // tracker resolves the holder to its entity id at pairing time.
    pairing.leash_holder = mob
        .mob
        .leash
        .as_ref()
        .and_then(plank_game::entity::leash::LeashData::holder);
    EntityView {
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
        data: Vec::new(),
        data_dirty: base.data.is_dirty(),
        range,
        is_item: false,
        pairing,
    }
}

/// Puts the mob's pairing packets (attributes, equipment, passengers, in that order) and its
/// dirty packets (the attributes) into `view`, replacing what it holds.
pub(super) fn add_pairing_packets(view: &mut EntityView, entity: &Entity, mob: &Mob) {
    let base = &entity.base;
    let pairing = &mut view.pairing;
    pairing.packets.clear();
    pairing.dirty_packets.clear();
    let attributes = attribute_snapshots(&mob.living.attributes);
    if !attributes.is_empty()
        && let Some(packet) = encode(&UpdateAttributes {
            entity_id: VarInt(base.id),
            attributes,
        })
    {
        pairing.packets.push(packet.clone());
        pairing.dirty_packets.push(packet);
    }
    let equipped: Vec<(EquipmentSlot, ItemStack)> = SLOTS
        .iter()
        .map(|slot| (*slot, mob.mob.equipment.get(*slot).clone()))
        .filter(|(_, stack)| !stack.is_empty())
        .collect();
    if let Some(packet) = equipment_packet(base.id, &equipped) {
        pairing.packets.push(packet);
    }
    if !base.passenger_ids.is_empty()
        && let Some(packet) = encode(&SetPassengers {
            vehicle: VarInt(base.id),
            passengers: base.passenger_ids.iter().copied().map(VarInt).collect(),
        })
    {
        pairing.packets.push(packet);
    }
}

/// The mob's synced values that differ from the type's defaults, in wire form
/// (`getNonDefaultValues`): what a new viewer is paired with.
pub(super) fn data_values(entity: &Entity) -> Vec<EntityDataItem> {
    let type_id = entity.base.type_id;
    let values: Vec<(u8, DataValue)> = entity
        .base
        .data
        .values()
        .iter()
        .filter(|(index, value)| !is_default(type_id, *index, value))
        .cloned()
        .collect();
    wire_values(type_id, &values)
}

/// Whether `value` is the type's default at `index` (`getNonDefaultValues` leaves it out).
/// Values the domain keeps encoded are always sent.
fn is_default(type_id: i32, index: u8, value: &DataValue) -> bool {
    let Some(slot) = slot(type_id, index) else {
        return false;
    };
    match (value, slot.default) {
        (DataValue::Byte(v), DataDefault::Byte(d)) => v.cast_signed() == d,
        (DataValue::Int(v), DataDefault::Int(d)) => *v == d,
        (DataValue::Float(v), DataDefault::Float(d)) => v.to_bits() == d.to_bits(),
        (DataValue::Boolean(v), DataDefault::Bool(d)) => *v == d,
        _ => false,
    }
}

/// The synched effect values of the mob `entity` for its tracker update
/// (`LivingEntity.updateDataBeforeSync`): the particle list, the ambience and the
/// invisibility and glowing bits of the shared flags, taken from the effects after their
/// tick. They are stored in the record's synced data too, so that a later viewer's pairing
/// has them. The result holds what changed; empty when nothing did.
pub(super) fn take_effect_data(entity: &mut Entity) -> Vec<EntityDataItem> {
    let type_id = entity.base.type_id;
    let (changes, data) = {
        let EntityKind::Mob(mob) = &mut entity.kind else {
            return Vec::new();
        };
        let changes = mob.living.effects.take_data_changes();
        (changes, mob.living.effects.data().clone())
    };
    let mut items = Vec::new();
    if let Some(index) = entity_index(type_id, "DATA_SHARED_FLAGS_ID") {
        let old = match entity.base.data.get(index) {
            Some(DataValue::Byte(flags)) => flags.cast_signed(),
            _ => 0,
        };
        let mut flags = old;
        // `updateGlowingStatus` asks `isCurrentlyGlowing`: the effect or the entity's own tag.
        for (bit, on) in [
            (5, data.invisible),
            (6, data.glowing || entity.base.glowing),
        ] {
            if on {
                flags |= 1 << bit;
            } else {
                flags &= !(1 << bit);
            }
        }
        if flags != old {
            entity
                .base
                .data
                .set_typed(type_id, index, DataValue::Byte(flags.cast_unsigned()));
            items.push(EntityDataItem {
                index,
                value: EntityDataValue::Byte(flags.cast_unsigned()),
            });
        }
    }
    if let Some(particles) = changes.particles
        && let Some(index) = entity_index(type_id, "DATA_EFFECT_PARTICLES")
    {
        let value = EntityDataValue::Particles(
            particles
                .into_iter()
                .map(|particle| match particle {
                    EffectParticle::Colored(argb) => ParticleOptions::EntityEffect(argb),
                    EffectParticle::Simple(id) => {
                        ParticleOptions::Simple(i32::try_from(id).unwrap_or(0))
                    }
                })
                .collect(),
        );
        if let Some(bytes) = stored_bytes(&value) {
            entity.base.data.set_encoded(type_id, index, bytes);
        }
        items.push(EntityDataItem { index, value });
    }
    if let Some(ambient) = changes.ambient
        && let Some(index) = entity_index(type_id, "DATA_EFFECT_AMBIENCE_ID")
    {
        entity
            .base
            .data
            .set_typed(type_id, index, DataValue::Boolean(ambient));
        items.push(EntityDataItem {
            index,
            value: EntityDataValue::Boolean(ambient),
        });
    }
    items
}

/// The bytes the record keeps for `value` ([`DataValue::Encoded`]): its wire form without
/// the serializer id.
fn stored_bytes(value: &EntityDataValue) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    value.encode(&mut bytes).ok()?;
    let mut rest: &[u8] = &bytes;
    VarInt::decode(&mut rest).ok()?;
    Some(rest.to_vec())
}

/// `getAttributesToSync` of the mob `entity`, drained: the `update_attributes` an update sends
/// with the names it holds, `None` when nothing is dirty (or the record is not a mob).
pub(super) fn take_dirty_attributes(entity: &mut Entity) -> Option<(Bytes, Vec<String>)> {
    let id = entity.base.id;
    let EntityKind::Mob(mob) = &mut entity.kind else {
        return None;
    };
    let (names, attributes) = dirty_attribute_names(&mut mob.living.attributes);
    if attributes.is_empty() {
        return None;
    }
    let packet = encode(&UpdateAttributes {
        entity_id: VarInt(id),
        attributes,
    })?;
    Some((packet, names))
}

/// The attributes of [`take_dirty_attributes`] stay dirty: no update ran this tick.
pub(super) fn keep_dirty_attributes(entity: &mut Entity, names: &[String]) {
    if let EntityKind::Mob(mob) = &mut entity.kind {
        for name in names {
            mob.living.attributes.mark_for_sync(name);
        }
    }
}

/// `detectEquipmentUpdates` of the mob `entity`: the `set_equipment` of every slot that differs
/// from the last stacks sent (empty ones included), which become the current ones; `None`
/// when nothing changed.
pub(super) fn equipment_changes(entity: &mut Entity) -> Option<Bytes> {
    let id = entity.base.id;
    let EntityKind::Mob(mob) = &mut entity.kind else {
        return None;
    };
    let state = &mut mob.mob;
    let mut changed = Vec::new();
    for slot in SLOTS {
        let current = state.equipment.get(slot);
        if current != state.last_sent_equipment.get(slot) {
            changed.push((slot, current.clone()));
            state.last_sent_equipment.set(slot, current.clone());
        }
    }
    if changed.is_empty() {
        return None;
    }
    encode(&SetEquipment {
        entity_id: VarInt(id),
        entries: changed
            .iter()
            .map(|(slot, stack)| EquipmentEntry {
                slot: slot_ordinal(*slot),
                stack: sanitized(stack),
            })
            .collect(),
    })
}

/// `set_equipment` of every slot of `mob`, the empty ones too.
pub(super) fn all_equipment(id: i32, mob: &Mob) -> Option<Bytes> {
    let entries: Vec<_> = SLOTS
        .iter()
        .map(|slot| (*slot, mob.mob.equipment.get(*slot).clone()))
        .collect();
    equipment_packet(id, &entries)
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

/// The pairing's `set_equipment`: the non-empty slots in slot order; `None` without any.
fn equipment_packet(entity_id: i32, equipment: &[(EquipmentSlot, ItemStack)]) -> Option<Bytes> {
    if equipment.is_empty() {
        return None;
    }
    encode(&SetEquipment {
        entity_id: VarInt(entity_id),
        entries: equipment
            .iter()
            .map(|(slot, stack)| EquipmentEntry {
                slot: slot_ordinal(*slot),
                stack: sanitized(stack),
            })
            .collect(),
    })
}
