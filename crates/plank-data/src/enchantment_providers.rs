//! Enchantment providers (M11e): the `minecraft:enchantment_provider` registry - the
//! enchantments a mob's equipment or a raid raider's weapon gets from a named provider.
//!
//! The entries are read from the official server jar at startup and installed with
//! [`install_enchantment_providers`]; the table holds each entry as minified JSON, as the
//! data pack writes it. `plank_game::enchant::provider` decodes and applies them.
//!
//! The table exists once per supported version and is selected by [`crate::GameVersion`].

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

/// The `minecraft:enchantment_provider` entries of `version`: `(id, JSON)`, sorted by id,
/// read from the official server jar and installed at startup.
///
/// # Panics
/// Panics when `version`'s provider data has not been installed yet.
pub fn providers(version: GameVersion) -> &'static [(&'static str, &'static str)] {
    installed_enchantment_providers(version).unwrap_or_else(|| {
        crate::registry::panic_not_installed(&format!(
            "the enchantment providers of {}",
            version.family()
        ))
    })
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Installs both releases' enchantment providers read from the official server jars
    /// into this copy of the crate (see the provider tests for why the install is local).
    fn install() {
        for version in crate::game_version::ALL {
            let release =
                plank_mojang::game_version(version.release_name()).expect("a listed release");
            let loaded = plank_mojang::testing::assets_for(release)
                .expect("official server jar")
                .registry_data()
                .expect("registry data");
            install_enchantment_providers(version, loaded.providers.enchantment_providers);
        }
    }

    #[test]
    fn providers_are_sorted_with_spot_values() {
        install();
        for version in crate::game_version::ALL {
            let table = providers(version);
            assert_eq!(table.len(), 7, "{version}");
            assert!(table.windows(2).all(|w| w[0].0 < w[1].0), "{version}");
            assert_eq!(
                table.first().map(|(id, _)| *id),
                Some("minecraft:enderman_loot_drop")
            );
            assert_eq!(
                table.last().map(|(id, _)| *id),
                Some("minecraft:raid/vindicator_post_wave_5")
            );
            for (id, json) in table {
                assert!(id.starts_with("minecraft:"), "{id}");
                assert_eq!(provider(id), Some(*json), "{version} {id}");
            }
        }
        let vindicator = provider("minecraft:raid/vindicator").unwrap();
        assert!(vindicator.contains(r#""enchantment":"minecraft:sharpness""#));
        assert!(vindicator.contains(r#""level":1"#));
        let equipment = provider("minecraft:mob_spawn_equipment").unwrap();
        assert!(equipment.contains(r#""type":"minecraft:by_cost_with_difficulty""#));
        assert!(
            equipment.contains(r#""min_cost":5"#) && equipment.contains(r#""max_cost_span":17"#)
        );
        assert!(provider("minecraft:unknown").is_none());
    }
}
