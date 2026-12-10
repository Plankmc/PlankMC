//! `minecraft:horse` (M11d SK-M seam, tranche A): the species data and its hook table.
//! HA implements the kind here (attributes, genetics, taming, inventory, riding) and flips
//! `Species::has_runtime_codec` when it is done.
use super::abstract_horse::HorseData;
use crate::entity::data::SynchedData;

/// `Horse`'s hooks: HA overrides only the hooks it implements.
pub struct Hooks;

impl super::d1::Hooks for Hooks {}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &[];

/// The synched values the record decides.
pub fn sync_data(type_id: i32, data: &HorseData, synched: &mut SynchedData) {
    let _ = (type_id, data, synched);
}
