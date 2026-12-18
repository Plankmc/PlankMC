//! One accessor for the per-version game data (ADR 0030 amendment A1, stage D1).
//!
//! Every data set Plank decodes from embedded JSON exists once per supported
//! [`GameVersion`]: [`GameData::get`] returns one version's set. The engine keeps one
//! canonical id space (the newest tables), while the data a session reads is selected by its
//! version, so 26.3 mode runs the 26.3 worldgen data even after the canonical tables flip.
//!
//! A server serves one version per process, installed once with [`install`]; [`current`] is
//! what the free lookup functions across the workspace read. Tests that need another
//! version's data wrap the call in [`with_version`] (a thread-local override, so parallel
//! tests do not interfere).

use std::cell::Cell;
use std::sync::OnceLock;

use crate::game_version::GameVersion;
use crate::{enchantment_providers, providers, registry, worldgen};

/// Every version-selected data set of one [`GameVersion`].
#[derive(Debug)]
pub struct GameData {
    /// The version this data belongs to.
    pub version: GameVersion,
    /// The version's worldgen registries.
    pub worldgen: &'static worldgen::Tables,
    /// The version's synchronized registry entries, in network id order.
    pub registry_data: &'static [(&'static str, &'static [(&'static str, &'static str)])],
    /// The version's context number providers.
    pub context_providers: &'static providers::Tables,
    /// The version's enchantment providers.
    pub enchantment_providers: &'static [(&'static str, &'static str)],
}

static DATA_26_3: OnceLock<GameData> = OnceLock::new();
static DATA_26_4: OnceLock<GameData> = OnceLock::new();

/// The same sets built before `version`'s registry data was installed from the jar: their
/// registry table is empty and they are only served until the install, so a call made
/// before the install never freezes an empty table into [`GameData::get`]'s slot.
static EARLY_DATA_26_3: OnceLock<GameData> = OnceLock::new();
static EARLY_DATA_26_4: OnceLock<GameData> = OnceLock::new();

impl GameData {
    /// The data of `version`, built on first use. Until `version`'s synchronized registry
    /// data is installed from the jar, the set carries an empty registry table (see
    /// `EARLY_DATA` above); after the install the full set is served.
    pub fn get(version: GameVersion) -> &'static GameData {
        let (slot, early) = match version {
            GameVersion::V26_3 => (&DATA_26_3, &EARLY_DATA_26_3),
            GameVersion::V26_4 => (&DATA_26_4, &EARLY_DATA_26_4),
        };
        if registry::synced_installed(version) {
            slot.get_or_init(|| GameData::build(version, registry::registry_data_tables(version)))
        } else {
            early.get_or_init(|| GameData::build(version, &[]))
        }
    }

    fn build(
        version: GameVersion,
        registry_data: &'static [(&'static str, &'static [(&'static str, &'static str)])],
    ) -> Self {
        Self {
            version,
            worldgen: worldgen::tables(version),
            registry_data,
            context_providers: providers::tables(version),
            enchantment_providers: enchantment_providers::providers(version),
        }
    }

    /// The data of the version this server runs.
    pub fn current() -> &'static GameData {
        Self::get(current())
    }
}

static SERVER_VERSION: OnceLock<GameVersion> = OnceLock::new();

thread_local! {
    static THREAD_VERSION: Cell<Option<GameVersion>> = const { Cell::new(None) };
}

/// Installs the version the process serves. The first call wins; later calls are ignored
/// because a running server keeps one version.
pub fn install(version: GameVersion) {
    let _ = SERVER_VERSION.set(version);
}

/// The installed server version, if [`install`] ran.
pub fn installed() -> Option<GameVersion> {
    SERVER_VERSION.get().copied()
}

/// The version whose data the current thread reads: its [`with_version`] override, else the
/// installed server version, else the build's default.
pub fn current() -> GameVersion {
    THREAD_VERSION
        .with(Cell::get)
        .or_else(installed)
        .unwrap_or_default()
}

