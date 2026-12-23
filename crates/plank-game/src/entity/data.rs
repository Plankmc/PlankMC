//! Synched entity data (M10 design D12): the per-class layout (index, serializer id, default)
//! from the data probe, the current values and their dirty bits, so trackers send the right
//! indices for every kind, static ones included.
//!
//! The layouts are built once from `plank-data`'s entity tables (W0-A's `entity_data.json`):
//! a type's layout is its data class's chain from `Entity` down, with the type's own default
//! overrides applied. Rules look indices up by vanilla's accessor name ([`index`], e.g.
//! `DATA_ITEM`, `DATA_FUSE_ID`) instead of hard-coding them.

use std::sync::OnceLock;

use plank_data::entities::{DataDefault, ENTITY_TYPES, synched_default, synched_layout};
use plank_nbt::Tag;

use super::EntityBase;

/// One value of the synched data, by serializer kind (`EntityDataSerializers`).
#[derive(Debug, Clone, PartialEq)]
pub enum DataValue {
    /// `BYTE`.
    Byte(u8),
    /// `INT`.
    Int(i32),
    /// `FLOAT`.
    Float(f32),
    /// `BOOLEAN`.
    Boolean(bool),
    /// `BLOCK_POS` and friends, `ITEM_STACK`, text: the wire bytes of the value, as encoded
    /// by the owner.
    Encoded(Vec<u8>),
}

/// One slot of a class's layout.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DataSlot {
    /// The index.
    pub index: u8,
    /// The `minecraft:entity_data_serializer` id.
    pub serializer: i32,
    /// Vanilla's accessor name (`DATA_SHARED_FLAGS_ID`, `DATA_ITEM`, ...).
    pub name: &'static str,
    /// The value the type defines the slot with.
    pub default: DataDefault,
}

impl DataSlot {
    /// Whether `value` is this slot's default (encoded values never are).
    pub fn holds_default(&self, value: &DataValue) -> bool {
        match (value, self.default) {
            (DataValue::Byte(v), DataDefault::Byte(d)) => v.cast_signed() == d,
            (DataValue::Int(v), DataDefault::Int(d)) => *v == d,
            (DataValue::Float(v), DataDefault::Float(d)) => v.to_bits() == d.to_bits(),
            (DataValue::Boolean(v), DataDefault::Bool(d)) => *v == d,
            // The `pose` serializer is the pose's id: standing is 0.
            (DataValue::Int(0), DataDefault::Name("standing")) => self.serializer_name() == "pose",
            _ => false,
        }
    }

    /// The wire bytes of this slot's default, for the serializers whose values are kept
    /// encoded; `None` for the others and for defaults without a simple form.
    pub fn default_encoded(&self) -> Option<Vec<u8>> {
        Some(match (self.default, self.serializer_name()) {
            // The `long` serializer is a `VarLong`.
            (DataDefault::Long(v), _) => var_long(v),
            (DataDefault::Vec3(v), "vector3" | "rotations") => float_bytes(&v),
            (DataDefault::Quaternion(v), "quaternion") => float_bytes(&v),
            // A block state id is a `VarInt`, the same bytes for a non-negative value.
            (DataDefault::State(v), "block_state") => var_long(i64::from(v)),
            // The empty stack is its count, 0.
            (DataDefault::Item(_, 0), "item_stack")
            | (DataDefault::Absent, "optional_component") => {
                vec![0]
            }
            (DataDefault::Text(text), "component") => {
                plank_nbt::to_network_bytes(&Tag::String(text.to_owned())).ok()?
            }
            _ => return None,
        })
    }

    /// The serializer's name (`byte`, `item_stack`, ...).
    pub fn serializer_name(&self) -> &'static str {
        usize::try_from(self.serializer)
            .ok()
            .and_then(|i| plank_data::entities::SERIALIZERS.get(i))
            .copied()
            .unwrap_or("")
    }
}

