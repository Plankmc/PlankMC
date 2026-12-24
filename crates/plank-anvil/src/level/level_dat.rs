//! `level.dat`: loading with vanilla's `level.dat_old` fallback, the version gate, the keys a
//! save rewrites, and the document of a new world (R51, R54, R55).

use std::fs;
use std::io;
use std::path::Path;
use std::thread;
use std::time::{Duration, SystemTime};

use plank_nbt::{Compound, Tag};
use plank_ports::{LevelSave, SpawnPoint};
use tracing::warn;

use crate::NewWorldOptions;
use crate::error::{NbtFileError, OpenError};
use crate::gate::{self, DataKind, Gate};
use crate::layout::WorldPaths;
use crate::nbt_file;

use super::saved_data::{DifficultySettings, spawn_compound, spawn_dimension, version_text};

/// The `level.dat` storage format Plank writes (Anvil, `PrimaryLevelData`).
pub(super) const LEVEL_VERSION: i32 = 19133;

/// The only `Version.Series` vanilla 26.3 opens (`DataVersion.MAIN_SERIES`).
const MAIN_SERIES: &str = "main";

/// The brand Plank adds to `ServerBrands`.
const BRAND: &str = "Plank";

/// The `Data` key recording that the one-time POI ticket repair ran (`true` once it has).
/// The official server does not read it; it only keeps the repair from running twice.
const POI_REPAIR_DONE_KEY: &str = "PlankPoiTicketRepairDone";

/// The dimension Paper respawns players in, written once so Paper finds it (a8).
const PAPER_SPAWN_DIMENSION: &str = "paperSpawnDimension";

/// The overworld's dimension id.
const OVERWORLD: &str = "minecraft:overworld";

/// How often a rename of the restore is attempted (vanilla `Util.runWithRetries`).
const RENAME_ATTEMPTS: u32 = 10;

/// The pause between rename attempts.
const RENAME_RETRY_DELAY: Duration = Duration::from_millis(10);

/// How reading one of the two level files ended, short of a usable document.
enum Unusable {
    /// The file does not exist.
    Absent,
    /// Its content is damaged (gzip or NBT parse failure).
    Corrupt(NbtFileError),
}

/// Loads the world's `level.dat` root and gates it (R51). `Ok(None)` when neither `level.dat`
/// nor `level.dat_old` exists: there is no world yet.
///
/// * Only damaged content makes a file corrupt. Any other I/O error on either file is
///   [`OpenError::Io`] and nothing is renamed: an unreadable file is not a missing one.
/// * A corrupt or missing `level.dat` falls back to `level.dat_old`. When that one is usable
///   (it parses and passes the gate), vanilla's `restoreLevelDataFromOld` runs: a corrupt
///   `level.dat` is renamed to `level.dat_corrupted_<UTC time>` and `level.dat_old` becomes
///   `level.dat`. A `level.dat` that parses is never replaced by its backup, even if refused.
/// * The gate: `Data.DataVersion` in 5016..=5023, `Data.version` 19132 or 19133, and
///   `Data.Version.Series` `main` when present (D9). A refused file stops the server.
pub(super) fn load(paths: &WorldPaths, level_name: &str) -> Result<Option<Compound>, OpenError> {
    let main_path = paths.level_dat();
    let main = match read(&main_path)? {
        Ok(root) => {
            check(&root, &main_path, level_name)?;
            return Ok(Some(root));
        }
        Err(unusable) => unusable,
    };
    let old_path = paths.level_dat_old();
    let old = read(&old_path)?;
    match (main, old) {
        (Unusable::Absent, Err(Unusable::Absent)) => Ok(None),
        (main, Ok(root)) => {
            check(&root, &old_path, level_name)?;
            restore(paths, main)?;
            Ok(Some(root))
        }
        (main, Err(old)) => Err(OpenError::LevelUnreadable {
            dir: paths.root().to_path_buf(),
            reason: match (main, old) {
                (Unusable::Absent, Unusable::Corrupt(old)) => {
                    format!("level.dat is missing and level.dat_old is corrupt ({old})")
                }
                (Unusable::Corrupt(main), Unusable::Absent) => {
                    format!("level.dat is corrupt ({main}) and there is no level.dat_old")
                }
                (Unusable::Corrupt(main), Unusable::Corrupt(old)) => {
                    format!("level.dat is corrupt ({main}) and so is level.dat_old ({old})")
                }
                (Unusable::Absent, Unusable::Absent) => {
                    "neither level.dat nor level.dat_old exists".to_owned()
                }
            },
        }),
    }
}

