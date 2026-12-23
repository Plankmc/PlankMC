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
use plank_protocol::types::{EncodedStack, VarInt};
use tracing::warn;
use uuid::Uuid;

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
    let base = &entity.base;
    let values: Vec<(u8, DataValue)> = base
        .data
        .values()
        .iter()
        .filter(|(index, value)| !is_default(base.type_id, *index, value))
        .cloned()
        .collect();
    let mut pairing = Pairing {
        head_yaw: Some(mob.mob.body.head_yaw),
        ..Pairing::default()
    };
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
    // Paper (spike X0): the first update after the pairing repeats the data and the
    // attributes behind its position sync.
    pairing.dirty_on_add = true;
    let equipped: Vec<(EquipmentSlot, ItemStack)> = SLOTS
        .iter()
        .map(|slot| (*slot, mob.mob.equipment.get(*slot).clone()))
        .filter(|(_, stack)| !stack.is_empty())
        .collect();
    if let Some(packet) = equipment_packet(base.id, &equipped) {
        pairing.packets.push(packet);
    }
    pairing.detected_equipment =
        unsent_equipment(mob).and_then(|changed| changes_packet(base.id, &changed));
    // M11b (design D11): `set_passengers` of the mob as a vehicle in its pairing; the
    // packet of its vehicle carries that vehicle's full passenger list and is added by
    // the tracker at pairing time.
    pairing.passengers.clone_from(&base.passenger_ids);
    pairing.vehicle = base.vehicle;
    if !base.passenger_ids.is_empty()
        && let Some(packet) = encode(&SetPassengers {
            vehicle: VarInt(base.id),
            passengers: base.passenger_ids.iter().copied().map(VarInt).collect(),
        })
    {
        pairing.packets.push(packet);
    }
    // Tracking review 1: the pairing ends with the leash link when the mob is leashed; the
    // tracker resolves the holder to its entity id at pairing time.
    // `Warden.getAddEntityPacket`: 1 while it emerges, asked at each pairing of the synched
    // pose, which a death replaces.
    if matches!(mob.species, Species::Warden(_)) {
        let emerging = entity_index(base.type_id, "DATA_POSE").and_then(|slot| base.data.get(slot))
            == Some(&DataValue::Int(WardenPose::Emerging.id()));
        pairing.spawn_data = Some(i32::from(emerging));
    }
    pairing.leash_holder = mob
        .mob
        .leash
        .as_ref()
        .and_then(plank_game::entity::leash::LeashData::holder);
    Some(EntityView {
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
        data: wire_values(base.type_id, &values),
        data_dirty: base.data.is_dirty(),
        range,
        is_item: false,
        pairing,
    })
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
/// (`LivingEntity.updateDataBeforeSync`): the particle list (index 10), the ambience (index
/// 11) and the invisibility and glowing bits of the shared flags (index 0), taken from the
/// effects after their tick. Empty when nothing changed.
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
    if let Some(index) = plank_game::entity::data::index(type_id, "DATA_SHARED_FLAGS_ID") {
        let old = match entity.base.data.get(index) {
            Some(DataValue::Byte(flags)) => flags.cast_signed(),
            _ => 0,
        };
        let mut flags = old;
        for (bit, on) in [(5, data.invisible), (6, data.glowing)] {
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
                .set(index, DataValue::Byte(flags.cast_unsigned()));
            items.push(EntityDataItem {
                index,
                value: EntityDataValue::Byte(flags.cast_unsigned()),
            });
        }
    }
    if let Some(particles) = changes.particles {
        items.push(EntityDataItem {
            index: 10,
            value: EntityDataValue::Particles(
                particles
                    .into_iter()
                    .map(|particle| match particle {
                        EffectParticle::Colored(argb) => ParticleOptions::EntityEffect(argb),
                        EffectParticle::Simple(id) => {
                            ParticleOptions::Simple(i32::try_from(id).unwrap_or(0))
                        }
                    })
                    .collect(),
            ),
        });
    }
    if let Some(ambient) = changes.ambient {
        items.push(EntityDataItem {
            index: 11,
            value: EntityDataValue::Boolean(ambient),
        });
    }
    items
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
    let changed = unsent_equipment(mob)?;
    for (slot, current) in &changed {
        mob.mob.last_sent_equipment.set(*slot, current.clone());
    }
    changes_packet(id, &changed)
}

/// The slots of `mob` that differ from the last stacks sent, `None` when none does.
fn unsent_equipment(mob: &Mob) -> Option<Vec<(EquipmentSlot, ItemStack)>> {
    let changed: Vec<_> = SLOTS
        .iter()
        .filter(|slot| mob.mob.equipment.get(**slot) != mob.mob.last_sent_equipment.get(**slot))
        .map(|slot| (*slot, mob.mob.equipment.get(*slot).clone()))
        .collect();
    (!changed.is_empty()).then_some(changed)
}

/// `set_equipment` of the changed slots, the emptied ones included.
fn changes_packet(id: i32, changed: &[(EquipmentSlot, ItemStack)]) -> Option<Bytes> {
    encode(&SetEquipment {
        entity_id: VarInt(id),
        entries: changed
            .iter()
            .map(|(slot, stack)| EquipmentEntry {
                slot: slot_ordinal(*slot),
                stack: encoded(stack),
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

/// A stack's wire form (`ItemStack.OPTIONAL_STREAM_CODEC`).
fn encoded(stack: &ItemStack) -> EncodedStack {
    match plank_items::wire::encode_optional_stack(stack) {
        Ok(bytes) => EncodedStack::from_wire(bytes),
        Err(e) => {
            warn!("mob equipment stack {stack:?} could not be encoded: {e}");
            EncodedStack::EMPTY
        }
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
                stack: encoded(stack),
            })
            .collect(),
    })
}
