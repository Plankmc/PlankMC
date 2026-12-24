//! The adapter's error types.
//!
//! Messages follow two rules: every message names the file or directory involved, and the
//! errors that stop the server say what the operator can do about them.

use std::fmt::Write as _;
use std::io;
use std::path::{Path, PathBuf};

use plank_nbt::NbtError;

use crate::gate::{self, DataKind};

/// Why a world could not be opened. Every variant stops the server before it accepts players.
#[derive(Debug, thiserror::Error)]
pub enum OpenError {
    /// The world's `session.lock` could not be taken.
    #[error(transparent)]
    Lock(#[from] LockError),
    /// A file of the world is older than the versions Plank reads (or has no `DataVersion`).
    #[error(
        "Refusing to open world '{level}': {} has DataVersion {found}, but Plank reads only \
         Minecraft {version} worlds (DataVersion {min}-{max}). Open the world once in Paper \
         {version} and stop it cleanly to upgrade it.",
        file.display(),
        version = plank_data::game_data::current().release_name(),
        min = gate::supported_range(DataKind::LevelDat).0,
        max = gate::supported_range(DataKind::LevelDat).1
    )]
    TooOld {
        /// The world's name.
        level: String,
        /// The refused file.
        file: PathBuf,
        /// The stored `DataVersion` as text (`none` when absent).
        found: String,
    },
    /// A file of the world was saved by a newer version than Plank's.
    #[error(
        "Refusing to open world '{level}': {} was saved by a newer Minecraft version \
         (DataVersion {found}); Plank supports up to {max} and never downgrades.",
        file.display(),
        max = gate::supported_range(DataKind::LevelDat).1
    )]
    TooNew {
        /// The world's name.
        level: String,
        /// The refused file.
        file: PathBuf,
        /// The stored `DataVersion`.
        found: i32,
    },
    /// A saved-data file in an older form that Plank would have to convert.
    #[error(
        "Refusing to start: {} was saved at DataVersion {found} and needs a conversion that \
         Plank does not have. Open the world once in Paper {version} and change nothing else, \
         then stop it cleanly. Paper rewrites a saved data file only when its contents change: \
         if the file keeps this version, change what it holds in Paper and change it back.",
        file.display(),
        version = plank_data::game_data::current().release_name()
    )]
    SavedDataNeedsConversion {
        /// The refused file.
        file: PathBuf,
        /// The stored `DataVersion`.
        found: i32,
    },
    /// A saved-data file saved by a newer version than Plank's.
    #[error(
        "Refusing to start: {} was saved by a newer Minecraft version (DataVersion {found}); \
         Plank supports up to {max} and never downgrades.",
        file.display(),
        max = gate::current_data_version()
    )]
    SavedDataTooNew {
        /// The refused file.
        file: PathBuf,
        /// The stored `DataVersion`.
        found: i32,
    },
    /// `level.dat` has an unknown storage `version`. Vanilla's message; vanilla prints the
    /// version in hexadecimal.
    #[error("Unknown data version: {0}")]
    LevelVersion(String),
    /// Neither `level.dat` nor `level.dat_old` could be used.
    #[error("Cannot load the world in {}: {reason}; refusing to start", dir.display())]
    LevelUnreadable {
        /// The world directory.
        dir: PathBuf,
        /// What was wrong.
        reason: String,
    },
    /// The world folder has no `level.dat` but holds data a new world would shadow.
    #[error(
        "{}: world folder has data but no level.dat (for example {}); refusing to create a new \
         world over it",
        dir.display(),
        first_example(examples)
    )]
    OrphanWorldData {
        /// The world directory.
        dir: PathBuf,
        /// Some of the files found (the first is shown).
        examples: Vec<PathBuf>,
    },
    /// No copy of `world_gen_settings.dat` exists: the seed and generator are unknown.
    #[error(
        "World '{level}' has no world_gen_settings.dat (looked in {}); refusing to guess the seed \
         and generator",
        join_paths(searched)
    )]
    MissingWorldGenSettings {
        /// The world's name.
        level: String,
        /// The paths looked at.
        searched: Vec<PathBuf>,
    },
    /// A saved-data file the world cannot start without is unreadable.
    #[error("Cannot read {}: {reason}; refusing to start", path.display())]
    UnreadableSavedData {
        /// The file.
        path: PathBuf,
        /// What was wrong.
        reason: String,
    },
    /// An I/O error other than "not found" while reading the level data. Nothing was renamed:
    /// an unreadable file is not a missing or corrupt one.
    #[error("Cannot read {}: {source}; refusing to start (nothing was renamed)", path.display())]
    Io {
        /// The file.
        path: PathBuf,
        /// The error.
        source: io::Error,
    },
}