/// Reads one level file: the root, or why it is unusable. I/O errors other than "not found"
/// stop the server (outer `Err`).
fn read(path: &Path) -> Result<Result<Compound, Unusable>, OpenError> {
    match nbt_file::read_gzip_nbt(path) {
        Ok(Some(root)) => Ok(Ok(root)),
        Ok(None) => Ok(Err(Unusable::Absent)),
        Err(error) if error.is_corrupt() => Ok(Err(Unusable::Corrupt(error))),
        Err(NbtFileError::Io { path, source }) => Err(OpenError::Io { path, source }),
        Err(other) => Err(OpenError::Io {
            path: path.to_path_buf(),
            source: io::Error::other(other.to_string()),
        }),
    }
}

/// The `level.dat` gate (R51, D9).
fn check(root: &Compound, file: &Path, level_name: &str) -> Result<(), OpenError> {
    let empty = Compound::new();
    let data = root.compound("Data").unwrap_or(&empty);
    match gate::gate(DataKind::LevelDat, gate::data_version(data)) {
        Gate::Accept => {}
        Gate::Refuse { found: Some(found) } if found > gate::current_data_version() => {
            return Err(OpenError::TooNew {
                level: level_name.to_owned(),
                file: file.to_path_buf(),
                found,
            });
        }
        Gate::Refuse { found } => {
            return Err(OpenError::TooOld {
                level: level_name.to_owned(),
                file: file.to_path_buf(),
                found: version_text(found),
            });
        }
    }
    // Vanilla reads `version` with a default of 0 and prints it in hexadecimal.
    let version = data.int("version").unwrap_or(0);
    if !gate::level_version_supported(version) {
        return Err(OpenError::LevelVersion(format!("{version:x}")));
    }
    if let Some(series) = data.compound("Version").and_then(|v| v.string("Series"))
        && series != MAIN_SERIES
    {
        return Err(OpenError::LevelUnreadable {
            dir: file.parent().unwrap_or(file).to_path_buf(),
            reason: format!(
                "{} belongs to the '{series}' series of Minecraft; Plank opens only '{MAIN_SERIES}' \
                 worlds",
                file.display()
            ),
        });
    }
    Ok(())
}

/// Vanilla's `restoreLevelDataFromOld` (`Util.safeReplaceOrMoveFile` without rollback): moves a
/// corrupt `level.dat` aside, then renames `level.dat_old` to `level.dat`.
fn restore(paths: &WorldPaths, main: Unusable) -> Result<(), OpenError> {
    let failed = |error: io::Error| OpenError::LevelUnreadable {
        dir: paths.root().to_path_buf(),
        reason: format!("cannot restore level.dat from level.dat_old: {error}"),
    };
    let main_path = paths.level_dat();
    match main {
        Unusable::Corrupt(error) => {
            let name = format!(
                "level.dat_corrupted_{}",
                nbt_file::utc_file_timestamp(SystemTime::now())
            );
            let backup = paths.root().join(&name);
            rename_with_retries(&main_path, &backup).map_err(failed)?;
            rename_with_retries(&paths.level_dat_old(), &main_path).map_err(failed)?;
            warn!(
                "Failed to load level.dat ({error}); restored level.dat_old, the broken file was \
                 renamed to {name}"
            );
        }
        Unusable::Absent => {
            rename_with_retries(&paths.level_dat_old(), &main_path).map_err(failed)?;
            warn!(
                "{} is missing; restored it from level.dat_old",
                main_path.display()
            );
        }
    }
    Ok(())
}

