//! The vanilla recipes: every entry of the built-in data pack's `recipe` folder,
//! read from the official server jar at startup and installed with
//! [`install_recipes`]; each entry is kept as the minified JSON the data pack writes
//! until `plank_game` decodes the recipe manager from them. The slot is a hand-over
//! only: [`take_recipes`] removes the entries again, so once the manager of a
//! version is decoded its raw text is freed and only the manager stays in memory.
//! A server installs (and reads) only the recipes of the version it runs.
//!
//! The entries are held in registry (identifier) order, the order the recipe
//! indices are assigned in; the installer keeps the order it is given, which the
//! loader sorts. The tables exist once per supported version and are selected by
//! [`crate::GameVersion`]: a server running one release crafts that release's recipes.

use std::sync::Mutex;

use crate::GameVersion;

/// One version's hand-over slot: the recipe texts awaiting their decode, if any.
type Slot = Mutex<Option<Vec<(String, String)>>>;

/// The guard of one hand-over slot.
type SlotGuard<'a> = std::sync::MutexGuard<'a, Option<Vec<(String, String)>>>;

/// The recipes read from the official server jar, one hand-over slot per version.
/// The lock is taken only to install and to take the entries out, never to look a
/// recipe up (the decoded manager serves every lookup).
static INSTALLED: [Slot; 2] = [Mutex::new(None), Mutex::new(None)];

fn installed_slot(version: GameVersion) -> &'static Slot {
    match version {
        GameVersion::V26_3 => &INSTALLED[0],
        GameVersion::V26_4 => &INSTALLED[1],
    }
}

/// Locks `slot`, recovering its contents if a holder panicked while holding it.
fn lock(slot: &Slot) -> SlotGuard<'_> {
    slot.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Installs the recipes of `version` read from its official server jar, in the
/// registry order given. Idempotent while a set is handed over: the first install
/// wins. Returns whether this call installed them.
pub fn install_recipes(version: GameVersion, entries: Vec<(String, String)>) -> bool {
    let mut slot = lock(installed_slot(version));
    if slot.is_some() {
        return false;
    }
    *slot = Some(entries);
    true
}

/// Takes the installed recipes of `version` out of the slot, freeing the slot:
/// the caller decodes its manager from them and drops the text. `None` when no
/// recipes of `version` await decoding (never installed, freed already, or this
/// version's jar was read without its recipes).
pub fn take_recipes(version: GameVersion) -> Option<Vec<(String, String)>> {
    lock(installed_slot(version)).take()
}

/// Whether recipes of `version` await decoding in the slot.
pub fn recipes_installed(version: GameVersion) -> bool {
    lock(installed_slot(version)).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Installs both releases' recipes read from the official server jars into
    /// this copy of the crate (in this crate's tests the copy plank-mojang installs
    /// into is a different one, as in the trade tests), and takes them back out
    /// per version, as the decoder does.
    fn take(version: GameVersion) -> Vec<(String, String)> {
        let release = plank_mojang::game_version(version.name()).expect("a listed release");
        let loaded = plank_mojang::testing::assets_for(release)
            .expect("official server jar")
            .registry_data()
            .expect("registry data");
        assert!(install_recipes(version, loaded.recipes));
        take_recipes(version).expect("installed")
    }

    #[test]
    fn recipes_come_from_the_jar_in_registry_order() {
        for version in crate::game_version::ALL {
            let entries = take(version);
            let expected = match version {
                GameVersion::V26_3 => 2042,
                GameVersion::V26_4 => 2107,
            };
            assert_eq!(entries.len(), expected, "{version} recipes");
            assert!(
                entries.windows(2).all(|w| w[0].0 < w[1].0),
                "{version} order"
            );
            for (id, json) in &entries {
                assert!(id.starts_with("minecraft:"), "{id}");
                let parsed: serde_json::Value = serde_json::from_str(json).unwrap();
                assert!(parsed.is_object(), "{id}");
            }
            // The brewing folder precedes `brewing_stand`: `/` sorts before `_`.
            let brewing = entries
                .iter()
                .rposition(|(id, _)| id.starts_with("minecraft:brewing/"))
                .unwrap();
            let stand = entries
                .iter()
                .position(|(id, _)| *id == "minecraft:brewing_stand")
                .unwrap();
            assert!(brewing < stand, "{version}");
            // The slot is emptied by the take: the text is handed over once.
            assert!(!recipes_installed(version), "{version}");
            assert!(take_recipes(version).is_none(), "{version}");
        }
        // The stick recipe makes four sticks in both releases. (Read back through
        // a second install: the first hand-over freed its text.)
        for version in crate::game_version::ALL {
            let entries = take(version);
            let stick = entries
                .iter()
                .find(|(id, _)| id == "minecraft:stick")
                .map(|(_, json)| json.as_str())
                .unwrap();
            assert!(stick.contains(r#""id":"minecraft:stick""#), "{stick}");
            assert!(stick.contains(r#""count":4"#), "{stick}");
            let calcite = entries
                .iter()
                .any(|(id, _)| id == "minecraft:calcite_pillar");
            assert_eq!(calcite, version == GameVersion::V26_4, "{version}");
        }
    }
}