/// A region file error.
#[derive(Debug, thiserror::Error)]
pub enum RegionError {
    /// An I/O error on the region file (or an external `.mcc` chunk).
    #[error("region file I/O error: {0}")]
    Io(#[from] io::Error),
    /// A stored record cannot be read.
    #[error("chunk [{x}, {z}] is unreadable: {reason}")]
    Corrupt {
        /// Chunk X.
        x: i32,
        /// Chunk Z.
        z: i32,
        /// What is wrong with the record.
        reason: String,
    },
    /// The slot is protected (a zero sector count, an overlap, or a record found unreadable)
    /// and is never written.
    #[error("chunk [{x}, {z}] is in a protected region slot that is never overwritten")]
    ProtectedSlot {
        /// Chunk X.
        x: i32,
        /// Chunk Z.
        z: i32,
    },
    /// The compressed chunk is larger than a region file can hold; the old copy is kept.
    #[error("chunk [{x}, {z}] is too large to save ({bytes} bytes compressed)")]
    TooLarge {
        /// Chunk X.
        x: i32,
        /// Chunk Z.
        z: i32,
        /// The compressed size.
        bytes: usize,
    },
}

/// Why the world's `session.lock` could not be taken.
#[derive(Debug, thiserror::Error)]
pub enum LockError {
    /// Another process (or this one) holds the lock; vanilla's message.
    #[error("{}: already locked (possibly by other Minecraft instance?)", .0.display())]
    AlreadyLocked(PathBuf),
    /// The lock file could not be opened, locked or written.
    #[error("Cannot lock {}: {source}", path.display())]
    Io {
        /// The lock file.
        path: PathBuf,
        /// The error.
        source: io::Error,
    },
}

/// An error reading or writing a whole-file NBT document (`level.dat`, saved data, player
/// files).
///
/// A missing file is never an error: readers return `Ok(None)` for it.
#[derive(Debug, thiserror::Error)]
pub enum NbtFileError {
    /// An I/O error other than "not found": the file is **unavailable**, which is not the same
    /// as corrupt. Plank never backs up, replaces or restores over such a file.
    #[error("{}: {source}", path.display())]
    Io {
        /// The file.
        path: PathBuf,
        /// The error.
        source: io::Error,
    },
    /// The file is not valid gzip data (and no complete NBT root came before the damage).
    #[error("{} is not valid gzip data: {source}", path.display())]
    Decompress {
        /// The file.
        path: PathBuf,
        /// The decompression error.
        source: io::Error,
    },
    /// The (decompressed) bytes are not a valid NBT document.
    #[error("{} is not valid NBT: {source}", path.display())]
    Parse {
        /// The file.
        path: PathBuf,
        /// The parse error.
        source: NbtError,
    },
    /// The NBT root is not a compound.
    #[error("{}: the NBT root is not a compound", path.display())]
    NotCompound {
        /// The file.
        path: PathBuf,
    },
    /// The document to write could not be encoded; nothing was written.
    #[error("Cannot encode {}: {source}", path.display())]
    Encode {
        /// The file that was to be written.
        path: PathBuf,
        /// The encoding error.
        source: EncodeError,
    },
}

impl NbtFileError {
    /// Whether the file's content is damaged (`Decompress`, `Parse`, `NotCompound`), as opposed
    /// to unavailable (`Io`) or never written (`Encode`). Only corrupt files are backed up,
    /// replaced from `_old` copies or treated as absent (R7, R51, R60).
    pub fn is_corrupt(&self) -> bool {
        matches!(
            self,
            Self::Decompress { .. } | Self::Parse { .. } | Self::NotCompound { .. }
        )
    }

