//! `minecraft:trader_llama` (M11d SK-M seam, tranche A): the species data and its hook
//! table. LL implements the kind here and flips `Species::has_runtime_codec` when it is
//! done.
//!
//! The trader has its own hook table (it is not the llama's), so the llama's overrides do
//! not leak into it; its despawn delay and goals are added when LL implements it.
use plank_nbt::Compound;

use super::llama::LlamaData;
use crate::entity::data::SynchedData;

/// `TraderLlama`'s fields: the llama. LL adds the despawn delay and its own fields.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TraderLlamaData {
    /// `Llama`'s fields.
    pub llama: LlamaData,
}

impl TraderLlamaData {
    /// `readAdditionalSaveData`'s species part (none yet).
    pub fn load(&mut self, nbt: &Compound) {
        self.llama.load(nbt);
    }

    /// `addAdditionalSaveData`'s species part (none yet).
    pub fn save(&self, out: &mut Compound) {
        self.llama.save(out);
    }
}

/// `TraderLlama`'s hooks: LL overrides only the hooks it implements.
pub struct Hooks;

impl super::d1::Hooks for Hooks {}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &[];

/// The synched values the record decides.
pub fn sync_data(type_id: i32, data: &TraderLlamaData, synched: &mut SynchedData) {
    super::llama::sync_data(type_id, &data.llama, synched);
}