/// `fs::rename` (which replaces an existing target), attempted up to 10 times, 10 ms apart,
/// so a transient Windows sharing violation can clear.
fn rename_with_retries(from: &Path, to: &Path) -> io::Result<()> {
    let mut attempt = 1;
    loop {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(error) if attempt >= RENAME_ATTEMPTS => return Err(error),
            Err(_) => {
                attempt += 1;
                thread::sleep(RENAME_RETRY_DELAY);
            }
        }
    }
}

/// Rewrites the `level.dat` keys Plank owns (R54); every other key is preserved where it is.
///
/// `Time`, `LastPlayed` (ms), `LevelName`, `GameType` (the server's default game mode, as
/// vanilla's dedicated server forces it), the version keys, `WasModded`; `"Plank"` is appended
/// to `ServerBrands` and 5023 to `version_history` when missing, and `paperSpawnDimension` is
/// added only when absent, as the dimension of the stored `spawn` (else the overworld).
pub(super) fn apply_save(root: &mut Compound, save: &LevelSave, level_name: &str, now_ms: i64) {
    let data = root.compound_entry("Data");
    data.insert("Time", save.game_time);
    data.insert("LastPlayed", now_ms);
    data.insert("LevelName", level_name);
    data.insert("GameType", i32::from(save.default_game_mode.id()));
    write_version_keys(data);
    let brands = brands_with_plank(data.get("ServerBrands"));
    data.insert("ServerBrands", brands);
    data.insert("WasModded", true);
    let history = history_with_current(data.list("version_history"));
    data.insert("version_history", history);
    if !data.contains_key(PAPER_SPAWN_DIMENSION) {
        let dimension = data.compound("spawn").and_then(spawn_dimension);
        data.insert(
            PAPER_SPAWN_DIMENSION,
            dimension.unwrap_or_else(|| OVERWORLD.to_owned()),
        );
    }
}

/// Writes the world spawn into `level.dat`'s `Data` as Paper keeps it: `spawn` with the
/// spawn's own dimension, and, when the spawn `changed`, `paperSpawnDimension`. An unchanged
/// spawn leaves a `spawn` of another dimension alone unless Paper's key names this one: that
/// is a dimension this server does not use.
pub(super) fn apply_spawn(data: &mut Compound, spawn: SpawnPoint, changed: bool) {
    let Some(name) = spawn.level.name() else {
        return;
    };
    let stored = data.compound("spawn").and_then(spawn_dimension);
    if changed
        || stored.is_none_or(|d| d == name)
        || data.string(PAPER_SPAWN_DIMENSION) == Some(name)
    {
        // Vanilla's `RespawnData` field order: dimension first.
        let mut compound = Compound::new().with("dimension", name);
        for (key, value) in spawn_compound(spawn).iter() {
            compound.insert(key, value.clone());
        }
        data.insert("spawn", compound);
    }
    if changed {
        data.insert(PAPER_SPAWN_DIMENSION, name);
    }
}

/// Writes the world values a save carries into `level.dat`'s `Data` (Paper keeps the
/// overworld's root data in sync): the difficulty settings (hardcore as `stored`).
pub(super) fn apply_world_values(
    data: &mut Compound,
    save: &LevelSave,
    stored: DifficultySettings,
) {
    if let Some(setting) = save.difficulty {
        let settings = DifficultySettings {
            difficulty: setting.difficulty,
            locked: setting.locked,
            ..stored
        };
        data.insert("difficulty_settings", settings.to_compound());
    }
}

/// `DataVersion`, `version` and `Version` as vanilla writes them for the running version.
fn write_version_keys(data: &mut Compound) {
    data.insert("DataVersion", gate::current_data_version());
    data.insert("version", LEVEL_VERSION);
    data.insert(
        "Version",
        Compound::new()
            .with("Name", plank_data::game_data::current().release_name())
            .with("Id", gate::current_data_version())
            .with("Snapshot", false)
            .with("Series", MAIN_SERIES),
    );
}

