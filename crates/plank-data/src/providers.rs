//! Context number providers (M9b design D36): the `minecraft:context_int_provider` and
//! `minecraft:context_float_provider` registries and the predicates they name.
//!
//! 26.3 moved several tables into data: compost chances (the `compostable` item component),
//! furnace fuel (`cooking_fuel`: burn time and speed multiplier) and brewing fuel
//! (`brewing_fuel`: uses and speed multiplier) name entries of these registries, which compute a
//! number from the loot context (the furnace's, composter's or brewing stand's block state and a
//! random). The entries are read from the official server jar at startup and installed with
//! [`install_context_providers`]; each table holds its entries as minified JSON, as the data
//! pack writes them. `plank_game::providers` decodes and evaluates them.
//!
//! The tables exist once per supported version and are selected by [`crate::GameVersion`].

use crate::GameVersion;
use std::sync::OnceLock;

/// One version's context provider tables, each sorted by id (byte order).
#[derive(Debug)]
pub struct Tables {
    /// `minecraft:context_int_provider` entries.
    pub int_providers: &'static [(&'static str, &'static str)],
    /// `minecraft:context_float_provider` entries.
    pub float_providers: &'static [(&'static str, &'static str)],
    /// The `minecraft:predicate` entries the providers name.
    pub predicates: &'static [(&'static str, &'static str)],
}

/// The context provider tables read from the official server jar, one slot per version.
static INSTALLED: [OnceLock<Tables>; 2] = [OnceLock::new(), OnceLock::new()];

fn installed_slot(version: GameVersion) -> &'static OnceLock<Tables> {
    match version {
        GameVersion::V26_3 => &INSTALLED[0],
        GameVersion::V26_4 => &INSTALLED[1],
    }
}

fn leak_entries(
    entries: impl IntoIterator<Item = (String, String)>,
) -> &'static [(&'static str, &'static str)] {
    let mut entries: Vec<(&'static str, &'static str)> = entries
        .into_iter()
        .map(|(id, json)| {
            (
                Box::leak(id.into_boxed_str()) as &'static str,
                Box::leak(json.into_boxed_str()) as &'static str,
            )
        })
        .collect();
    entries.sort_by(|a, b| a.0.cmp(b.0));
    Box::leak(entries.into_boxed_slice())
}

/// Installs the context provider tables of `version` read from its official server jar:
/// int providers, float providers and the predicates they name, each `(id, JSON)` sorted
/// by id. Idempotent: the first install wins. Returns whether this call installed them.
pub fn install_context_providers(
    version: GameVersion,
    int_providers: impl IntoIterator<Item = (String, String)>,
    float_providers: impl IntoIterator<Item = (String, String)>,
    predicates: impl IntoIterator<Item = (String, String)>,
) -> bool {
    let tables = Tables {
        int_providers: leak_entries(int_providers),
        float_providers: leak_entries(float_providers),
        predicates: leak_entries(predicates),
    };
    installed_slot(version).set(tables).is_ok()
}

/// The context provider tables installed for `version`, if the jar data has been installed.
pub fn installed_context_providers(version: GameVersion) -> Option<&'static Tables> {
    installed_slot(version).get()
}

/// The context provider tables of `version`, read from the official server jar and
/// installed at startup.
///
/// # Panics
/// Panics when `version`'s provider data has not been installed yet.
pub fn tables(version: GameVersion) -> &'static Tables {
    installed_context_providers(version).unwrap_or_else(|| {
        crate::registry::panic_not_installed(&format!(
            "the context provider tables of {}",
            version.family()
        ))
    })
}

/// The context provider tables of the version this server runs.
pub fn current_tables() -> &'static Tables {
    tables(crate::game_data::current())
}
fn find(table: &'static [(&'static str, &'static str)], id: &str) -> Option<&'static str> {
    table
        .binary_search_by(|(entry, _)| entry.cmp(&id))
        .ok()
        .map(|index| table[index].1)
}

/// The JSON of the `minecraft:context_int_provider` entry `id` (e.g. `minecraft:cooking/time_coal`).
pub fn int_provider(id: &str) -> Option<&'static str> {
    find(current_tables().int_providers, id)
}

/// The JSON of the `minecraft:context_float_provider` entry `id`.
pub fn float_provider(id: &str) -> Option<&'static str> {
    find(current_tables().float_providers, id)
}

/// The JSON of the predicate `id` (only the predicates the providers name are kept).
pub fn predicate(id: &str) -> Option<&'static str> {
    find(current_tables().predicates, id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v26_3() -> &'static Tables {
        tables(GameVersion::V26_3)
    }

    /// Installs both releases' provider tables read from the official server jars into
    /// this copy of the crate (in this crate's tests the copy plank-mojang installs into
    /// is a different one, as in the registry tests).
    fn install() {
        for version in crate::game_version::ALL {
            let release =
                plank_mojang::game_version(version.release_name()).expect("a listed release");
            let loaded = plank_mojang::testing::assets_for(release)
                .expect("official server jar")
                .registry_data()
                .expect("registry data");
            install_context_providers(
                version,
                loaded.providers.int_providers,
                loaded.providers.float_providers,
                loaded.providers.predicates,
            );
        }
    }

    #[test]
    fn tables_are_sorted_for_lookup() {
        install();
        for version in crate::game_version::ALL {
            let tables = tables(version);
            for table in [
                tables.int_providers,
                tables.float_providers,
                tables.predicates,
            ] {
                assert!(table.windows(2).all(|w| w[0].0 < w[1].0), "{version}");
                for (id, json) in table {
                    assert!(id.starts_with("minecraft:"), "{id}");
                    assert_eq!(find(table, id), Some(*json));
                }
            }
        }
    }

    #[test]
    fn provider_spot_values() {
        install();
        assert_eq!(v26_3().int_providers.len(), 26);
        assert_eq!(v26_3().float_providers.len(), 4);
        assert_eq!(int_provider("minecraft:brewing/uses_default"), Some("20"));
        assert_eq!(
            int_provider("minecraft:compostable/always_add_one"),
            Some("1")
        );
        assert_eq!(
            int_provider("minecraft:cooking/fast_burn_time_reduction_factor"),
            Some("2")
        );
        assert_eq!(
            float_provider("minecraft:brewing/speed_default"),
            Some("1.0")
        );
        assert_eq!(
            float_provider("minecraft:cooking/fast_speed_multiplier"),
            Some("2.0")
        );
        let coal = int_provider("minecraft:cooking/time_coal").unwrap();
        assert!(coal.contains(r#""type":"minecraft:div""#) && coal.contains(r#""left":1600"#));
        let low = int_provider("minecraft:compostable/low").unwrap();
        assert!(low.contains(r#""type":"minecraft:number_dispatcher""#));
        assert!(low.contains(r#""weight":30"#) && low.contains(r#""weight":70"#));
        assert!(int_provider("minecraft:cooking/time_unknown").is_none());
        assert!(float_provider("minecraft:brewing/uses_default").is_none());
    }

    #[test]
    fn only_named_predicates_are_kept() {
        install();
        assert_eq!(v26_3().predicates.len(), 1);
        let fast = predicate("minecraft:block/fast_cooking").unwrap();
        assert!(fast.contains(r#""type":"minecraft:match_block""#));
        assert!(fast.contains("minecraft:smoker") && fast.contains("minecraft:blast_furnace"));
        assert!(predicate("minecraft:tool/can_shear").is_none());
    }
}
