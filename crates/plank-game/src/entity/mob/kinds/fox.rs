//! `minecraft:fox` (M11d SK-M seam, tranche C): the species data and its hook table.
//! FO implements the kind here (variant, trusted entities, sleeping, sitting, crouching,
//! goals) and flips `Species::has_runtime_codec` when it is done.
use plank_nbt::Compound;

use crate::entity::data::SynchedData;

/// `Fox`'s fields. FO adds the variant, trusted-entity, sleeping, sitting and crouching
/// fields.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FoxData {}

impl FoxData {
    /// `readAdditionalSaveData`'s species part (none yet).
    pub fn load(&mut self, nbt: &Compound) {
        let _ = nbt;
    }

    /// `addAdditionalSaveData`'s species part (none yet).
    pub fn save(&self, out: &mut Compound) {
        let _ = out;
    }
}

/// `Fox`'s hooks: FO overrides only the hooks it implements.
pub struct Hooks;

impl super::d1::Hooks for Hooks {}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &[];

/// The synched values the record decides.
pub fn sync_data(type_id: i32, data: &FoxData, synched: &mut SynchedData) {
    let _ = (type_id, data, synched);
}
