//! `minecraft:mooshroom` (M11d SK-M seam, tranche E): the species data and its hook table.
//! DM implements the kind here (variant, stew effects, shearing) and flips
//! `Species::has_runtime_codec` when it is done.
//!
//! The mushroom cow will share the cow base; the existing cow species and codec are
//! untouched.
use plank_nbt::Compound;

use crate::entity::data::SynchedData;

/// `Mooshroom`'s fields. DM adds the variant and the suspicious stew effects.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MooshroomData {}

impl MooshroomData {
    /// `readAdditionalSaveData`'s species part (none yet).
    pub fn load(&mut self, nbt: &Compound) {
        let _ = nbt;
    }

    /// `addAdditionalSaveData`'s species part (none yet).
    pub fn save(&self, out: &mut Compound) {
        let _ = out;
    }
}

/// `Mooshroom`'s hooks: DM overrides only the hooks it implements.
pub struct Hooks;

impl super::d1::Hooks for Hooks {}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &[];

/// The synched values the record decides.
pub fn sync_data(type_id: i32, data: &MooshroomData, synched: &mut SynchedData) {
    let _ = (type_id, data, synched);
}
