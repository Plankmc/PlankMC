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

/// The version's synchronized registry entries, in network id order, read from the
/// official server jar at startup. Resolved on read, so a [`GameData`] built before the
/// install still serves its other fields; reading this part before the install panics
/// (see [`registry::registry_data_tables`]). Dereferences to the installed table.
#[derive(Debug, Clone, Copy)]
pub struct RegistryData {
    version: GameVersion,
}

impl std::ops::Deref for RegistryData {
    type Target = [(&'static str, &'static [(&'static str, &'static str)])];

    fn deref(&self) -> &Self::Target {
        registry::registry_data_tables(self.version)
    }
}

impl IntoIterator for RegistryData {
    type Item = &'static (&'static str, &'static [(&'static str, &'static str)]);
    type IntoIter =
        std::slice::Iter<'static, (&'static str, &'static [(&'static str, &'static str)])>;

    fn into_iter(self) -> Self::IntoIter {
        registry::registry_data_tables(self.version).iter()
    }
}

impl IntoIterator for &RegistryData {
    type Item = &'static (&'static str, &'static [(&'static str, &'static str)]);
    type IntoIter =
        std::slice::Iter<'static, (&'static str, &'static [(&'static str, &'static str)])>;

    fn into_iter(self) -> Self::IntoIter {
        registry::registry_data_tables(self.version).iter()
    }
}

/// The version's context number provider tables, read from the official server jar at
/// startup. Resolved on read like [`RegistryData`]; dereferences to the installed tables.
#[derive(Debug, Clone, Copy)]
pub struct ContextProviders {
    version: GameVersion,
}

impl std::ops::Deref for ContextProviders {
    type Target = providers::Tables;

    fn deref(&self) -> &Self::Target {
        providers::tables(self.version)
    }
}

/// The version's enchantment providers, read from the official server jar at startup.
/// Resolved on read like [`RegistryData`]; dereferences to the installed entries.
#[derive(Debug, Clone, Copy)]
pub struct EnchantmentProviders {
    version: GameVersion,
}

impl std::ops::Deref for EnchantmentProviders {
    type Target = [(&'static str, &'static str)];

    fn deref(&self) -> &Self::Target {
        enchantment_providers::providers(self.version)
    }
}

impl IntoIterator for EnchantmentProviders {
    type Item = &'static (&'static str, &'static str);
    type IntoIter = std::slice::Iter<'static, (&'static str, &'static str)>;

    fn into_iter(self) -> Self::IntoIter {
        enchantment_providers::providers(self.version).iter()
    }
}

impl IntoIterator for &EnchantmentProviders {
    type Item = &'static (&'static str, &'static str);
    type IntoIter = std::slice::Iter<'static, (&'static str, &'static str)>;

    fn into_iter(self) -> Self::IntoIter {
        enchantment_providers::providers(self.version).iter()
    }
}

/// The version's worldgen tables, read from the official server jar at startup.
/// Resolved on read like [`RegistryData`]; dereferences to the installed tables.
#[derive(Debug, Clone, Copy)]
pub struct Worldgen {
    version: GameVersion,
}

impl std::ops::Deref for Worldgen {
    type Target = worldgen::Tables;

    fn deref(&self) -> &Self::Target {
        worldgen::tables(self.version)
    }
}

/// Every version-selected data set of one [`GameVersion`].
#[derive(Debug)]
pub struct GameData {
    /// The version this data belongs to.
    pub version: GameVersion,
    /// The version's worldgen registries. Resolved on read; panics when read before
    /// the worldgen data was installed.
    pub worldgen: Worldgen,
    /// The version's synchronized registry entries, in network id order. Resolved on
    /// read; panics when read before the registry data was installed.
    pub registry_data: RegistryData,
    /// The version's context number providers. Resolved on read; panics when read
    /// before the provider data was installed.
    pub context_providers: ContextProviders,
    /// The version's enchantment providers. Resolved on read; panics when read before
    /// the provider data was installed.
    pub enchantment_providers: EnchantmentProviders,
}

static DATA_26_3: OnceLock<GameData> = OnceLock::new();
static DATA_26_4: OnceLock<GameData> = OnceLock::new();

impl GameData {
    /// The data of `version`, built on first use. Every part is resolved on read and
    /// panics when read before `version`'s jar data was installed: the
    /// [`worldgen`](GameData::worldgen), [`registry_data`](GameData::registry_data),
    /// [`context_providers`](GameData::context_providers) and
    /// [`enchantment_providers`](GameData::enchantment_providers) parts all come from the
    /// official server jar.
    pub fn get(version: GameVersion) -> &'static GameData {
        let slot = match version {
            GameVersion::V26_3 => &DATA_26_3,
            GameVersion::V26_4 => &DATA_26_4,
        };
        slot.get_or_init(|| GameData::build(version))
    }

    fn build(version: GameVersion) -> Self {
        Self {
            version,
            worldgen: Worldgen { version },
            registry_data: RegistryData { version },
            context_providers: ContextProviders { version },
            enchantment_providers: EnchantmentProviders { version },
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

/// A thread's version selection, restored when it drops (see [`select_version`]).
#[derive(Debug)]
#[must_use = "the selection ends when the guard drops"]
pub struct VersionSelection(Option<GameVersion>);

impl Drop for VersionSelection {
    fn drop(&mut self) {
        THREAD_VERSION.with(|cell| cell.set(self.0));
    }
}

/// Selects `version` on this thread until the returned guard drops: [`with_version`] for a
/// scope that outlives one call (a server start pins its own threads this way).
pub fn select_version(version: GameVersion) -> VersionSelection {
    let previous = THREAD_VERSION.with(|cell| cell.replace(Some(version)));
    VersionSelection(previous)
}

/// Selects `version` on this thread for the rest of its life: a worker thread inherits the
/// version of the server that started it.
pub fn keep_version(version: GameVersion) {
    THREAD_VERSION.with(|cell| cell.set(Some(version)));
}

/// Runs `f` with `version`'s data selected on this thread, restoring the previous selection
/// afterwards. Parallel tests are independent; a cached table built inside `f` keeps its
/// version because each version has its own cache.
pub fn with_version<R>(version: GameVersion, f: impl FnOnce() -> R) -> R {
    let _selection = select_version(version);
    f()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Installs both releases' worldgen tables read from the official server jars into
    /// this copy of the crate (see the worldgen tests for why the install is local and
    /// field by field).
    fn install() {
        for version in crate::game_version::ALL {
            let release =
                plank_mojang::game_version(version.release_name()).expect("a listed release");
            let loaded = plank_mojang::testing::assets_for(release)
                .expect("official server jar")
                .registry_data()
                .expect("registry data");
            let read = loaded.worldgen;
            worldgen::install_worldgen(
                version,
                worldgen::WorldgenData {
                    noise_settings: read.noise_settings,
                    density_functions: read.density_functions,
                    noises: read.noises,
                    multi_noise_biome_source_parameter_lists: read
                        .multi_noise_biome_source_parameter_lists,
                    material_rules: read.material_rules,
                    material_conditions: read.material_conditions,
                    carvers: read.carvers,
                    features: read.features,
                    placed_features: read.placed_features,
                    processor_lists: read.processor_lists,
                    structures: read.structures,
                    structure_sets: read.structure_sets,
                    template_pools: read.template_pools,
                    biome_generation_settings: read.biome_generation_settings,
                },
            );
        }
    }

    #[test]
    fn every_version_has_its_own_data() {
        install();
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
        install();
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
