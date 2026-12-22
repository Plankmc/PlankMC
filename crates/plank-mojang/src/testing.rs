//! Helpers for the tests of other crates, which need the translations and templates that are
//! not in the repository.
//!
//! The official jar is cached once per test host in `target/mojang-cache/` (or
//! `$PLANK_MOJANG_CACHE`), downloaded and SHA-1 verified on first use, so every test binary of
//! a run shares one copy. [`install`] puts the data into `plank_data`, where the runtime reads
//! it; it is idempotent, so any number of tests may call it.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use anyhow::{Context, Result, anyhow};

use crate::cache::Assets;
use crate::templates::TemplateSelection;
use crate::version::{GameVersion, game_version};

/// The cache folder tests share: `target/mojang-cache` at the workspace root, unless
/// `PLANK_MOJANG_CACHE` names another.
pub fn cache_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("PLANK_MOJANG_CACHE") {
        return PathBuf::from(dir);
    }
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("target")
        .join("mojang-cache")
}

/// The verified official jar for the targeted release, downloaded on first use.
pub fn assets() -> Result<Assets> {
    ensure_locked(crate::version::current())
}

/// The verified official jar for one release, downloaded on first use.
pub fn assets_for(version: &'static GameVersion) -> Result<Assets> {
    ensure_locked(version)
}

/// [`Assets::ensure`] while holding the cache's cross-process lock: one test process
/// downloads the jar, the others wait and then find it verified in the cache.
///
/// The installers below ask for the same releases again and again, and every
/// [`Assets::ensure`] hashes the jar, so each release is opened once per process.
fn ensure_locked(version: &'static GameVersion) -> Result<Assets> {
    static OPENED: Mutex<Vec<Assets>> = Mutex::new(Vec::new());
    let mut opened = OPENED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(assets) = opened.iter().find(|a| a.version().id == version.id) {
        return Ok(assets.clone());
    }
    let dir = cache_dir();
    let assets = with_lock(&dir, || Assets::ensure(version, &dir))??;
    opened.push(assets.clone());
    Ok(assets)
}

/// The cache's lock file, held by a test process while it fetches a jar.
const LOCK_FILE: &str = ".fetch.lock";

/// Runs `f` while this process holds the cache's lock file in `dir`.
///
/// A cold cache has every parallel test process downloading the same 62 MB jar, sharing the
/// link; the download has a 30 s budget for the whole response, so under that load it times
/// out while a single download finishes. The lock is advisory (the file is never written)
/// and released when the holder finishes or exits.
pub(crate) fn with_lock<T>(dir: &Path, f: impl FnOnce() -> T) -> Result<T> {
    use std::fs::OpenOptions;

    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let lock_path = dir.join(LOCK_FILE);
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)
        .with_context(|| format!("opening {}", lock_path.display()))?;
    lock.lock()
        .with_context(|| format!("locking {}", lock_path.display()))?;
    Ok(f())
}

/// Installs the English translation subset into `plank_data::lang`, once. The registry
/// data is installed with it: the command tests that render feedback also resolve registry
/// arguments and read the synchronized registries.
pub fn install_lang() -> Result<()> {
    static INSTALLED: OnceLock<Result<(), String>> = OnceLock::new();
    match INSTALLED.get_or_init(|| install_lang_once().map_err(|error| format!("{error:#}"))) {
        Ok(()) => install_registries(),
        Err(message) => Err(anyhow!("{message}")),
    }
}

fn install_lang_once() -> Result<()> {
    plank_data::lang::install(assets()?.lang_subset()?);
    Ok(())
}

/// Installs the structure templates into `plank_data::worldgen`, once. The worldgen
/// tables are installed first, because which templates to read is selected from them.
/// The registry data is installed with them: the generation tests that place templates
/// also read the synchronized biome registry and the dimension types.
pub fn install_templates() -> Result<()> {
    static INSTALLED: OnceLock<Result<(), String>> = OnceLock::new();
    match INSTALLED.get_or_init(|| install_templates_once().map_err(|error| format!("{error:#}"))) {
        Ok(()) => install_registries(),
        Err(message) => Err(anyhow!("{message}")),
    }
}