/// The one-time POI repair gate of a stored `Data` compound: whether a Plank build
/// saved this world (`"Plank"` among `ServerBrands`, the brand list the official
/// server itself maintains) and whether the repair record is already written.
pub(super) fn poi_repair_flags(data: &Compound) -> (bool, bool) {
    let written_by_plank = data.list("ServerBrands").is_some_and(|items| {
        items
            .iter()
            .filter_map(Tag::as_str)
            .any(|brand| brand == BRAND)
    });
    let done = matches!(data.get(POI_REPAIR_DONE_KEY), Some(Tag::Byte(1)));
    (written_by_plank, done)
}

/// Records that the one-time POI repair ran, in the `Data` compound of `root`.
pub(super) fn set_poi_repair_done(root: &mut Compound) {
    root.compound_entry("Data")
        .insert(POI_REPAIR_DONE_KEY, true);
}

/// The stored brands with `"Plank"` appended if absent. Like vanilla's `PrimaryLevelData`, only
/// string entries survive and duplicates collapse (it keeps them in a `LinkedHashSet`).
fn brands_with_plank(stored: Option<&Tag>) -> Tag {
    let mut brands: Vec<&str> = Vec::new();
    if let Some(Tag::List(items)) = stored {
        for brand in items.iter().filter_map(Tag::as_str) {
            if !brands.contains(&brand) {
                brands.push(brand);
            }
        }
    }
    if !brands.contains(&BRAND) {
        brands.push(BRAND);
    }
    Tag::List(brands.into_iter().map(Tag::from).collect())
}

/// The stored version history (entries read leniently, -1 when not numeric, as vanilla) with
/// 5023 appended when it is not the last entry.
fn history_with_current(stored: Option<&[Tag]>) -> Tag {
    let mut history: Vec<i32> = stored
        .unwrap_or_default()
        .iter()
        .map(|entry| entry.to_int().unwrap_or(-1))
        .collect();
    if history.last() != Some(&gate::current_data_version()) {
        history.push(gate::current_data_version());
    }
    Tag::List(history.into_iter().map(Tag::Int).collect())
}

/// The `level.dat` root of a new world (R55): Paper's key set, without the keys only a running
/// Paper adds (`Bukkit.Version`, the `paper` data pack).
pub(super) fn new_world(level_name: &str, options: &NewWorldOptions, now_ms: i64) -> Compound {
    let difficulty = super::saved_data::new_world_difficulty(options);
    let mut data = Compound::new();
    write_version_keys(&mut data);
    data.insert("LevelName", level_name);
    data.insert(
        "GameType",
        i32::from(super::saved_data::new_world_game_mode(options).id()),
    );
    data.insert("difficulty_settings", difficulty.to_compound());
    data.insert("allowCommands", false);
    data.insert("initialized", false);
    data.insert(
        "spawn",
        Compound::new()
            .with("dimension", OVERWORLD)
            .with("pos", vec![0, options.spawn_y, 0])
            .with("yaw", 0.0f32)
            .with("pitch", 0.0f32),
    );
    data.insert("Time", 0i64);
    data.insert("LastPlayed", now_ms);
    data.insert("ServerBrands", Tag::List(vec![Tag::from(BRAND)]));
    data.insert("WasModded", true);
    data.insert(
        "version_history",
        Tag::List(vec![Tag::Int(gate::current_data_version())]),
    );
    data.insert(
        "DataPacks",
        Compound::new()
            .with("Enabled", Tag::List(vec![Tag::from("vanilla")]))
            .with(
                "Disabled",
                Tag::List(
                    [
                        "minecart_improvements",
                        "redstone_experiments",
                        "trade_rebalance",
                    ]
                    .into_iter()
                    .map(Tag::from)
                    .collect(),
                ),
            ),
    );
    data.insert(PAPER_SPAWN_DIMENSION, OVERWORLD);
    Compound::new().with("Data", data)
}

