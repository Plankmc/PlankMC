//! Player files: `players/data/<uuid>.dat` and `.dat_old` (R60-R65).
//!
//! Stub: the signatures are final; the implementation arrives with the player work (M3).
//! Until then every load is unavailable, which refuses the join and writes nothing.

use std::io;
use std::time::SystemTime;

use plank_nbt::Compound;
use plank_ports::{PlayerLoadRequest, PlayerLoadResult, PlayerSave, StoredPlayer};
use uuid::Uuid;

use crate::error::NbtFileError;
use crate::layout::WorldPaths;

/// Loads, gates and extracts a player's data (R60, R61); `now` names corruption backups.
pub fn load_player(
    paths: &WorldPaths,
    request: &PlayerLoadRequest,
    now: SystemTime,
) -> PlayerLoadResult {
    let _ = now;
    PlayerLoadResult::Unavailable {
        error: format!(
            "reading the player data of {} in {} is not implemented yet",
            request.uuid,
            paths.players_dir().display()
        ),
    }
}

/// The raw values the application uses from a player document.
pub fn extract_stored(raw: &Compound) -> StoredPlayer {
    unimplemented!(
        "extracting player values ({} keys) is not implemented yet",
        raw.len()
    )
}

/// The document to store for a save: the loaded document with the owned keys rewritten
/// (R64).
pub fn merge_player(save: &PlayerSave, uuid: Uuid, now_ms: i64) -> Compound {
    unimplemented!(
        "merging the player data of {} ({uuid}) at {now_ms} is not implemented yet",
        save.name
    )
}

/// Writes a player's file with the `.dat_old` rotation (R65).
pub fn save_player(
    paths: &WorldPaths,
    uuid: Uuid,
    save: &PlayerSave,
    now_ms: i64,
) -> Result<(), NbtFileError> {
    Err(NbtFileError::Io {
        path: paths.players_dir().join(format!("{uuid}.dat")),
        source: io::Error::new(
            io::ErrorKind::Unsupported,
            format!(
                "writing the player data of {} at {now_ms} is not implemented yet",
                save.name
            ),
        ),
    })
}