    /// The file the error is about.
    pub fn path(&self) -> &Path {
        match self {
            Self::Io { path, .. }
            | Self::Decompress { path, .. }
            | Self::Parse { path, .. }
            | Self::NotCompound { path }
            | Self::Encode { path, .. } => path,
        }
    }
}

/// Why data could not be encoded for storage.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EncodeError {
    /// The NBT encoder refused the document (for example a list too long for its length field).
    #[error("NBT encoding failed: {0}")]
    Nbt(#[from] NbtError),
    /// The data cannot be represented in the stored format.
    #[error("{0}")]
    Invalid(String),
}

fn first_example(examples: &[PathBuf]) -> String {
    examples
        .first()
        .map_or_else(|| "unknown".to_owned(), |p| p.display().to_string())
}

fn join_paths(paths: &[PathBuf]) -> String {
    let mut out = String::new();
    for (i, path) in paths.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        let _ = write!(out, "{}", path.display());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refusal_messages_tell_the_operator_what_to_do() {
        let old = OpenError::TooOld {
            level: "world".into(),
            file: PathBuf::from("level.dat"),
            found: "4903".into(),
        };
        assert_eq!(
            old.to_string(),
            "Refusing to open world 'world': level.dat has DataVersion 4903, but Plank reads only \
             Minecraft 26.3 worlds (DataVersion 5016-5023). Open the world once in Paper 26.3 and \
             stop it cleanly to upgrade it."
        );
        let new = OpenError::TooNew {
            level: "world".into(),
            file: PathBuf::from("level.dat"),
            found: 5100,
        };
        assert_eq!(
            new.to_string(),
            "Refusing to open world 'world': level.dat was saved by a newer Minecraft version \
             (DataVersion 5100); Plank supports up to 5023 and never downgrades."
        );
        assert_eq!(
            OpenError::LevelVersion("19131".into()).to_string(),
            "Unknown data version: 19131"
        );
        let orphan = OpenError::OrphanWorldData {
            dir: PathBuf::from("w"),
            examples: vec![PathBuf::from("w/players/data/x.dat")],
        };
        assert!(
            orphan
                .to_string()
                .starts_with("w: world folder has data but no level.dat (for example w/players")
        );
        let missing = OpenError::MissingWorldGenSettings {
            level: "world".into(),
            searched: vec![PathBuf::from("a.dat"), PathBuf::from("b.dat")],
        };
        assert_eq!(
            missing.to_string(),
            "World 'world' has no world_gen_settings.dat (looked in a.dat, b.dat); refusing to \
             guess the seed and generator"
        );
        let io = OpenError::Io {
            path: PathBuf::from("level.dat"),
            source: io::Error::other("denied"),
        };
        assert_eq!(
            io.to_string(),
            "Cannot read level.dat: denied; refusing to start (nothing was renamed)"
        );
        let lock = OpenError::from(LockError::AlreadyLocked(PathBuf::from("w/session.lock")));
        assert_eq!(
            lock.to_string(),
            "w/session.lock: already locked (possibly by other Minecraft instance?)"
        );
    }

    #[test]
    fn only_damaged_content_is_corrupt() {
        let path = PathBuf::from("p.dat");
        let io = NbtFileError::Io {
            path: path.clone(),
            source: io::Error::other("busy"),
        };
        assert!(!io.is_corrupt());
        assert_eq!(io.path(), path);
        let encode = NbtFileError::Encode {
            path: path.clone(),
            source: EncodeError::Nbt(NbtError::StringTooLong(70_000)),
        };
        assert!(!encode.is_corrupt());
        assert!(
            NbtFileError::Decompress {
                path: path.clone(),
                source: io::Error::other("bad header"),
            }
            .is_corrupt()
        );
        assert!(
            NbtFileError::Parse {
                path: path.clone(),
                source: NbtError::UnexpectedEof,
            }
            .is_corrupt()
        );
        assert!(NbtFileError::NotCompound { path }.is_corrupt());
    }
}
