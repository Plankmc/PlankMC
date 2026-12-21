//! The `DataVersion` gate (D9): which saved objects Plank reads.
//!
//! Plank has no data fixer. Between `DataVersion` 5016 and 5023 (the Minecraft 26.3 snapshots,
//! pre-releases and release) vanilla registers no data fix, so every object saved in that
//! range has exactly the 26.3 format. Anything outside it (older, newer, or without a
//! `DataVersion` at all) is **refused**: left untouched on disk, never re-stamped and never
//! overwritten. A refused `level.dat` stops the server; a refused chunk or player file is
//! served from defaults in memory only. A structure template file is refused the same way
//! (its supported range is 5016 up to the running version in both modes): Plank has no
//! fixer for that path, so an older generated template does not load and the template
//! manager falls through to the next source.
//!
//! [`floor`] is the single switch for the lower bound of each kind of object (concern C2), so
//! a later decision to accept older saved data of some kind is a one-line change.

use plank_data::GameVersion;
use plank_nbt::Compound;

/// The oldest `DataVersion` Plank reads in 26.3 mode (26.3 snapshot 1).
pub const MIN_DATA_VERSION: i32 = 5016;

/// The `DataVersion` of Minecraft 26.3, written into everything Plank saves in 26.3 mode.
pub const DATA_VERSION: i32 = 5023;

/// The oldest `DataVersion` accepted in `version`'s mode.
///
/// 26.3 mode keeps the old range. 26.4 mode accepts exactly the 26.4 release: a 26.3 object
/// is upgraded by the world upgrader before it opens, so an un-upgraded object inside a 26.4
/// world is refused (and left untouched), never read with the wrong key names.
pub const fn floor_for(version: GameVersion, kind: DataKind) -> i32 {
    match version {
        GameVersion::V26_3 => MIN_DATA_VERSION,
        GameVersion::V26_4 => match kind {
            // A structure template's palette format and block ids are the same in 26.3
            // and 26.4, so a 26.3 template opens in a 26.4 world without the fixer step
            // the other kinds need.
            DataKind::StructureTemplate => MIN_DATA_VERSION,
            DataKind::LevelDat | DataKind::Chunk | DataKind::Player | DataKind::SavedData(_) => {
                GameVersion::V26_4.data_version()
            }
        },
    }
}

/// The newest `DataVersion` accepted in `version`'s mode.
pub const fn ceiling_for(version: GameVersion) -> i32 {
    version.data_version()
}

/// The `DataVersion` written into everything Plank saves in `version`'s mode.
pub const fn data_version_for(version: GameVersion) -> i32 {
    version.data_version()
}

/// The `DataVersion` written into saved objects by this server.
pub fn current_data_version() -> i32 {
    data_version_for(plank_data::game_data::current())
}

/// The accepted `DataVersion` range for `kind` in this server's mode.
pub fn supported_range(kind: DataKind) -> (i32, i32) {
    let version = plank_data::game_data::current();
    (floor_for(version, kind), ceiling_for(version))
}

/// The `level.dat` storage format versions (`Data.version`) vanilla 26.3 accepts
/// (`LevelStorageSource.makeLevelSummary`): `19132`, the `McRegion` format id, and `19133`, the
/// Anvil format id, which is what Plank writes.
pub const LEVEL_VERSIONS: [i32; 2] = [19132, 19133];

/// The kind of a saved object, for its gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DataKind {
    /// `level.dat` (`Data.DataVersion`).
    LevelDat,
    /// A chunk record.
    Chunk,
    /// A player file.
    Player,
    /// A saved-data file, by identifier (for example `minecraft:world_gen_settings`).
    SavedData(&'static str),
    /// A structure template file in the world's generated folder.
    StructureTemplate,
}

/// The decision of the gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Gate {
    /// The object has the 26.3 format and may be read and later rewritten.
    Accept,
    /// The object must not be read or written.
    Refuse {
        /// Its `DataVersion`, `None` when absent.
        found: Option<i32>,
    },
}

