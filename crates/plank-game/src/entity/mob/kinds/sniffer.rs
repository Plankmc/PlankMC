//! `minecraft:sniffer` (M11d SK-M seam, tranche E): the species data and its hook table.
//! SN implements the kind here (state, digging, goals) and flips
//! `Species::has_runtime_codec` when it is done.
use plank_nbt::Compound;

use crate::entity::data::SynchedData;

/// `Sniffer`'s fields. SN adds the state and the seed-drop tick.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SnifferData {}

impl SnifferData {
    /// `readAdditionalSaveData`'s species part (none yet).
    pub fn load(&mut self, nbt: &Compound) {
        let _ = nbt;
    }

    /// `addAdditionalSaveData`'s species part (none yet).
    pub fn save(&self, out: &mut Compound) {
        let _ = out;
    }
}

/// `Sniffer`'s hooks: SN overrides only the hooks it implements.
pub struct Hooks;

impl super::d1::Hooks for Hooks {}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &[];

/// The synched values the record decides.
pub fn sync_data(type_id: i32, data: &SnifferData, synched: &mut SynchedData) {
    let _ = (type_id, data, synched);
}
