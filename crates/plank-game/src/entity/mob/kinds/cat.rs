//! `minecraft:cat` (M11d SK-M seam, tranche B): the species data and its hook table.
//! CT implements the kind here (variant, taming, collar, lying and relax state, goals) and
//! flips `Species::has_runtime_codec` when it is done.
use plank_nbt::Compound;

use crate::entity::data::SynchedData;

/// `Cat`'s fields. CT adds the tame data, variant, collar and lying/relax fields.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CatData {}

impl CatData {
    /// `readAdditionalSaveData`'s species part (none yet).
    pub fn load(&mut self, nbt: &Compound) {
        let _ = nbt;
    }

    /// `addAdditionalSaveData`'s species part (none yet).
    pub fn save(&self, out: &mut Compound) {
        let _ = out;
    }
}

/// `Cat`'s hooks: CT overrides only the hooks it implements.
pub struct Hooks;

impl super::d1::Hooks for Hooks {}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &[];

/// The synched values the record decides.
pub fn sync_data(type_id: i32, data: &CatData, synched: &mut SynchedData) {
    let _ = (type_id, data, synched);
}