/// The difficulty settings stored in `level.dat`'s `Data`, or vanilla's default.
pub(super) fn difficulty(data: &Compound) -> DifficultySettings {
    DifficultySettings::read(data).unwrap_or(DifficultySettings::DEFAULT)
}

/// Whether `level.dat`'s `Data` enables the `redstone_experiments` feature: its data pack is
/// in `DataPacks.Enabled` or the flag is in `enabled_features` (M9 design D24: Plank warns and
/// runs vanilla redstone).
pub(super) fn redstone_experiments(data: &Compound) -> bool {
    let named = |tags: Option<&[Tag]>, names: &[&str]| {
        tags.unwrap_or_default()
            .iter()
            .any(|tag| matches!(tag, Tag::String(s) if names.contains(&s.as_str())))
    };
    let packs = data
        .compound("DataPacks")
        .and_then(|packs| packs.list("Enabled"));
    named(
        packs,
        &["redstone_experiments", "minecraft:redstone_experiments"],
    ) || named(
        data.list("enabled_features"),
        &["minecraft:redstone_experiments"],
    )
}

#[cfg(test)]
mod tests {
    use plank_types::{Difficulty, GameMode};

    use super::*;

    #[test]
    fn redstone_experiments_from_packs_or_features() {
        let options = NewWorldOptions {
            seed: 0,
            game_mode: GameMode::Survival,
            difficulty: Difficulty::Normal,
            hardcore: false,
            preset: crate::WorldPreset::Flat(plank_ports::FlatSettings::classic()),
            generate_structures: false,
            spawn_y: -60,
        };
        let root = new_world("world", &options, 0);
        let data = root.compound("Data").unwrap();
        // A new world lists the pack as disabled.
        assert!(!redstone_experiments(data));
        let enabled =
            |list: Vec<&str>| Tag::List(list.into_iter().map(Tag::from).collect::<Vec<_>>());
        let packs = Compound::new().with(
            "DataPacks",
            Compound::new().with("Enabled", enabled(vec!["vanilla", "redstone_experiments"])),
        );
        assert!(redstone_experiments(&packs));
        let features = Compound::new().with(
            "enabled_features",
            enabled(vec!["minecraft:vanilla", "minecraft:redstone_experiments"]),
        );
        assert!(redstone_experiments(&features));
    }

    #[test]
    fn brands_append_plank_once() {
        let paper = Tag::List(vec![Tag::from("Paper")]);
        assert_eq!(
            brands_with_plank(Some(&paper)),
            Tag::List(vec![Tag::from("Paper"), Tag::from("Plank")])
        );
        let both = brands_with_plank(Some(&paper));
        assert_eq!(brands_with_plank(Some(&both)), both);
        assert_eq!(brands_with_plank(None), Tag::List(vec![Tag::from("Plank")]));
        let messy = Tag::List(vec![
            Tag::from("vanilla"),
            Tag::Int(3),
            Tag::from("vanilla"),
            Tag::from("Paper"),
        ]);
        assert_eq!(
            brands_with_plank(Some(&messy)),
            Tag::List(vec![
                Tag::from("vanilla"),
                Tag::from("Paper"),
                Tag::from("Plank")
            ])
        );
        assert_eq!(
            brands_with_plank(Some(&Tag::from("Paper"))),
            Tag::List(vec![Tag::from("Plank")])
        );
    }

    /// The POI repair gate reads the world the way Plank wrote it: the brand list
    /// says whether a Plank build saved this world, and the repair record says
    /// whether the one-time repair already ran. Neither is a key the official
    /// server reads.
    #[test]
    fn poi_repair_flags_read_the_brand_and_the_record() {
        let data = Compound::new().with("ServerBrands", Tag::List(vec![Tag::from("Paper")]));
        assert_eq!(poi_repair_flags(&data), (false, false));
        let data = Compound::new().with(
            "ServerBrands",
            Tag::List(vec![Tag::from("Paper"), Tag::from("Plank")]),
        );
        assert_eq!(poi_repair_flags(&data), (true, false));

        let mut root = Compound::new().with("Data", data);
        set_poi_repair_done(&mut root);
        let data = root.compound("Data").unwrap();
        assert_eq!(poi_repair_flags(data), (true, true));
        assert_eq!(poi_repair_flags(&Compound::new()), (false, false));
    }