/// The oldest `DataVersion` accepted for `kind`: 5016 for every kind (D9).
///
/// This is the one place to change if older saved data of some kind becomes acceptable
/// (concern C2: Paper leaves untouched saved data at its old `DataVersion`).
pub const fn floor(kind: DataKind) -> i32 {
    match kind {
        DataKind::LevelDat
        | DataKind::Chunk
        | DataKind::Player
        | DataKind::SavedData(_)
        | DataKind::StructureTemplate => MIN_DATA_VERSION,
    }
}

/// Gates an object of `kind` saved with `data_version` (`None` when the key is absent) in
/// `version`'s mode: accepted only in `floor_for(version, kind)..=ceiling_for(version)`.
pub fn gate_for(version: GameVersion, kind: DataKind, data_version: Option<i32>) -> Gate {
    match data_version {
        Some(found) if (floor_for(version, kind)..=ceiling_for(version)).contains(&found) => {
            Gate::Accept
        }
        found => Gate::Refuse { found },
    }
}

/// [`gate_for`] for the version this server runs.
pub fn gate(kind: DataKind, data_version: Option<i32>) -> Gate {
    gate_for(plank_data::game_data::current(), kind, data_version)
}

/// The `DataVersion` of a saved document, read leniently like vanilla's
/// `NbtUtils.getDataVersion` (any numeric tag; `None` when absent or not numeric).
pub fn data_version(document: &Compound) -> Option<i32> {
    document.int("DataVersion")
}

/// Whether `version` is a `level.dat` storage version vanilla 26.3 accepts.
pub fn level_version_supported(version: i32) -> bool {
    LEVEL_VERSIONS.contains(&version)
}

#[cfg(test)]
mod tests {
    use plank_nbt::Tag;

    use super::*;

    const KINDS: [DataKind; 5] = [
        DataKind::LevelDat,
        DataKind::Chunk,
        DataKind::Player,
        DataKind::SavedData("minecraft:world_gen_settings"),
        DataKind::StructureTemplate,
    ];

    #[test]
    fn gate_table() {
        for kind in KINDS {
            assert_eq!(floor(kind), 5016);
            assert_eq!(gate(kind, None), Gate::Refuse { found: None });
            assert_eq!(gate(kind, Some(5015)), Gate::Refuse { found: Some(5015) });
            assert_eq!(gate(kind, Some(5016)), Gate::Accept);
            assert_eq!(gate(kind, Some(5020)), Gate::Accept);
            assert_eq!(gate(kind, Some(5023)), Gate::Accept);
            assert_eq!(gate(kind, Some(5024)), Gate::Refuse { found: Some(5024) });
            assert_eq!(gate(kind, Some(4903)), Gate::Refuse { found: Some(4903) });
            assert_eq!(gate(kind, Some(-1)), Gate::Refuse { found: Some(-1) });
            assert_eq!(
                gate(kind, Some(i32::MAX)),
                Gate::Refuse {
                    found: Some(i32::MAX)
                }
            );
        }
    }

    #[test]
    fn level_versions() {
        assert!(!level_version_supported(19131));
        assert!(level_version_supported(19132));
        assert!(level_version_supported(19133));
        assert!(!level_version_supported(19134));
        assert!(!level_version_supported(0));
    }

    #[test]
    fn data_version_is_read_leniently() {
        assert_eq!(
            data_version(&Compound::new().with("DataVersion", 5023i32)),
            Some(5023)
        );
        assert_eq!(
            data_version(&Compound::new().with("DataVersion", 5023i64)),
            Some(5023)
        );
        assert_eq!(
            data_version(&Compound::new().with("DataVersion", 5023.0f64)),
            Some(5023)
        );
        assert_eq!(
            data_version(&Compound::new().with("DataVersion", 100i16)),
            Some(100)
        );
        assert_eq!(
            data_version(&Compound::new().with("DataVersion", "5023")),
            None
        );
        assert_eq!(
            data_version(&Compound::new().with("DataVersion", Tag::List(vec![]))),
            None
        );
        assert_eq!(data_version(&Compound::new()), None);
    }
}
