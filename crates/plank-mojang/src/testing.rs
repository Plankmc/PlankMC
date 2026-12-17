//! Helpers for the tests of other crates, which need the translations and templates that are
//! not in the repository.
//!
//! The official jar is cached once per test host in `target/mojang-cache/` (or
//! `$PLANK_MOJANG_CACHE`), downloaded and SHA-1 verified on first use, so every test binary of
//! a run shares one copy. [`install`] puts the data into `plank_data`, where the runtime reads
//! it; it is idempotent, so any number of tests may call it.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use anyhow::{Result, anyhow};

use crate::cache::Assets;
use crate::templates::TemplateSelection;
use crate::version::game_version;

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
    Assets::ensure(crate::version::current(), &cache_dir())
}

/// Installs the English translation subset into `plank_data::lang`, once.
pub fn install_lang() -> Result<()> {
    static INSTALLED: OnceLock<Result<(), String>> = OnceLock::new();
    match INSTALLED.get_or_init(|| install_lang_once().map_err(|error| format!("{error:#}"))) {
        Ok(()) => Ok(()),
        Err(message) => Err(anyhow!("{message}")),
    }
}

fn install_lang_once() -> Result<()> {
    plank_data::lang::install(assets()?.lang_subset()?);
    Ok(())
}

/// Installs the structure templates into `plank_data::worldgen`, once.
pub fn install_templates() -> Result<()> {
    static INSTALLED: OnceLock<Result<(), String>> = OnceLock::new();
    match INSTALLED.get_or_init(|| install_templates_once().map_err(|error| format!("{error:#}"))) {
        Ok(()) => Ok(()),
        Err(message) => Err(anyhow!("{message}")),
    }
}

fn install_templates_once() -> Result<()> {
    for version in plank_data::game_version::ALL {
        let release = game_version(version.name())
            .ok_or_else(|| anyhow!("{} is a listed release", version.name()))?;
        let assets = Assets::ensure(release, &cache_dir())?;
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

/// Installs both the translations and the templates, once.
pub fn install() -> Result<()> {
    install_lang()?;
    install_templates()
}
