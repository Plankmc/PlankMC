//! `minecraft:axolotl` (M11d SK-M seam, tranche D): the species data and its hook table.
//! AX implements the kind here (variant, playing dead, bucket) and flips
//! `Species::has_runtime_codec` when it is done.
use plank_nbt::Compound;

use crate::entity::data::SynchedData;

/// `Axolotl`'s fields. AX adds the variant, playing-dead and from-bucket fields.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AxolotlData {}

impl AxolotlData {
    /// `readAdditionalSaveData`'s species part (none yet).
    pub fn load(&mut self, nbt: &Compound) {
        let _ = nbt;
    }

    /// `addAdditionalSaveData`'s species part (none yet).
    pub fn save(&self, out: &mut Compound) {
        let _ = out;
    }
}

/// `Axolotl`'s hooks: AX overrides only the hooks it implements.
pub struct Hooks;

impl super::d1::Hooks for Hooks {}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &[];

/// The synched values the record decides.
pub fn sync_data(type_id: i32, data: &AxolotlData, synched: &mut SynchedData) {
    let _ = (type_id, data, synched);
}
