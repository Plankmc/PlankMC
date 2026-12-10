//! `minecraft:nautilus` (M11d SK-M seam, tranche E): the species data and its hook table.
//! NT implements the kind here (dash, riding) and flips `Species::has_runtime_codec` when
//! it is done.
//!
//! The M11c1 `zombie_nautilus` stays its own C1 species with its own variant; this file is
//! the living nautilus only.
use plank_nbt::Compound;

use crate::entity::data::SynchedData;

/// `Nautilus`'s fields. NT adds the dash state and the shared nautilus base's fields.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NautilusData {}

impl NautilusData {
    /// `readAdditionalSaveData`'s species part (none yet).
    pub fn load(&mut self, nbt: &Compound) {
        let _ = nbt;
    }

    /// `addAdditionalSaveData`'s species part (none yet).
    pub fn save(&self, out: &mut Compound) {
        let _ = out;
    }
}

/// `Nautilus`'s hooks: NT overrides only the hooks it implements.
pub struct Hooks;

impl super::d1::Hooks for Hooks {}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &[];

/// The synched values the record decides.
pub fn sync_data(type_id: i32, data: &NautilusData, synched: &mut SynchedData) {
    let _ = (type_id, data, synched);
}
