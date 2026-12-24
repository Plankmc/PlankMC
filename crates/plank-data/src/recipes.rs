//! The vanilla recipes: every entry of the built-in data pack's `recipe` folder,
//! read from the official server jar at startup and installed with
//! [`install_recipes`].
//!
//! The slot is a hand-over in compact form only: installing packs all entries, in
//! registry order, into the one deflate block [`crate::packed`] writes (a few
//! dozen kilobytes for a whole release) and drops the plain texts at once. Only
//! that block stays in memory until `plank_game` streams the entries back out of
//! it — at start-up to validate them without decoding a manager (an idle server
//! carries no decoded recipes), and at the first use to build the manager, after
//! which [`take_recipes`] has freed the block. A server installs and reads only
//! the recipes of the version it runs.
//!
//! The entries are held in registry (identifier) order, the order the recipe
//! indices are assigned in; the installer keeps the order it is given, which the
//! loader sorts. The tables exist once per supported version and are selected by
//! [`crate::GameVersion`]: a server running one release crafts that release's recipes.

use std::sync::Mutex;

use crate::GameVersion;

/// One version's hand-over slot: the compact recipe block awaiting its decode
/// or validation, if any.
type Slot = Mutex<Option<Vec<u8>>>;

/// The guard of one hand-over slot.
type SlotGuard<'a> = std::sync::MutexGuard<'a, Option<Vec<u8>>>;

/// The packed recipes read from the official server jar, one hand-over slot per
/// version. The lock is taken only to install, to take the block out, and to
/// borrow it for a validation pass, never to look a recipe up (the decoded
/// manager serves every lookup once built).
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
/// registry order given, packed into their one compact block; the plain texts
/// are dropped here. Idempotent while a block is handed over: the first install
/// wins. Returns whether this call installed them.
pub fn install_recipes(version: GameVersion, entries: Vec<(String, String)>) -> bool {
    let mut slot = lock(installed_slot(version));
    if slot.is_some() {
        return false;
    }
    let block = crate::packed::pack_entries(entries)
        .unwrap_or_else(|error| panic!("packing the recipes of {}: {error}", version.family()));
    *slot = Some(block);
    true
}

/// Takes the installed compact recipe block of `version` out of the slot: the
/// caller streams the entries out of it, decodes its manager, and drops the
/// block. `None` when no recipes of `version` await decoding (never installed,
/// freed already, or this version's jar was read without its recipes).
pub fn take_recipes(version: GameVersion) -> Option<Vec<u8>> {
    lock(installed_slot(version)).take()
}

/// Whether a compact recipe block of `version` awaits in the slot.
pub fn recipes_installed(version: GameVersion) -> bool {
    lock(installed_slot(version)).is_some()
}

/// Runs `f` on the compact recipe block of `version` while holding its slot
/// lock (so no install or take can interleave), without taking the block out:
/// the start-up validation streams the entries out of the block and leaves it
/// in place for the first decode. `None` when no block awaits.
pub fn with_recipe_block<R>(version: GameVersion, f: impl FnOnce(&[u8]) -> R) -> Option<R> {
    let slot = lock(installed_slot(version));
    slot.as_deref().map(f)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The plain entries of `version` as read from its official server jar.
    fn jar_entries(version: GameVersion) -> Vec<(String, String)> {
        let release = plank_mojang::game_version(version.release_name()).expect("a listed release");
        plank_mojang::testing::assets_for(release)
            .expect("official server jar")
            .registry_data()
            .expect("registry data")
            .recipes
    }

    #[test]
    fn recipes_round_trip_through_the_compact_block_in_registry_order() {
        for version in crate::game_version::ALL {
            let entries = jar_entries(version);
            assert!(install_recipes(version, entries.clone()));
            assert!(recipes_installed(version), "{version}");
            let block = take_recipes(version).expect("installed");
            // The slot is emptied by the take, and the block is far smaller
            // than the plain texts it replaces (half a megabyte and more).
            assert!(!recipes_installed(version), "{version}");
            assert!(take_recipes(version).is_none(), "{version}");
            let plain_bytes: usize = entries.iter().map(|(id, text)| id.len() + text.len()).sum();
            assert!(
                block.len() * 10 < plain_bytes,
                "{version}: block of {} bytes for {plain_bytes} plain bytes",
                block.len()
            );
            let unpacked: Vec<(String, String)> = crate::packed::unpack_entries(&block)
                .collect::<Result<_, _>>()
                .unwrap();
            assert_eq!(unpacked, entries, "{version}");
            let expected = match version {
                GameVersion::V26_3 => 2042,
                GameVersion::V26_4 => 2107,
            };
            assert_eq!(unpacked.len(), expected, "{version} recipes");
            assert!(
                unpacked.windows(2).all(|w| w[0].0 < w[1].0),
                "{version} order"
            );
            // The brewing folder precedes `brewing_stand`: `/` sorts before `_`.
            let brewing = unpacked
                .iter()
                .rposition(|(id, _)| id.starts_with("minecraft:brewing/"))
                .unwrap();
            let stand = unpacked
                .iter()
                .position(|(id, _)| *id == "minecraft:brewing_stand")
                .unwrap();
            assert!(brewing < stand, "{version}");
            let stick = unpacked
                .iter()
                .find(|(id, _)| id == "minecraft:stick")
                .map(|(_, text)| text.as_str())
                .unwrap();
            assert!(stick.contains(r#""id":"minecraft:stick""#), "{stick}");
            assert!(stick.contains(r#""count":4"#), "{stick}");
            let calcite = unpacked
                .iter()
                .any(|(id, _)| id == "minecraft:calcite_pillar");
            assert_eq!(calcite, version == GameVersion::V26_4, "{version}");
        }
    }
}
