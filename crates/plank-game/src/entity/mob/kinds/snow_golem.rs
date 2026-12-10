//! `minecraft:snow_golem` (M11d SK-M seam, tranche D): the species data and its hook
//! table. IG implements the kind here (pumpkin, shooting, shear) and flips
//! `Species::has_runtime_codec` when it is done.
use plank_nbt::Compound;

use crate::entity::data::SynchedData;

/// `SnowGolem`'s fields. IG adds the pumpkin flag.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SnowGolemData {}

impl SnowGolemData {
    /// `readAdditionalSaveData`'s species part (none yet).
    pub fn load(&mut self, nbt: &Compound) {
        let _ = nbt;
    }

    /// `addAdditionalSaveData`'s species part (none yet).
    pub fn save(&self, out: &mut Compound) {
        let _ = out;
    }
}

/// `SnowGolem`'s hooks: IG overrides only the hooks it implements.
pub struct Hooks;

impl super::d1::Hooks for Hooks {}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &[];

/// The synched values the record decides.
pub fn sync_data(type_id: i32, data: &SnowGolemData, synched: &mut SynchedData) {
    let _ = (type_id, data, synched);
}