/// A value cached once per served version: one slot per [`GameVersion`]. A table built from
/// version-selected data must use this and not a single `OnceLock`, since one process can
/// serve both versions (a test switches with [`with_version`]).
#[derive(Debug)]
pub struct PerVersion<T> {
    slots: [std::sync::OnceLock<T>; 2],
}

impl<T> PerVersion<T> {
    /// Empty slots.
    pub const fn new() -> Self {
        Self {
            slots: [std::sync::OnceLock::new(), std::sync::OnceLock::new()],
        }
    }

    /// The running version's slot, set by `f` on first use.
    pub fn get_or_init(&self, f: impl FnOnce() -> T) -> &T {
        match current() {
            GameVersion::V26_3 => self.slots[0].get_or_init(f),
            GameVersion::V26_4 => self.slots[1].get_or_init(f),
        }
    }

    /// The running version's value, if it was built.
    pub fn get(&self) -> Option<&T> {
        match current() {
            GameVersion::V26_3 => self.slots[0].get(),
            GameVersion::V26_4 => self.slots[1].get(),
        }
    }
}

impl<T> Default for PerVersion<T> {
    fn default() -> Self {
        Self::new()
    }
}

/// Runs `f` with `version`'s data selected on this thread, restoring the previous selection
/// afterwards. Parallel tests are independent; a cached table built inside `f` keeps its
/// version because each version has its own cache.
pub fn with_version<R>(version: GameVersion, f: impl FnOnce() -> R) -> R {
    struct Restore(Option<GameVersion>);
    impl Drop for Restore {
        fn drop(&mut self) {
            THREAD_VERSION.with(|cell| cell.set(self.0));
        }
    }
    let previous = THREAD_VERSION.with(|cell| cell.replace(Some(version)));
    let _restore = Restore(previous);
    f()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_version_has_its_own_data() {
        for version in crate::game_version::ALL {
            let data = GameData::get(version);
            assert_eq!(data.version, version);
            assert_eq!(
                data.worldgen.template_pools.len(),
                worldgen::tables(version).template_pools.len()
            );
            assert_eq!(
                std::ptr::from_ref(GameData::get(version)),
                std::ptr::from_ref(data)
            );
        }
    }

    #[test]
    fn current_defaults_to_the_default_version() {
        // No install and no override in this test thread.
        assert_eq!(current(), GameVersion::default());
        with_version(GameVersion::V26_4, || {
            assert_eq!(current(), GameVersion::V26_4);
        });
        assert_eq!(current(), GameVersion::default());
    }

    #[test]
    fn selection_changes_the_worldgen_tables() {
        let plains = "minecraft:plains";
        let settings_26_3 = with_version(GameVersion::V26_3, || {
            worldgen::biome_generation_settings(plains)
        });
        let settings_26_4 = with_version(GameVersion::V26_4, || {
            worldgen::biome_generation_settings(plains)
        });
        assert!(settings_26_3.is_some());
        assert!(settings_26_4.is_some());
        assert_eq!(
            settings_26_3,
            worldgen::find(
                worldgen::tables(GameVersion::V26_3).biome_generation_settings,
                plains
            )
        );
        assert_eq!(
            settings_26_4,
            worldgen::find(
                worldgen::tables(GameVersion::V26_4).biome_generation_settings,
                plains
            )
        );
    }

    /// One slot per version, whichever version asks first.
    #[test]
    fn per_version_keeps_one_slot_per_version() {
        let value: PerVersion<u32> = PerVersion::new();
        assert_eq!(
            with_version(GameVersion::V26_3, || *value.get_or_init(|| 3)),
            3
        );
        assert_eq!(
            with_version(GameVersion::V26_4, || *value.get_or_init(|| 4)),
            4
        );
        assert_eq!(
            with_version(GameVersion::V26_3, || *value.get_or_init(|| 99)),
            3
        );
        assert_eq!(
            with_version(GameVersion::V26_4, || *value.get_or_init(|| 99)),
            4
        );
        assert_eq!(
            with_version(GameVersion::V26_3, || value.get().copied()),
            Some(3)
        );
    }
}
