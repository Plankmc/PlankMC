//! `minecraft:turtle` (M11d SK-M seam, tranche C): the species data and its hook table.
//! TT implements the kind here (home position, egg flags, goals) and flips
//! `Species::has_runtime_codec` when it is done.
use plank_nbt::Compound;

use crate::entity::data::SynchedData;

/// `Turtle`'s fields. TT adds the home position and the egg flags.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TurtleData {}

impl TurtleData {
    /// `readAdditionalSaveData`'s species part (none yet).
    pub fn load(&mut self, nbt: &Compound) {
        let _ = nbt;
    }

    /// `addAdditionalSaveData`'s species part (none yet).
    pub fn save(&self, out: &mut Compound) {
        let _ = out;
    }
}

/// `Turtle`'s hooks: TT overrides only the hooks it implements.
pub struct Hooks;

impl super::d1::Hooks for Hooks {}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &[];

/// The synched values the record decides.
pub fn sync_data(type_id: i32, data: &TurtleData, synched: &mut SynchedData) {
    let _ = (type_id, data, synched);
}
