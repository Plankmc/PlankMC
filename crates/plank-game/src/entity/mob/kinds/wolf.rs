//! `minecraft:wolf` (M11d SK-M seam, tranche B): the species data and its hook table.
//! WF implements the kind here (variant, taming, collar, anger, goals) and flips
//! `Species::has_runtime_codec` when it is done.
use plank_nbt::Compound;

use crate::entity::data::SynchedData;

/// `Wolf`'s fields. WF adds the tame data, variant, collar, anger and health fields.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WolfData {}

impl WolfData {
    /// `readAdditionalSaveData`'s species part (none yet).
    pub fn load(&mut self, nbt: &Compound) {
        let _ = nbt;
    }

    /// `addAdditionalSaveData`'s species part (none yet).
    pub fn save(&self, out: &mut Compound) {
        let _ = out;
    }
}

/// `Wolf`'s hooks: WF overrides only the hooks it implements.
pub struct Hooks;

impl super::d1::Hooks for Hooks {}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &[];

/// The synched values the record decides.
pub fn sync_data(type_id: i32, data: &WolfData, synched: &mut SynchedData) {
    let _ = (type_id, data, synched);
}
