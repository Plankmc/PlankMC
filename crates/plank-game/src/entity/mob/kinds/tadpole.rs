//! `minecraft:tadpole` (M11d SK-M seam, tranche C): the species data and its hook table.
//! FR implements the kind here (age, age-locked, brain, growth into a frog) and flips
//! `Species::has_runtime_codec` when it is done; AX adds its bucket later.
use plank_nbt::Compound;

use crate::entity::data::SynchedData;

/// `Tadpole`'s fields. FR adds the age and age-locked fields of the fish base.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TadpoleData {}

impl TadpoleData {
    /// `readAdditionalSaveData`'s species part (none yet).
    pub fn load(&mut self, nbt: &Compound) {
        let _ = nbt;
    }

    /// `addAdditionalSaveData`'s species part (none yet).
    pub fn save(&self, out: &mut Compound) {
        let _ = out;
    }
}

/// `Tadpole`'s hooks: FR overrides only the hooks it implements.
pub struct Hooks;

impl super::d1::Hooks for Hooks {}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &[];

/// The synched values the record decides.
pub fn sync_data(type_id: i32, data: &TadpoleData, synched: &mut SynchedData) {
    let _ = (type_id, data, synched);
}
