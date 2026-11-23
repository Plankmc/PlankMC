//! The attribute map (M10 design D21): instances per the entity type's default supplier,
//! modifiers by id with the three operations in vanilla's order, clamping, permanent vs
//! transient modifiers, a dirty set and the sync set for syncable attributes in vanilla's
//! order; NBT `attributes`.
//!
//! W0 stub: no instances (values are the definitions' defaults) and the stub codec.

use std::collections::BTreeMap;

use plank_nbt::Compound;

use super::AttributeModifier;
use super::definitions::default_value;
use crate::living::RawKeys;

/// The key of the attribute map.
pub const KEY: &str = "attributes";

/// `AttributeInstance`.
#[derive(Debug, Clone, PartialEq)]
pub struct AttributeInstance {
    /// The base value.
    pub base: f64,
    /// Modifiers by id (permanent ones are saved).
    pub modifiers: Vec<(AttributeModifier, bool)>,
}

/// `AttributeMap`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AttributeMap {
    instances: BTreeMap<String, AttributeInstance>,
    dirty: Vec<String>,
    raw: RawKeys,
}

impl AttributeMap {
    /// A player's map (`Player.createAttributes`).
    pub fn for_player() -> Self {
        Self::default()
    }

    /// `getValue` of `name`.
    pub fn value(&self, name: &str) -> f64 {
        self.instances
            .get(name)
            .map_or_else(|| default_value(name), |instance| instance.base)
    }

    /// `getBaseValue` of `name`.
    pub fn base(&self, name: &str) -> f64 {
        self.value(name)
    }

    /// `setBaseValue` of `name`.
    pub fn set_base(&mut self, name: &str, base: f64) {
        let _ = (name, base);
    }

    /// `addTransientModifier` (`permanent` false) or `addPermanentModifier` on `name`.
    pub fn add_modifier(&mut self, name: &str, modifier: AttributeModifier, permanent: bool) {
        let _ = (name, modifier, permanent);
    }

    /// `removeModifier(id)` on `name`; `true` when it was there.
    pub fn remove_modifier(&mut self, name: &str, id: &str) -> bool {
        let _ = (name, id);
        false
    }

    /// The syncable attributes changed since the last call, in vanilla's order.
    pub fn take_dirty(&mut self) -> Vec<String> {
        std::mem::take(&mut self.dirty)
    }

    /// Reads `attributes` (stub: kept as loaded).
    pub fn from_nbt(nbt: &Compound) -> Self {
        Self {
            raw: RawKeys::read(nbt, &[KEY]),
            ..Self::default()
        }
    }

    /// Writes `attributes` (stub: as loaded).
    pub fn write_nbt(&self, out: &mut Compound) {
        self.raw.write(out);
    }
}
