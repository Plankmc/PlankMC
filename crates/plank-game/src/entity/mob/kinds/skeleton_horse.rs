//! `minecraft:skeleton_horse` (M11d SK-M seam, tranche A): the species data and its hook
//! table. HC implements the kind here and flips `Species::has_runtime_codec` when it is
//! done.
use plank_nbt::Compound;

use super::abstract_horse::HorseData;
use crate::entity::data::SynchedData;

/// `SkeletonHorse`'s fields.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SkeletonHorseData {
    /// `AbstractHorse`'s fields.
    pub horse: HorseData,
}

impl SkeletonHorseData {
    /// `readAdditionalSaveData`'s species part (none yet).
    pub fn load(&mut self, nbt: &Compound) {
        self.horse.load(nbt);
    }

    /// `addAdditionalSaveData`'s species part (none yet).
    pub fn save(&self, out: &mut Compound) {
        self.horse.save(out);
    }
}

/// `SkeletonHorse`'s hooks: HC overrides only the hooks it implements.
pub struct Hooks;

impl super::d1::Hooks for Hooks {}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &[];

/// The synched values the record decides.
pub fn sync_data(type_id: i32, data: &SkeletonHorseData, synched: &mut SynchedData) {
    let _ = (type_id, data, synched);
}