/// Every type's layout, by registry id.
fn layouts() -> &'static [Box<[DataSlot]>] {
    static LAYOUTS: OnceLock<Vec<Box<[DataSlot]>>> = OnceLock::new();
    LAYOUTS.get_or_init(|| {
        (0..ENTITY_TYPES.len())
            .map(|i| {
                let Ok(id) = u16::try_from(i) else {
                    return Box::default();
                };
                synched_layout(id)
                    .into_iter()
                    .map(|field| DataSlot {
                        index: field.index,
                        serializer: i32::from(field.serializer),
                        name: field.name,
                        default: synched_default(id, field.index).unwrap_or(field.default),
                    })
                    .collect()
            })
            .collect()
    })
}

/// The layout of the class of the type with registry id `type_id`, slots ascending.
pub fn layout(type_id: i32) -> Option<&'static [DataSlot]> {
    let i = usize::try_from(type_id).ok()?;
    layouts().get(i).map(|slots| &**slots)
}

/// The slot of the type `type_id` at `index`.
pub fn slot(type_id: i32, index: u8) -> Option<DataSlot> {
    layout(type_id)?.iter().find(|s| s.index == index).copied()
}

/// The index of the slot of the type `type_id` whose vanilla accessor is `name`
/// (`DATA_ITEM`, `DATA_FUSE_ID`, `DATA_HEALTH_ID`, ...).
pub fn index(type_id: i32, name: &str) -> Option<u8> {
    layout(type_id)?
        .iter()
        .find(|s| s.name == name)
        .map(|s| s.index)
}

/// The values of one entity that differ from the class's defaults, with a dirty bit per
/// index (`SynchedEntityData`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SynchedData {
    values: Vec<(u8, DataValue)>,
    dirty: u64,
}

/// The wire form of a vector or a quaternion: its floats, big-endian.
pub(crate) fn float_bytes(values: &[f32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_be_bytes()).collect()
}

/// The synced air supply and custom name of `base`, which loading a record does not set.
pub(crate) fn sync_air_and_name(base: &mut EntityBase) {
    let type_id = base.type_id;
    if let Some(slot) = index(type_id, "DATA_AIR_SUPPLY_ID") {
        base.data.set_typed(type_id, slot, DataValue::Int(base.air));
    }
    if let Some(slot) = index(type_id, "DATA_CUSTOM_NAME") {
        let name = base
            .custom_name
            .as_ref()
            .and_then(|name| plank_nbt::to_network_bytes(name).ok());
        match name {
            Some(mut bytes) => {
                // A present optional.
                bytes.insert(0, 1);
                base.data.set(slot, DataValue::Encoded(bytes));
            }
            None => base.data.reset(slot),
        }
    }
}

/// The `VarLong` encoding of `value`.
pub(crate) fn var_long(value: i64) -> Vec<u8> {
    let mut rest = value.cast_unsigned();
    let mut out = Vec::new();
    loop {
        let low = u8::try_from(rest & 0x7f).unwrap_or(0);
        rest >>= 7;
        if rest == 0 {
            out.push(low);
            return out;
        }
        out.push(low | 0x80);
    }
}

impl SynchedData {
    /// `set`: stores `value` at `index`, marking it dirty when it changed.
    pub fn set(&mut self, index: u8, value: DataValue) {
        match self.values.iter_mut().find(|(i, _)| *i == index) {
            Some((_, old)) if *old == value => return,
            Some((_, old)) => *old = value,
            None => {
                self.values.push((index, value));
                self.values.sort_by_key(|(i, _)| *i);
            }
        }
        self.dirty |= 1 << (index & 63);
    }

    /// The value at `index`, if set.
    pub fn get(&self, index: u8) -> Option<&DataValue> {
        self.values
            .iter()
            .find_map(|(i, v)| (*i == index).then_some(v))
    }

    /// `set` for the type `type_id`: a value equal to the slot's default clears the slot
    /// instead ([`reset`](Self::reset)), so setting a default the entity already holds marks
    /// nothing dirty, as `SynchedEntityData.set` leaves an unchanged value alone and
    /// `getNonDefaultValues` never sends it.
    pub fn set_typed(&mut self, type_id: i32, index: u8, value: DataValue) {
        if slot(type_id, index).is_some_and(|slot| slot.holds_default(&value)) {
            self.reset(index);
        } else {
            self.set(index, value);
        }
    }

