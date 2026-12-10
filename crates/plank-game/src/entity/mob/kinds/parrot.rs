//! `minecraft:parrot` (M11d SK-M seam, tranche C): the species data and its hook table.
//! PR implements the kind here (variant, taming, shoulder riding, goals) and flips
//! `Species::has_runtime_codec` when it is done.
use plank_nbt::Compound;

use crate::entity::data::SynchedData;

/// `Parrot`'s fields. PR adds the variant; the tame and shoulder data come with the
/// tamable base and `shoulder.rs`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ParrotData {}

impl ParrotData {
    /// `readAdditionalSaveData`'s species part (none yet).
    pub fn load(&mut self, nbt: &Compound) {
        let _ = nbt;
    }

    /// `addAdditionalSaveData`'s species part (none yet).
    pub fn save(&self, out: &mut Compound) {
        let _ = out;
    }
}

/// `Parrot`'s hooks: PR overrides only the hooks it implements.
pub struct Hooks;

impl super::d1::Hooks for Hooks {}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &[];

/// The synched values the record decides.
pub fn sync_data(type_id: i32, data: &ParrotData, synched: &mut SynchedData) {
    let _ = (type_id, data, synched);
}
