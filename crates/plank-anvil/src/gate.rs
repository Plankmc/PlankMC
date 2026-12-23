//! The `DataVersion` gate (D9): which saved objects Plank reads.
//!
//! Plank has no data fixer. Between `DataVersion` 5016 and 5023 (the Minecraft 26.3 snapshots,
//! pre-releases and release) vanilla registers no data fix, so every object saved in that
//! range has exactly the 26.3 format. Anything outside it (older, newer, or without a
//! `DataVersion` at all) is **refused**: left untouched on disk, never re-stamped and never
//! overwritten. A refused `level.dat` stops the server; a refused chunk or player file is
//! served from defaults in memory only. Saved data is different in one way: Paper and
//! vanilla rewrite a file only when its content changes, so a world keeps files at the version
//! that last wrote them. Each kind of saved data is read from the version at which its stored
//! form became the current one ([`floor`]); a file Plank reads that would need a conversion, or
//! is newer, stops the start. A structure template file is refused the same way
//! (its supported range is 5016 up to the running version in both modes): Plank has no
//! fixer for that path, so an older generated template does not load and the template
//! manager falls through to the next source.
//!
//! [`floor`] is the single switch for the lower bound of each kind of object.

use plank_data::GameVersion;
use plank_nbt::Compound;

/// The oldest `DataVersion` Plank reads in 26.3 mode (26.3 snapshot 1).
pub const MIN_DATA_VERSION: i32 = 5016;

/// The `DataVersion` the conversion to the 26.x world layout stamps on the saved data it
/// creates. No data fix between it and 26.1 or later changes saved data other than the hover
/// items in its texts.
pub const LAYOUT_DATA_VERSION: i32 = 4772;

/// The `DataVersion` of Minecraft 26.3, written into everything Plank saves in 26.3 mode.
pub const DATA_VERSION: i32 = 5023;

/// The `DataVersion` of Minecraft 26.4, the oldest record the 26.4 mode reads.
pub const FIRST_26_4_DATA_VERSION: i32 = 5136;

/// The first `DataVersion` whose chunks no longer store stale final heightmaps (26.4.1).
pub const HEIGHTMAPS_CLEARED_VERSION: i32 = 5138;