    /// [`set_typed`](Self::set_typed) for a float, telling values apart by their bits, so
    /// that `-0.0` and `0.0` differ and a value that is not a number equals itself.
    pub fn set_float(&mut self, type_id: i32, index: u8, value: f32) {
        if let Some(DataValue::Float(old)) = self.get(index) {
            if old.to_bits() == value.to_bits() {
                return;
            }
            // `set` would take the two zeros for the same value.
            if *old == 0.0 && value == 0.0 {
                self.reset(index);
            }
        }
        self.set_typed(type_id, index, DataValue::Float(value));
    }

    /// [`set_typed`](Self::set_typed) for a value kept as its wire bytes.
    pub fn set_encoded(&mut self, type_id: i32, index: u8, bytes: Vec<u8>) {
        let default = slot(type_id, index).and_then(|slot| slot.default_encoded());
        if default.as_ref() == Some(&bytes) {
            self.reset(index);
        } else {
            self.set(index, DataValue::Encoded(bytes));
        }
    }

    /// Marks `index` dirty whether or not its value changed.
    pub const fn mark_dirty(&mut self, index: u8) {
        self.dirty |= 1 << (index & 63);
    }

    /// Clears the value at `index` (back to the class's default), marking it dirty when it
    /// was set.
    pub fn reset(&mut self, index: u8) {
        if let Some(i) = self.values.iter().position(|(slot, _)| *slot == index) {
            self.values.remove(i);
            self.dirty |= 1 << (index & 63);
        }
    }

    /// Whether any value is dirty.
    pub const fn is_dirty(&self) -> bool {
        self.dirty != 0
    }

    /// Whether the value at `index` is dirty.
    pub const fn is_dirty_at(&self, index: u8) -> bool {
        self.dirty & (1 << (index & 63)) != 0
    }

    /// `packDirty`: the dirty values in index order, clearing the bits.
    pub fn pack_dirty(&mut self) -> Vec<(u8, DataValue)> {
        let dirty = std::mem::take(&mut self.dirty);
        self.values
            .iter()
            .filter(|(i, _)| dirty & (1 << (i & 63)) != 0)
            .cloned()
            .collect()
    }

    /// `packDirty` for the type `type_id`: [`pack_dirty`](Self::pack_dirty) plus, for every
    /// dirty slot that was [reset](Self::reset) to its default, the slot's default value, so a
    /// cleared value (a horse leaving its rear, say) is resent to the clients instead of
    /// staying stale. Defaults without a simple form (most optionals, other names) are left out.
    pub fn pack_dirty_typed(&mut self, type_id: i32) -> Vec<(u8, DataValue)> {
        let dirty = self.dirty;
        let mut packed = self.pack_dirty();
        for index in 0..64u8 {
            if dirty & (1 << index) == 0 || packed.iter().any(|(i, _)| *i == index) {
                continue;
            }
            let default = slot(type_id, index).and_then(|slot| match slot.default {
                DataDefault::Byte(v) => Some(DataValue::Byte(v.cast_unsigned())),
                DataDefault::Int(v) => Some(DataValue::Int(v)),
                DataDefault::Float(v) => Some(DataValue::Float(v)),
                DataDefault::Bool(v) => Some(DataValue::Boolean(v)),
                // The `pose` serializer is the pose's id: standing is 0.
                DataDefault::Name("standing") if slot.serializer_name() == "pose" => {
                    Some(DataValue::Int(0))
                }
                _ => slot.default_encoded().map(DataValue::Encoded),
            });
            if let Some(value) = default {
                packed.push((index, value));
            }
        }
        packed.sort_by_key(|(index, _)| *index);
        packed
    }

    /// Every value set, in index order (the pairing values).
    pub fn values(&self) -> &[(u8, DataValue)] {
        &self.values
    }
}