    #[test]
    fn history_appends_the_current_version_once() {
        let ints = |v: &[i32]| Tag::List(v.iter().map(|&i| Tag::Int(i)).collect());
        assert_eq!(history_with_current(None), ints(&[5023]));
        let current = [Tag::Int(5023)];
        assert_eq!(history_with_current(Some(&current)), ints(&[5023]));
        let older = [Tag::Int(4903), Tag::Long(5020)];
        assert_eq!(
            history_with_current(Some(&older)),
            ints(&[4903, 5020, 5023])
        );
        let downgraded = [Tag::Int(5023), Tag::Int(5100)];
        assert_eq!(
            history_with_current(Some(&downgraded)),
            ints(&[5023, 5100, 5023])
        );
        let junk = [Tag::from("x")];
        assert_eq!(history_with_current(Some(&junk)), ints(&[-1, 5023]));
    }

    #[test]
    fn save_rewrites_only_the_owned_keys() {
        let original = Compound::new().with(
            "Data",
            Compound::new()
                .with("Time", 5i64)
                .with("Bukkit.Version", "Paper/x")
                .with(PAPER_SPAWN_DIMENSION, "minecraft:the_end")
                .with("custom", 1i8),
        );
        let mut root = original.clone().with("RootKey", 2i32);
        let save = LevelSave::new(1234, Vec::new(), GameMode::Adventure);
        apply_save(&mut root, &save, "lobby", 1_700_000_000_000);
        let data = root.compound("Data").unwrap();
        assert_eq!(data.get("Time"), Some(&Tag::Long(1234)));
        assert_eq!(data.get("LastPlayed"), Some(&Tag::Long(1_700_000_000_000)));
        assert_eq!(data.string("LevelName"), Some("lobby"));
        assert_eq!(data.get("GameType"), Some(&Tag::Int(2)));
        assert_eq!(data.get("DataVersion"), Some(&Tag::Int(5023)));
        assert_eq!(data.get("version"), Some(&Tag::Int(19133)));
        assert_eq!(
            data.compound("Version"),
            Some(
                &Compound::new()
                    .with("Name", "26.3")
                    .with("Id", 5023i32)
                    .with("Snapshot", false)
                    .with("Series", "main")
            )
        );
        assert_eq!(data.get("WasModded"), Some(&Tag::Byte(1)));
        assert_eq!(
            data.get("ServerBrands"),
            Some(&Tag::List(vec![Tag::from("Plank")]))
        );
        assert_eq!(
            data.get("version_history"),
            Some(&Tag::List(vec![Tag::Int(5023)]))
        );
        // Present keys are kept, whatever their value; unknown keys survive.
        assert_eq!(
            data.string(PAPER_SPAWN_DIMENSION),
            Some("minecraft:the_end")
        );
        assert_eq!(data.string("Bukkit.Version"), Some("Paper/x"));
        assert_eq!(data.get("custom"), Some(&Tag::Byte(1)));
        assert_eq!(root.get("RootKey"), Some(&Tag::Int(2)));
        // The existing keys keep their position.
        let keys: Vec<&str> = data.iter().map(|(k, _)| k).take(4).collect();
        assert_eq!(
            keys,
            ["Time", "Bukkit.Version", PAPER_SPAWN_DIMENSION, "custom"]
        );

        // Absent: added.
        let mut bare = Compound::new();
        apply_save(&mut bare, &save, "w", 0);
        assert_eq!(
            bare.compound("Data").unwrap().string(PAPER_SPAWN_DIMENSION),
            Some(OVERWORLD)
        );
    }

