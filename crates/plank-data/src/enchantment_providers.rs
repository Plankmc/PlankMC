//! Enchantment providers (M11e): the `minecraft:enchantment_provider` registry - the
//! enchantments a mob's equipment or a raid raider's weapon gets from a named provider.
//!
//! `cargo xtask extract-data` copies every entry from the vanilla data pack into
//! `data/<version>/enchantment_providers.json`; the table here holds each entry as minified
//! JSON, as the data pack writes it. `plank_game::enchant::provider` decodes and applies them.
//!
//! The table exists once per supported version and is selected by [`crate::GameVersion`].

#[rustfmt::skip]
#[path = "generated/enchantment_providers_26_3.rs"]
mod v26_3;
#[rustfmt::skip]
#[path = "generated/enchantment_providers_26_4.rs"]
mod v26_4;

use crate::GameVersion;

/// The `minecraft:enchantment_provider` entries of `version`: `(id, JSON)`, sorted by id.
pub fn providers(version: GameVersion) -> &'static [(&'static str, &'static str)] {
    match version {
        GameVersion::V26_3 => v26_3::PROVIDERS,
        GameVersion::V26_4 => v26_4::PROVIDERS,
    }
}

/// The JSON of the `minecraft:enchantment_provider` entry `id` (e.g. `minecraft:raid/vindicator`),
/// of the version this server runs.
pub fn provider(id: &str) -> Option<&'static str> {
    let table = providers(crate::game_data::current());
    table
        .binary_search_by(|(entry, _)| entry.cmp(&id))
        .ok()
        .map(|index| table[index].1)
}
