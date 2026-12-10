//! `minecraft:panda` (M11d SK-M seam, tranche D): the species data and its hook table.
//! PN implements the kind here (genes, variants, goals) and flips
//! `Species::has_runtime_codec` when it is done.
use plank_nbt::Compound;

use crate::entity::data::SynchedData;

/// `Panda`'s fields. PN adds the main and hidden genes and the counters.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PandaData {}

impl PandaData {
    /// `readAdditionalSaveData`'s species part (none yet).
    pub fn load(&mut self, nbt: &Compound) {
        let _ = nbt;
    }

    /// `addAdditionalSaveData`'s species part (none yet).
    pub fn save(&self, out: &mut Compound) {
        let _ = out;
    }
}

/// `Panda`'s hooks: PN overrides only the hooks it implements.
pub struct Hooks;

impl super::d1::Hooks for Hooks {}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &[];

/// The synched values the record decides.
pub fn sync_data(type_id: i32, data: &PandaData, synched: &mut SynchedData) {
    let _ = (type_id, data, synched);
}