/// The oldest `DataVersion` accepted in `version`'s mode.
///
/// 26.4 mode accepts exactly the 26.4.1 release (5141) for `level.dat`: an older one goes
/// through the world upgrader first. Chunk, entity and player records are accepted from 26.4
/// (5136) on: vanilla and Paper upgrade lazily, stamping `level.dat` at the first start while
/// the records nobody touched keep their old version, and the stored form is the same. A chunk
/// below 5138 has its stored final heightmaps ignored when it decodes (they are primed again).
/// A 26.3 record inside such a world stays refused. Saved data
/// kept its form in 26.4 (the upgrader copies older files unchanged, and Paper 26.4 rewrites
/// them only when they change), and a structure template's palette format did too.
pub fn floor_for(version: GameVersion, kind: DataKind) -> i32 {
    match (version, kind) {
        (GameVersion::V26_4, DataKind::LevelDat) => GameVersion::V26_4.data_version(),
        (GameVersion::V26_4, DataKind::Chunk | DataKind::Player) => FIRST_26_4_DATA_VERSION,
        _ => floor(kind),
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

/// The oldest `DataVersion` accepted for `kind`: 5016 (D9), except saved data.
pub fn floor(kind: DataKind) -> i32 {
    match kind {
        DataKind::SavedData(id) => saved_data_floor(id),
        DataKind::LevelDat | DataKind::Chunk | DataKind::Player | DataKind::StructureTemplate => {
            MIN_DATA_VERSION
        }
    }
}

/// The `DataVersion` at which the saved data `id` took its current form: the last data fix
/// that rewrites it (the files the layout conversion only moved keep their older version).
fn saved_data_floor(id: &str) -> i32 {
    match id {
        // No data fix has ever rewritten these.
        "command_storage" | "minecraft:stopwatches" => i32::MIN,
        // The map id counter.
        "minecraft:maps/last_id" => 1925,
        "minecraft:random_sequences" => 3565,
        // The dimension became a name. Frames and banners changed later, which the reader
        // of the file checks by its content.
        "minecraft:maps" => 2537,
        "minecraft:chunk_tickets" | "minecraft:raids" => 4309,
        // The criteria name blocks and items: `chain` became `iron_chain`.
        "minecraft:scoreboard" => 4541,
        "minecraft:world_border" => 4657,
        // The files only the 26.x layout has.
        _ => LAYOUT_DATA_VERSION,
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

    const KINDS: [DataKind; 4] = [
        DataKind::LevelDat,
        DataKind::Chunk,
        DataKind::Player,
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
    fn saved_data_is_read_from_the_version_its_form_began() {
        for (id, floor) in [
            ("minecraft:world_gen_settings", 4772),
            ("minecraft:game_rules", 4772),
            ("minecraft:custom_boss_events", 4772),
            ("paper:level_overrides", 4772),
            ("minecraft:world_border", 4657),
            ("minecraft:scoreboard", 4541),
            ("minecraft:chunk_tickets", 4309),
            ("minecraft:raids", 4309),
            ("minecraft:maps", 2537),
            ("minecraft:random_sequences", 3565),
            ("minecraft:maps/last_id", 1925),
        ] {
            for version in [GameVersion::V26_3, GameVersion::V26_4] {
                let kind = DataKind::SavedData(id);
                let newest = version.data_version();
                assert_eq!(gate_for(version, kind, Some(floor)), Gate::Accept, "{id}");
                assert_eq!(gate_for(version, kind, Some(newest)), Gate::Accept, "{id}");
                for found in [floor - 1, newest + 1] {
                    let refused = Gate::Refuse { found: Some(found) };
                    assert_eq!(gate_for(version, kind, Some(found)), refused, "{id}");
                }
                assert_eq!(gate_for(version, kind, None), Gate::Refuse { found: None });
            }
        }
        // Never converted by the data fixers.
        for id in ["command_storage", "minecraft:stopwatches"] {
            let kind = DataKind::SavedData(id);
            assert_eq!(gate_for(GameVersion::V26_3, kind, Some(100)), Gate::Accept);
        }
    }

    #[test]
    fn the_26_4_mode_reads_26_4_records_and_only_a_26_4_1_level_file() {
        let version = GameVersion::V26_4;
        assert_eq!(ceiling_for(version), 5141);
        // Chunks and players of a lazily upgraded world keep 5136 and are read.
        for kind in [DataKind::Chunk, DataKind::Player] {
            assert_eq!(floor_for(version, kind), 5136);
            for found in [5136, 5137, 5140, 5141] {
                assert_eq!(
                    gate_for(version, kind, Some(found)),
                    Gate::Accept,
                    "{found}"
                );
            }
            for found in [5016, 5023, 5135, 5142, i32::MAX] {
                assert_eq!(
                    gate_for(version, kind, Some(found)),
                    Gate::Refuse { found: Some(found) },
                    "{found}"
                );
            }
        }
        for kind in [DataKind::LevelDat] {
            assert_eq!(floor_for(version, kind), 5141);
            for found in [5016, 5023, 5136, 5137, 5140, 5142, i32::MAX] {
                assert_eq!(
                    gate_for(version, kind, Some(found)),
                    Gate::Refuse { found: Some(found) },
                    "{found}"
                );
            }
            assert_eq!(gate_for(version, kind, Some(5141)), Gate::Accept);
            assert_eq!(gate_for(version, kind, None), Gate::Refuse { found: None });
        }
        // A structure template keeps its form across both releases.
        for found in [5016, 5136, 5141] {
            assert_eq!(
                gate_for(version, DataKind::StructureTemplate, Some(found)),
                Gate::Accept
            );
        }
        assert_eq!(
            gate_for(version, DataKind::StructureTemplate, Some(5142)),
            Gate::Refuse { found: Some(5142) }
        );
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