fn install_templates_once() -> Result<()> {
    install_worldgen()?;
    for version in plank_data::game_version::ALL {
        let release = game_version(version.name())
            .ok_or_else(|| anyhow!("{} is a listed release", version.name()))?;
        let assets = ensure_locked(release)?;
        let tables = plank_data::worldgen::tables(version);
        let templates = assets.templates(&TemplateSelection {
            features: tables.features,
            template_pools: tables.template_pools,
            structures: tables.structures,
        })?;
        plank_data::worldgen::install_structure_templates_for(version, templates);
    }
    Ok(())
}

/// Installs the synchronized registry data of every supported release into `plank_data`,
/// once. Both releases are read: the canonical tables and the name-keyed translations
/// between the releases need both entry lists. The canonical dimension types come with the
/// canonical release's data.
pub fn install_registries() -> Result<()> {
    static INSTALLED: OnceLock<Result<(), String>> = OnceLock::new();
    match INSTALLED.get_or_init(|| install_registries_once().map_err(|error| format!("{error:#}")))
    {
        Ok(()) => Ok(()),
        Err(message) => Err(anyhow!("{message}")),
    }
}

fn install_registries_once() -> Result<()> {
    for version in plank_data::game_version::ALL {
        let release = game_version(version.name())
            .ok_or_else(|| anyhow!("{} is a listed release", version.name()))?;
        let loaded = ensure_locked(release)?.registry_data()?;
        plank_data::registry::install_synced_registries(version, loaded.synced);
        plank_data::tags::install_tags(version, loaded.tags);
        plank_data::providers::install_context_providers(
            version,
            loaded.providers.int_providers,
            loaded.providers.float_providers,
            loaded.providers.predicates,
        );
        plank_data::enchantment_providers::install_enchantment_providers(
            version,
            loaded.providers.enchantment_providers,
        );
        plank_data::trades::install_trades(version, loaded.trades.trades, loaded.trades.trade_sets);
        plank_data::worldgen::install_worldgen(version, loaded.worldgen);
        plank_data::recipes::install_recipes(version, loaded.recipes);
        plank_data::advancements::install_advancements(version, loaded.advancements);
        install_loot_tables(version, loaded.loot)?;
        if version == plank_data::translation::canonical_version() {
            plank_data::dimension::install_dimension_types(loaded.dimension_types);
        }
    }
    Ok(())
}

/// Installs the context number providers and the enchantment providers of every supported
/// release, once. They are read in the same pass over the jar as the registry data, so
/// this installs that data with them.
pub fn install_providers() -> Result<()> {
    install_registries()
}

/// Installs the worldgen tables of every supported release, once. They are read in the
/// same pass over the jar as the registry data, so this installs that data with them.
pub fn install_worldgen() -> Result<()> {
    install_registries()
}

/// Installs the recipes of every supported release that awaits no decoding yet.
/// They are read in the same pass over the jar as the registry data, so this
/// installs that data with them (once). The recipe hand-over slot is emptied by
/// the decode that takes the recipes out of it, so a test that needs the raw
/// recipes again after that gets them reinstalled here; the server never does.
pub fn install_recipes() -> Result<()> {
    install_registries()?;
    for version in plank_data::game_version::ALL {
        if plank_data::recipes::recipes_installed(version) {
            continue;
        }
        let release = game_version(version.name())
            .ok_or_else(|| anyhow!("{} is a listed release", version.name()))?;
        let loaded = ensure_locked(release)?.registry_data()?;
        plank_data::recipes::install_recipes(version, loaded.recipes);
    }
    Ok(())
}

