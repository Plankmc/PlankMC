//! The villager trade data: the `minecraft:villager_trade` offers and the
//! `minecraft:trade_set` pools that draw from them.
//!
//! Trades stopped being code in 26.3 and became data of the built-in data pack, so the
//! entries are read from the official server jar at startup and installed with
//! [`install_trades`]; each entry is kept as the minified JSON the data pack writes.
//! `plank_game` decodes them (with the resolved `minecraft:villager_trade` tags this
//! crate already installs) into the trade tables the merchants generate offers from.
//!
//! The tables exist once per supported version and are selected by [`crate::GameVersion`]:
//! a server running one release generates that release's offers.

use std::sync::OnceLock;

use crate::GameVersion;

/// One version's villager trade tables, each sorted by id (byte order).
#[derive(Debug)]
pub struct Tables {
    /// `minecraft:villager_trade` entries: the template of one offer.
    pub trades: &'static [(&'static str, &'static str)],
    /// `minecraft:trade_set` entries: the pools offers are drawn from.
    pub trade_sets: &'static [(&'static str, &'static str)],
}

/// The villager trade tables read from the official server jar, one slot per version.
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

/// Installs the villager trade tables of `version` read from its official server jar:
/// trades and trade sets, each `(id, JSON)` sorted by id. Idempotent: the first install
/// wins. Returns whether this call installed them.
pub fn install_trades(
    version: GameVersion,
    trades: impl IntoIterator<Item = (String, String)>,
    trade_sets: impl IntoIterator<Item = (String, String)>,
) -> bool {
    let tables = Tables {
        trades: leak_entries(trades),
        trade_sets: leak_entries(trade_sets),
    };
    installed_slot(version).set(tables).is_ok()
}

/// The trade tables installed for `version`, if the jar data has been installed.
pub fn installed_trades(version: GameVersion) -> Option<&'static Tables> {
    installed_slot(version).get()
}

/// The trade tables of `version`, read from the official server jar and installed at
/// startup.
///
/// # Panics
/// Panics when `version`'s trade data has not been installed yet.
pub fn tables(version: GameVersion) -> &'static Tables {
    installed_trades(version).unwrap_or_else(|| {
        crate::registry::panic_not_installed(&format!(
            "the villager trade tables of {}",
            version.family()
        ))
    })
}

/// The trade tables of the version this server runs.
pub fn current_tables() -> &'static Tables {
    tables(crate::game_data::current())
}

fn find(table: &'static [(&'static str, &'static str)], id: &str) -> Option<&'static str> {
    table
        .binary_search_by(|(entry, _)| entry.cmp(&id))
        .ok()
        .map(|index| table[index].1)
}

/// The JSON of the `minecraft:villager_trade` entry `id` in the running version.
pub fn trade(id: &str) -> Option<&'static str> {
    find(current_tables().trades, id)
}

/// The JSON of the `minecraft:trade_set` entry `id` in the running version.
pub fn trade_set(id: &str) -> Option<&'static str> {
    find(current_tables().trade_sets, id)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Installs both releases' trade tables read from the official server jars into
    /// this copy of the crate (in this crate's tests the copy plank-mojang installs
    /// into is a different one, as in the provider tests).
    fn install() {
        for version in crate::game_version::ALL {
            let release =
                plank_mojang::game_version(version.release_name()).expect("a listed release");
            let loaded = plank_mojang::testing::assets_for(release)
                .expect("official server jar")
                .registry_data()
                .expect("registry data");
            install_trades(version, loaded.trades.trades, loaded.trades.trade_sets);
        }
    }

    #[test]
    fn trade_tables_come_from_the_jar() {
        install();
        for version in crate::game_version::ALL {
            let tables = tables(version);
            let expected_trades = match version {
                GameVersion::V26_3 => 391,
                GameVersion::V26_4 => 393,
            };
            assert_eq!(tables.trades.len(), expected_trades, "{version} trades");
            assert_eq!(tables.trade_sets.len(), 68, "{version} trade sets");
            for table in [tables.trades, tables.trade_sets] {
                assert!(
                    table.windows(2).all(|w| w[0].0 < w[1].0),
                    "{version} sorted"
                );
                for (id, json) in table {
                    assert!(id.starts_with("minecraft:"), "{id}");
                    assert_eq!(find(table, id), Some(*json));
                }
            }
        }
        // The 26.4-only trades are in the 26.4 tables and not in the 26.3 ones, and the
        // farmer's cake costs three emeralds in 26.3 and one in 26.4.
        let cake_26_3 = tables(GameVersion::V26_3)
            .trades
            .iter()
            .find(|(id, _)| *id == "minecraft:farmer/4/emerald_cake")
            .map(|(_, json)| *json)
            .unwrap();
        assert!(cake_26_3.contains(r#""count":3"#), "{cake_26_3}");
        crate::game_data::with_version(GameVersion::V26_4, || {
            assert!(trade("minecraft:wandering_trader/emerald_icicle").is_some());
            assert!(trade("minecraft:wandering_trader/emerald_ice_crystal").is_some());
            let cake = trade("minecraft:farmer/4/emerald_cake").unwrap();
            assert!(!cake.contains(r#""count":3"#), "{cake}");
        });
        crate::game_data::with_version(GameVersion::V26_3, || {
            assert!(trade("minecraft:wandering_trader/emerald_icicle").is_none());
        });
    }
}
