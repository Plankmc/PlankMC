//! The release of a start for which nobody chose one: the one that saved the world the
//! start would open. A server put into the folder of a Paper 26.4 server then runs it
//! without an option.
//!
//! The two modes can look for the world in different folders (the Paper files name the
//! world container by release), so each is asked about its own folder. Only `level.dat`
//! is read; nothing is locked, written or created. A chosen version never comes here, and a
//! world no mode fits is left to the 26.3 start, which refuses it as it would anyway.

use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use plank_anvil::upgrade::{source_version, stored_release};
use plank_anvil::world_copy::{WorldCopyError, stored_data_version};
use plank_config::{PlankConfig, ServerProperties, WorldContainer, world_containers};
use plank_data::GameVersion;
use tracing::info;

use crate::shown;
use crate::world_copy::minecraft;

/// A world in the folder one mode would open it from.
struct Found {
    world: PathBuf,
    release: &'static str,
}

/// The release for this start: `chosen` (`--game-version`), else what `plank.toml` or the
/// world says. `None` leaves it to `plank.toml` and the default. `container` and
/// `level_name` are those of the command line.
///
/// Says in one line when the world moves the start away from the default.
///
/// A level file that is there for 26.3 and cannot be read leaves the version alone, so that
/// the start stops on it.
///
/// # Errors
///
/// Each mode finds a world of its own in another folder: the operator has to choose.
pub fn settle(
    server_dir: &Path,
    chosen: Option<GameVersion>,
    container: Option<&Path>,
    level_name: Option<&str>,
) -> Result<Option<GameVersion>> {
    if chosen.is_some() || PlankConfig::chooses_game_version(server_dir) {
        return Ok(chosen);
    }
    let Some(name) = level_name
        .map(str::to_owned)
        .or_else(|| ServerProperties::stored_level_name(&server_dir.join("server.properties")))
    else {
        return Ok(None);
    };
    let of = |version| world_of(server_dir, version, container, &name);
    // For 26.4 an unreadable world is none: the start stays where it was.
    let Ok(Some(newer)) = of(GameVersion::V26_4) else {
        return Ok(None);
    };
    let Ok(older) = of(GameVersion::V26_3) else {
        return Ok(None);
    };
    if let Some(older) = older {
        bail!(
            "stopping the server: there is a world of {} at {} and one of {} \
             at {}, and no version is chosen. Start with --game-version {} or --game-version {} \
             for the one you want, or set game-version under [world] in plank.toml. Nothing was \
             changed",
            minecraft(older.release),
            shown(&older.world),
            minecraft(newer.release),
            shown(&newer.world),
            GameVersion::V26_3.release_name(),
            GameVersion::V26_4.release_name(),
        );
    }
    info!(
        "The world at {} was saved by {}, so the server starts as Minecraft {}. To \
         choose the version, use --game-version or game-version in plank.toml",
        shown(&newer.world),
        minecraft(newer.release),
        GameVersion::V26_4.release_name()
    );
    Ok(Some(GameVersion::V26_4))
}

/// The world the mode `version` would open, when that mode reads what saved it. An error is
/// a level file that is there and cannot be read.
fn world_of(
    server_dir: &Path,
    version: GameVersion,
    container: Option<&Path>,
    level_name: &str,
) -> Result<Option<Found>, WorldCopyError> {
    let container = match container {
        Some(container) => container.to_path_buf(),
        // A file the start cannot use leaves this mode without a folder.
        None => match world_containers(server_dir, version).map(|found| found.counting) {
            Ok(WorldContainer::Named(named)) => server_dir.join(named.value),
            Ok(WorldContainer::Unset | WorldContainer::Unknown { .. }) => server_dir.to_path_buf(),
            Err(_) => return Ok(None),
        },
    };
    let world = container.join(level_name);
    let release = stored_data_version(&world)?
        .filter(|&stored| source_version(stored) == Some(version))
        .and_then(stored_release);
    Ok(release.map(|release| Found { world, release }))
}