/// Installs the advancements of every supported release that awaits no decoding
/// yet, as [`install_recipes`] does for the recipes: they are read in the same pass
/// over the jar as the registry data, and the hand-over slot is emptied by the build
/// of the manager that takes them out, so a test that needs the raw advancements
/// again after that gets them reinstalled here; the server never does.
pub fn install_advancements() -> Result<()> {
    install_registries()?;
    for version in plank_data::game_version::ALL {
        reinstall_advancements(version)?;
    }
    Ok(())
}

/// [`install_advancements`] for one release only: a test that builds the manager of
/// one release does not read the other release's jar again for nothing.
pub fn install_advancements_of(version: plank_data::GameVersion) -> Result<()> {
    install_registries()?;
    reinstall_advancements(version)
}

/// Reads `version`'s advancements from its jar and installs them again unless a
/// block awaits in the slot.
fn reinstall_advancements(version: plank_data::GameVersion) -> Result<()> {
    if plank_data::advancements::advancements_installed(version) {
        return Ok(());
    }
    let release = game_version(version.name())
        .ok_or_else(|| anyhow!("{} is a listed release", version.name()))?;
    let loaded = ensure_locked(release)?.registry_data()?;
    plank_data::advancements::install_advancements(version, loaded.advancements);
    Ok(())
}

/// Installs the loot tables and trial spawner configs of one release that await no
/// decoding yet, as [`install_advancements_of`] does for the advancements.
pub fn install_loot_of(version: plank_data::GameVersion) -> Result<()> {
    install_registries()?;
    if plank_data::loot::BLOCK_TABLES.is_installed(version)
        && plank_data::loot::OTHER_TABLES.is_installed(version)
        && plank_data::loot::TRIAL_SPAWNERS.is_installed(version)
    {
        return Ok(());
    }
    let release = game_version(version.name())
        .ok_or_else(|| anyhow!("{} is a listed release", version.name()))?;
    install_loot_tables(version, ensure_locked(release)?.registry_data()?.loot)
}

fn install_loot_tables(
    version: plank_data::GameVersion,
    loot: Option<crate::registry_data::LoadedLoot>,
) -> Result<()> {
    let loot = loot.ok_or_else(|| anyhow!("the loot of {} was not read", version.name()))?;
    plank_data::loot::BLOCK_TABLES.install(version, loot.block_tables);
    plank_data::loot::OTHER_TABLES.install(version, loot.other_tables);
    plank_data::loot::TRIAL_SPAWNERS.install(version, loot.trial_spawners);
    Ok(())
}

/// Installs the translations, the templates and the registry data, once.
pub fn install() -> Result<()> {
    install_lang()?;
    install_templates()?;
    install_registries()
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;

    use super::*;

    /// The cache lock keeps a second holder out until the first one lets go: without it both
    /// sections run at once.
    #[test]
    fn the_cache_lock_serializes_holders() {
        let dir = tempfile::tempdir().unwrap();
        let (first_entered, first_entered_rx) = mpsc::channel();
        let (release, release_rx) = mpsc::channel();
        let first = thread::spawn({
            let dir = dir.path().to_path_buf();
            move || {
                with_lock(&dir, || {
                    first_entered.send(()).unwrap();
                    release_rx.recv().unwrap();
                })
                .unwrap();
            }
        });
        first_entered_rx.recv().unwrap();
        let (second_entered, second_entered_rx) = mpsc::channel();
        let second = thread::spawn({
            let dir = dir.path().to_path_buf();
            move || {
                with_lock(&dir, || second_entered.send(()).unwrap()).unwrap();
            }
        });
        assert!(
            second_entered_rx
                .recv_timeout(Duration::from_millis(200))
                .is_err(),
            "the second holder entered while the first held the lock"
        );
        release.send(()).unwrap();
        second_entered_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("the second holder enters after the first releases");
        first.join().unwrap();
        second.join().unwrap();
    }
}
