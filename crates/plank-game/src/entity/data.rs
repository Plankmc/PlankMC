//! Synched entity data (M10 design D12): the per-class layout (index, serializer id, default)
//! from the data probe, the current values and their dirty bits, so trackers send the right
//! indices for every kind, static ones included.
//!
//! W0 stub: the values and dirty bits exist; the layouts come with ES (W1) from W0-A's
//! `entity_data.json`.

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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DataSlot {
    /// The index.
    pub index: u8,
    /// The `minecraft:entity_data_serializer` id.
    pub serializer: i32,
}

/// The layout of the class of the type with registry id `type_id`, slots ascending.
pub fn layout(type_id: i32) -> Option<&'static [DataSlot]> {
    let _ = type_id;
    None
}

/// The values of one entity that differ from the class's defaults, with a dirty bit per
/// index (`SynchedEntityData`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SynchedData {
    values: Vec<(u8, DataValue)>,
    dirty: u64,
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

    /// Whether any value is dirty.
    pub const fn is_dirty(&self) -> bool {
        self.dirty != 0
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

    /// Every value set, in index order (the pairing values).
    pub fn values(&self) -> &[(u8, DataValue)] {
        &self.values
    }
}
