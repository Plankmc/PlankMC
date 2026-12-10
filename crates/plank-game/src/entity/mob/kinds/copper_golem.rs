//! `minecraft:copper_golem` (M11d SK-M seam, tranche E): the species data and its hook
//! table. CG implements the kind here (weathering, golem state, container use, shear) and
//! flips `Species::has_runtime_codec` when it is done.
use plank_nbt::Compound;

use crate::entity::data::SynchedData;

/// `CopperGolem`'s fields. CG adds the next weathering tick and the weathering state.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CopperGolemData {}

impl CopperGolemData {
    /// `readAdditionalSaveData`'s species part (none yet).
    pub fn load(&mut self, nbt: &Compound) {
        let _ = nbt;
    }

    /// `addAdditionalSaveData`'s species part (none yet).
    pub fn save(&self, out: &mut Compound) {
        let _ = out;
    }
}

/// `CopperGolem`'s hooks: CG overrides only the hooks it implements.
pub struct Hooks;

impl super::d1::Hooks for Hooks {}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &[];

/// The synched values the record decides.
pub fn sync_data(type_id: i32, data: &CopperGolemData, synched: &mut SynchedData) {
    let _ = (type_id, data, synched);
}
