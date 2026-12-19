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

use std::sync::OnceLock;

use crate::GameVersion;

/// The enchantment provider tables read from the official server jar, one slot per version.
static INSTALLED: [OnceLock<&'static [(&'static str, &'static str)]>; 2] =
    [OnceLock::new(), OnceLock::new()];

fn installed_slot(
    version: GameVersion,
) -> &'static OnceLock<&'static [(&'static str, &'static str)]> {
    match version {
        GameVersion::V26_3 => &INSTALLED[0],
        GameVersion::V26_4 => &INSTALLED[1],
    }
}

/// Installs the `minecraft:enchantment_provider` entries of `version` read from its
/// official server jar, `(id, JSON)` sorted by id. Idempotent: the first install wins.
/// Returns whether this call installed them.
pub fn install_enchantment_providers(
    version: GameVersion,
    providers: impl IntoIterator<Item = (String, String)>,
) -> bool {
    let mut providers: Vec<(&'static str, &'static str)> = providers
        .into_iter()
        .map(|(id, json)| {
            (
                Box::leak(id.into_boxed_str()) as &'static str,
                Box::leak(json.into_boxed_str()) as &'static str,
            )
        })
        .collect();
    providers.sort_by(|a, b| a.0.cmp(b.0));
    let providers: &'static [(&'static str, &'static str)] =
        Box::leak(providers.into_boxed_slice());
    installed_slot(version).set(providers).is_ok()
}

/// The enchantment providers installed for `version`, if the jar data has been installed.
pub fn installed_enchantment_providers(
    version: GameVersion,
) -> Option<&'static [(&'static str, &'static str)]> {
    installed_slot(version).get().copied()
}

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
