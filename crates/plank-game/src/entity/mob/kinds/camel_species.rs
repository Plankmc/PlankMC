//! `minecraft:camel` (M11d SK-M seam, tranche B): the species data and its hook table.
//! RD implements the riding parts and HA the horse base; both flip
//! `Species::has_runtime_codec` when they are done.
//!
//! The M11c1 camel base in [`super::camel`] is shared with the camel husk. Splitting its
//! state into this species is cross-cutting, so it is deferred: this file is a neutral stub
//! and `camel.rs` and the camel husk stay untouched.
use plank_nbt::Compound;

use crate::entity::data::SynchedData;

/// `Camel`'s fields. The camel base's state moves here when its split lands.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CamelData {}

impl CamelData {
    /// `readAdditionalSaveData`'s species part (none yet).
    pub fn load(&mut self, nbt: &Compound) {
        let _ = nbt;
    }

    /// `addAdditionalSaveData`'s species part (none yet).
    pub fn save(&self, out: &mut Compound) {
        let _ = out;
    }
}

/// `Camel`'s hooks: RD and HA override only the hooks they implement.
pub struct Hooks;

impl super::d1::Hooks for Hooks {}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &[];

/// The synched values the record decides.
pub fn sync_data(type_id: i32, data: &CamelData, synched: &mut SynchedData) {
    let _ = (type_id, data, synched);
}