    #[test]
    fn new_world_document() {
        let options = NewWorldOptions {
            seed: 1,
            game_mode: GameMode::Creative,
            difficulty: Difficulty::Hard,
            hardcore: true,
            preset: crate::WorldPreset::Flat(plank_ports::FlatSettings::classic()),
            generate_structures: false,
            spawn_y: -60,
        };
        let root = new_world("world", &options, 99);
        assert_eq!(root.len(), 1);
        let data = root.compound("Data").unwrap();
        let keys: Vec<&str> = data.iter().map(|(k, _)| k).collect();
        assert_eq!(
            keys,
            [
                "DataVersion",
                "version",
                "Version",
                "LevelName",
                "GameType",
                "difficulty_settings",
                "allowCommands",
                "initialized",
                "spawn",
                "Time",
                "LastPlayed",
                "ServerBrands",
                "WasModded",
                "version_history",
                "DataPacks",
                PAPER_SPAWN_DIMENSION,
            ]
        );
        assert_eq!(data.get("GameType"), Some(&Tag::Int(1)));
        assert_eq!(
            difficulty(data),
            DifficultySettings {
                difficulty: Difficulty::Hard,
                hardcore: true,
                locked: false
            }
        );
        assert_eq!(
            data.compound("spawn").unwrap().get("pos"),
            Some(&Tag::IntArray(vec![0, -60, 0]))
        );
        assert_eq!(data.get("LastPlayed"), Some(&Tag::Long(99)));
        // The new document passes the gate.
        assert!(check(&root, Path::new("w/level.dat"), "world").is_ok());
    }

    #[test]
    fn missing_difficulty_settings_mean_vanillas_default() {
        assert_eq!(difficulty(&Compound::new()).difficulty, Difficulty::Normal);
        assert_eq!(difficulty(&Compound::new()), DifficultySettings::DEFAULT);
    }

    #[test]
    fn gate_cases() {
        let level = |data: Compound| Compound::new().with("Data", data);
        let good = || {
            Compound::new()
                .with("DataVersion", 5023i32)
                .with("version", 19133i32)
        };
        let file = Path::new("w/level.dat");
        assert!(check(&level(good()), file, "w").is_ok());
        assert!(check(&level(good().with("version", 19132i32)), file, "w").is_ok());
        assert!(check(&level(good().with("DataVersion", 5016i32)), file, "w").is_ok());
        assert!(
            check(
                &level(good().with("Version", Compound::new().with("Series", "main"))),
                file,
                "w"
            )
            .is_ok()
        );
        // A non-string series reads as the default, like vanilla's `asString("main")`.
        assert!(
            check(
                &level(good().with("Version", Compound::new().with("Series", 1i32))),
                file,
                "w"
            )
            .is_ok()
        );

        let error = check(&level(good().with("DataVersion", 4903i32)), file, "w").unwrap_err();
        assert!(
            matches!(&error, OpenError::TooOld { found, .. } if found == "4903"),
            "{error:?}"
        );
        let error = check(&level(good().with("DataVersion", 5024i32)), file, "w").unwrap_err();
        assert!(
            matches!(error, OpenError::TooNew { found: 5024, .. }),
            "{error:?}"
        );
        let error =
            check(&level(Compound::new().with("version", 19133i32)), file, "w").unwrap_err();
        assert!(
            matches!(&error, OpenError::TooOld { found, .. } if found == "none"),
            "{error:?}"
        );
        let error = check(&Compound::new(), file, "w").unwrap_err();
        assert!(matches!(error, OpenError::TooOld { .. }), "{error:?}");

        let error = check(&level(good().with("version", 19131i32)), file, "w").unwrap_err();
        assert_eq!(error.to_string(), "Unknown data version: 4abb");
        let mut unversioned = good();
        unversioned.remove("version");
        let error = check(&level(unversioned), file, "w").unwrap_err();
        assert_eq!(error.to_string(), "Unknown data version: 0");

        let error = check(
            &level(good().with("Version", Compound::new().with("Series", "ccpreview"))),
            file,
            "w",
        )
        .unwrap_err();
        assert!(
            matches!(error, OpenError::LevelUnreadable { .. }),
            "{error:?}"
        );
        assert!(error.to_string().contains("'ccpreview' series"), "{error}");
    }
}
