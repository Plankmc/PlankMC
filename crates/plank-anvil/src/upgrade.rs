//! The adjacent-version world upgrade, run only on a numbered copy.
//!
//! v1.0 can move a world from 26.3 (data version 5016 to 5023) or from 26.4 (5136, and the
//! 26.4.1 pre-releases 5137 to 5140) to 26.4.1 (5141). It deliberately does not reimplement
//! `DataFixerUpper`: it applies only the fixes vanilla registers between the versions, in the
//! order they run, and refuses anything else. A document must carry a source version this
//! module knows; a document at another version stops the upgrade instead of being guessed at.
//!
//! The one fix registered after 26.4 is 5138: a chunk's stored `WORLD_SURFACE`, `OCEAN_FLOOR`,
//! `MOTION_BLOCKING` and `MOTION_BLOCKING_NO_LEAVES` heightmaps are dropped, so the chunk
//! recomputes them when it loads (see [`clear_heightmaps`]). A 26.3 world gets the 26.3 to 26.4
//! fixes and then that one. The 26.4.1 pre-releases 5137 to 5140 are treated as 26.4 data: the
//! 5138 fix runs on the records older than it and nothing else changes, because no other data
//! fix was registered between 26.4 and 26.4.1.
//!
//! An upgrade writes a marker file in the copy before it changes anything and removes it
//! only when every file is done. A start that finds the marker refuses the world, so an
//! interrupted upgrade is never opened as if it were complete. The original world is never
//! touched: the caller upgrades a copy made by [`crate::world_copy`].

use std::fs;
use std::io;
use std::panic::resume_unwind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use plank_data::GameVersion;
use plank_nbt::{Compound, Tag};
use plank_types::ChunkPos;
use tracing::info;

use crate::error::{EncodeError, NbtFileError, RegionError};
use crate::nbt_file;
use crate::region::{OpenMode, RawRecord, RegionFile, SlotState};

/// The file that says a world holds no record the 26.4 mode has to upgrade first
/// ([`records_are_current`]).
pub const RECORDS_MARKER: &str = ".plank-records";

/// The marker file an in-progress upgrade leaves in the copy.
pub const MARKER: &str = ".plank-upgrade";

/// The oldest data version with exactly the 26.3 stored format (26.3 snapshot 1); 26.3 mode
/// opens it, so the upgrader treats it as 26.3 source data.
pub const OLDEST_26_3: i32 = 5016;

/// The data version of the 26.4 release, the first one that is upgraded in place to 26.4.1.
pub const FIRST_26_4: i32 = 5136;

/// The last data version before the 26.4.1 release (the newest pre-release).
pub const LAST_BEFORE_26_4_1: i32 = 5140;

/// How many damaged or carried records a survey or upgrade names in the log.
const NAMED_RECORDS: usize = 20;

/// The data version of the fix that drops the stored heightmaps of a chunk.
pub const CLEAR_HEIGHTMAPS: i32 = 5138;

/// The game version whose stored format `data_version` has for a world that can be upgraded:
/// 5016..=5023 is 26.3, 5136..=5141 is 26.4 and 26.4.1.
pub fn source_version(data_version: i32) -> Option<GameVersion> {
    match data_version {
        OLDEST_26_3..=5023 => Some(GameVersion::V26_3),
        FIRST_26_4..=5141 => Some(GameVersion::V26_4),
        _ => None,
    }
}

/// Whether a stored `data_version` is one the upgrade rewrites: 26.3 (5016..=5023), 26.4
/// (5136) or a 26.4.1 pre-release (5137..=5140). The release itself (5141) needs nothing.
pub const fn is_upgradable(data_version: i32) -> bool {
    matches!(data_version, OLDEST_26_3..=5023 | FIRST_26_4..=LAST_BEFORE_26_4_1)
}

/// Whether `data_version` is 26.3 data, which also needs the 26.3 to 26.4 fixes.
const fn is_26_3(data_version: i32) -> bool {
    matches!(data_version, OLDEST_26_3..=5023)
}

/// The release a stored `data_version` belongs to, for messages.
pub fn stored_release(data_version: i32) -> Option<&'static str> {
    match data_version {
        OLDEST_26_3..=5023 => Some("26.3"),
        FIRST_26_4 => Some("26.4"),
        5137..=LAST_BEFORE_26_4_1 => Some("a 26.4.1 pre-release"),
        5141 => Some("26.4.1"),
        _ => None,
    }
}

/// The marker contents of a world whose upgrade did not finish, if any.
pub fn interrupted(world: &Path) -> Option<String> {
    fs::read_to_string(world.join(MARKER)).ok()
}

/// Removes the marker when the upgrade finished; an unfinished upgrade keeps it.
#[derive(Debug)]
pub struct UpgradeMarker {
    path: PathBuf,
    finished: bool,
}

impl UpgradeMarker {
    /// Writes the marker (synced) before the first change.
    pub fn begin(world: &Path, from: GameVersion, to: GameVersion) -> Result<Self, UpgradeError> {
        let path = world.join(MARKER);
        let text = format!(
            "Plank world upgrade in progress: {} -> {} ({}).\n\
             This copy is incomplete. Delete it and copy the original again.\n",
            from.family(),
            to.release_name(),
            to.data_version()
        );
        // Written and flushed through one handle: Windows refuses to flush a read-only one.
        fs::File::create(&path)
            .and_then(|mut file| {
                io::Write::write_all(&mut file, text.as_bytes())?;
                file.sync_all()
            })
            .map_err(|source| UpgradeError::Io {
                path: path.clone(),
                source,
            })?;
        sync_dir(world)?;
        Ok(Self {
            path,
            finished: false,
        })
    }

    /// Removes the marker: the copy is complete.
    pub fn finish(mut self) -> Result<(), UpgradeError> {
        fs::remove_file(&self.path).map_err(|source| UpgradeError::Io {
            path: self.path.clone(),
            source,
        })?;
        if let Some(parent) = self.path.parent() {
            sync_dir(parent)?;
        }
        self.finished = true;
        Ok(())
    }
}

/// `Data.LastPlayed` of the world's `level.dat`, when that file is at the version the
/// upgrade produces. Every server writes a new value each time it saves the level.
fn current_last_played(world: &Path) -> Option<i64> {
    let root = ["level.dat", "level.dat_old"]
        .iter()
        .find_map(|file| nbt_file::read_gzip_nbt(&world.join(file)).ok().flatten())?;
    let data = root.compound("Data")?;
    (data.int("DataVersion") == Some(to_data_version()))
        .then(|| data.long("LastPlayed"))
        .flatten()
}

/// The contents of [`RECORDS_MARKER`] for a level last saved at `last_played`.
fn records_marker_text(last_played: i64) -> String {
    format!("version={}\nlast-played={last_played}\n", to_data_version())
}

/// Whether an earlier survey or upgrade of this world still stands: it found no 26.3 record
/// or player file, and `level.dat` was not saved since. The second condition is what makes
/// the answer safe to trust: a server that used the world meanwhile saved the level, so
/// `LastPlayed` differs and the world is surveyed again. Files copied into a stopped world by
/// hand do not change it; removing [`RECORDS_MARKER`] forces a new survey.
pub fn records_are_current(world: &Path) -> bool {
    let Some(last_played) = current_last_played(world) else {
        return false;
    };
    fs::read_to_string(world.join(RECORDS_MARKER))
        .is_ok_and(|text| text == records_marker_text(last_played))
}

/// Writes [`RECORDS_MARKER`]: only for a world known to hold no 26.3 record or player file.
/// Nothing is written when the world has no `level.dat` at 26.4.1 yet.
pub fn mark_records_current(world: &Path) -> io::Result<()> {
    let Some(last_played) = current_last_played(world) else {
        return Ok(());
    };
    let temp = world.join(format!("{RECORDS_MARKER}.tmp"));
    fs::write(&temp, records_marker_text(last_played))?;
    fs::rename(temp, world.join(RECORDS_MARKER))
}

/// What an upgrade changed.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct UpgradeReport {
    /// Chunk records rewritten.
    pub chunks: usize,
    /// Entity records rewritten.
    pub entity_records: usize,
    /// POI records rewritten.
    pub poi_records: usize,
    /// Player files rewritten.
    pub player_files: usize,
    /// Saved-data files rewritten.
    pub saved_data_files: usize,
    /// Records older than 26.3, kept untouched: only the adjacent upgrade is supported.
    pub older_records: usize,
    /// Records with no `DataVersion`, kept untouched: damage, not age.
    pub missing_version_records: usize,
    /// Player or saved-data files older than 26.3, carried unchanged.
    pub older_documents: usize,
    /// Records that cannot be decoded, carried unchanged.
    pub damaged_records: usize,
    /// Player or saved-data files that cannot be read, carried unchanged.
    pub damaged_documents: usize,
    /// Player or saved-data files with no `DataVersion`, carried unchanged.
    pub unversioned_documents: usize,
    /// How many carried records were named in the log (at most 20).
    pub named_records: usize,
}

/// One kind of region record, counted before an upgrade asks.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct RecordSurvey {
    /// Records the upgrade rewrites: 26.3 (5016-5023) and 26.4 (5136-5140).
    pub upgradable: usize,
    /// Of those, the 26.3 records: the 26.4 mode cannot read them as they are.
    pub from_26_3: usize,
    /// Records already at 26.4.1.
    pub current: usize,
    /// Records older than 26.3: kept untouched, not shown in 26.4 until upgraded.
    pub older: usize,
    /// Records with no `DataVersion`: kept untouched, damage rather than age.
    pub missing_version: usize,
    /// Records newer than the source that are not the target: the upgrade must refuse.
    pub newer: usize,
}

impl RecordSurvey {
    /// The records that stay on disk as they are.
    pub fn stays_behind(&self) -> usize {
        self.older + self.missing_version
    }

    /// Adds the counts of `other`.
    fn add(&mut self, other: Self) {
        self.upgradable += other.upgradable;
        self.from_26_3 += other.from_26_3;
        self.current += other.current;
        self.older += other.older;
        self.missing_version += other.missing_version;
        self.newer += other.newer;
    }
}

/// What an upgrade would find in the world's region records, before it asks.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Survey {
    /// `region/` records.
    pub chunks: RecordSurvey,
    /// `entities/` records.
    pub entity_records: RecordSurvey,
    /// `poi/` records.
    pub poi_records: RecordSurvey,
    /// Player or saved-data files older than 26.3: carried unchanged.
    pub older_documents: usize,
    /// Region records that cannot be read or decoded: carried unchanged.
    pub damaged_records: usize,
    /// Player or saved-data files that cannot be read: carried unchanged.
    pub damaged_documents: usize,
    /// Player or saved-data files with no `DataVersion`: carried unchanged.
    pub unversioned_documents: usize,
    /// Player files stored by 26.3: the 26.4 mode cannot read them as they are.
    pub players_26_3: usize,
    /// Chunks that were never finished (no light yet): generated anew when first loaded.
    pub unfinished_chunks: usize,
    /// Region files read for the counts.
    pub region_files: usize,
}

impl Survey {
    /// Whether every record can be upgraded or is already 26.4, so nothing stays behind.
    pub fn is_clean(&self) -> bool {
        let kinds = [self.chunks, self.entity_records, self.poi_records];
        kinds.iter().all(|kind| kind.stays_behind() == 0)
    }

    /// Whether a record is newer than the source and not the target: the upgrade would fail
    /// after the copy, so the guard refuses before asking.
    pub fn has_newer(&self) -> bool {
        let kinds = [self.chunks, self.entity_records, self.poi_records];
        kinds.iter().any(|kind| kind.newer > 0)
    }

    /// Whether a record or player file is still stored by 26.3, which the 26.4 mode
    /// neither reads nor writes: the world has to be upgraded before it is used.
    pub fn has_26_3_data(&self) -> bool {
        let kinds = [self.chunks, self.entity_records, self.poi_records];
        kinds.iter().any(|kind| kind.from_26_3 > 0) || self.players_26_3 > 0
    }

    /// Adds the counts of `other`.
    fn add(&mut self, other: &Self) {
        self.chunks.add(other.chunks);
        self.entity_records.add(other.entity_records);
        self.poi_records.add(other.poi_records);
        self.older_documents += other.older_documents;
        self.damaged_records += other.damaged_records;
        self.damaged_documents += other.damaged_documents;
        self.unversioned_documents += other.unversioned_documents;
        self.players_26_3 += other.players_26_3;
        self.unfinished_chunks += other.unfinished_chunks;
        self.region_files += other.region_files;
    }

    /// `(chunks, entity records, POI records)` that stay on disk as they are.
    pub fn stays_behind(&self) -> (usize, usize, usize) {
        (
            self.chunks.stays_behind(),
            self.entity_records.stays_behind(),
            self.poi_records.stays_behind(),
        )
    }
}

/// Counts the region records of every dimension by data version, without writing anything.
///
/// It reads every record (the same cost as the upgrade itself), because the operator must
/// know before accepting the copy how many records will stay behind. Region files are read
/// on as many threads as the machine has.
pub fn survey_world(world: &Path) -> Result<Survey, UpgradeError> {
    let mut files = Vec::new();
    for dimension in dimensions(world)? {
        let name = dimension_name(world, &dimension);
        for (folder, kind) in [
            ("region", RecordKind::Chunk),
            ("entities", RecordKind::Entities),
            ("poi", RecordKind::Poi),
        ] {
            for file in region_files(&dimension.join(folder))? {
                files.push((file, kind, name.clone()));
            }
        }
    }
    let next = AtomicUsize::new(0);
    let named = AtomicUsize::new(0);
    let threads = std::thread::available_parallelism()
        .map_or(1, std::num::NonZeroUsize::get)
        .min(files.len());
    let parts = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                scope.spawn(|| {
                    let mut part = Survey::default();
                    while let Some((file, kind, dimension)) =
                        files.get(next.fetch_add(1, Ordering::Relaxed))
                    {
                        survey_region(file, *kind, dimension, &named, &mut part)?;
                    }
                    Ok::<_, UpgradeError>(part)
                })
            })
            .collect();
        workers
            .into_iter()
            .map(|worker| worker.join().unwrap_or_else(|panic| resume_unwind(panic)))
            .collect::<Vec<_>>()
    });
    let mut survey = Survey::default();
    for part in parts {
        survey.add(&part?);
    }
    // Player and saved-data documents too: the ones too old, damaged or without a version
    // are carried unchanged.
    for file in player_files(world)? {
        let read = nbt_file::read_gzip_nbt(&file);
        if let Ok(Some(root)) = &read
            && root.int("DataVersion").is_some_and(is_26_3)
        {
            survey.players_26_3 += 1;
        }
        survey_document(read, &mut survey)?;
    }
    for file in saved_data_files(world)? {
        survey_document(nbt_file::read_nbt_any(&file), &mut survey)?;
    }
    Ok(survey)
}

/// The document of a read, or why its content is damaged (the inner error). A file that
/// cannot be read at the moment is not damage: it stops the caller, naming the file.
fn readable(
    read: Result<Option<Compound>, NbtFileError>,
) -> Result<Result<Option<Compound>, NbtFileError>, UpgradeError> {
    match read {
        Err(NbtFileError::Io { path, source }) => Err(UpgradeError::Io { path, source }),
        other => Ok(other),
    }
}

/// Counts one player or saved-data document that the upgrade will carry unchanged.
fn survey_document(
    read: Result<Option<Compound>, NbtFileError>,
    survey: &mut Survey,
) -> Result<(), UpgradeError> {
    match readable(read)? {
        Ok(Some(root)) => match version_decision(&root) {
            VersionDecision::Carry => survey.older_documents += 1,
            VersionDecision::Unversioned => survey.unversioned_documents += 1,
            _ => {}
        },
        Ok(None) => {}
        Err(_) => survey.damaged_documents += 1,
    }
    Ok(())
}

/// The player files of a world: `players/data` (the 26.x layout) and `playerdata`.
fn player_files(world: &Path) -> Result<Vec<PathBuf>, UpgradeError> {
    let mut files = Vec::new();
    dat_files(&world.join("players").join("data"), &mut files)?;
    dat_files(&world.join("playerdata"), &mut files)?;
    files.sort();
    Ok(files)
}

/// The saved-data files of a world: every `.dat` under `data/`, in all dimensions.
fn saved_data_files(world: &Path) -> Result<Vec<PathBuf>, UpgradeError> {
    let mut files = Vec::new();
    dat_files(&world.join("data"), &mut files)?;
    for dimension in dimensions(world)?.into_iter().skip(1) {
        dat_files(&dimension.join("data"), &mut files)?;
    }
    Ok(files)
}

/// The region files of `dir`, sorted; none when the folder does not exist.
fn region_files(dir: &Path) -> Result<Vec<PathBuf>, UpgradeError> {
    let mut files = list(dir)?;
    files.retain(|path| path.extension().is_some_and(|ext| ext == "mca"));
    Ok(files)
}

/// The record at `pos` with its document, or why it cannot be had. A damaged record is the
/// inner error; the outer one is an I/O error, which stops the caller.
fn read_record(
    region: &mut RegionFile,
    pos: ChunkPos,
) -> Result<Result<Option<(RawRecord, Compound)>, String>, UpgradeError> {
    match region.slot_state(pos) {
        SlotState::Empty => return Ok(Ok(None)),
        SlotState::Protected => {
            return Ok(Err("its region header entry is invalid".to_owned()));
        }
        SlotState::Present => {}
    }
    let record = match region.read(pos) {
        Ok(Some(record)) => record,
        Ok(None) => return Ok(Ok(None)),
        Err(RegionError::Corrupt { reason, .. }) => {
            // Its sectors must not be given to another record.
            region.mark_corrupt(pos);
            return Ok(Err(reason));
        }
        Err(error) => return Err(error.into()),
    };
    let (bytes, error) = record.decompress_prefix(crate::region::WORLD_RECORD_BYTES);
    if let Some(error) = error {
        return Ok(Err(format!("it does not decompress: {error}")));
    }
    Ok(match plank_nbt::from_world_file_prefix(&bytes) {
        Ok((_, root, _)) => Ok(Some((record, root))),
        Err(parse) => Err(format!("it is not NBT: {parse}")),
    })
}

/// [`survey_world`] over one region file.
fn survey_region(
    file: &Path,
    kind: RecordKind,
    dimension: &str,
    named: &AtomicUsize,
    survey: &mut Survey,
) -> Result<(), UpgradeError> {
    survey.region_files += 1;
    let Some(mut region) = RegionFile::open(file, OpenMode::ReadOnly)? else {
        return Ok(());
    };
    for pos in region.occupied() {
        let root = match read_record(&mut region, pos)? {
            Ok(Some((_, root))) => root,
            Ok(None) => continue,
            Err(reason) => {
                survey.damaged_records += 1;
                if named.fetch_add(1, Ordering::Relaxed) < NAMED_RECORDS {
                    tracing::warn!(
                        "Chunk [{}, {}] in {} is damaged ({reason}); it is carried over unchanged",
                        pos.x,
                        pos.z,
                        file.display()
                    );
                }
                continue;
            }
        };
        let count = match kind {
            RecordKind::Chunk => &mut survey.chunks,
            RecordKind::Entities => &mut survey.entity_records,
            RecordKind::Poi => &mut survey.poi_records,
        };
        match root.int("DataVersion") {
            Some(version) if is_upgradable(version) => {
                count.upgradable += 1;
                if is_26_3(version) {
                    count.from_26_3 += 1;
                }
            }
            Some(version) if version == to_data_version() => count.current += 1,
            Some(version) if version < OLDEST_26_3 => count.older += 1,
            Some(_) => count.newer += 1,
            None => count.missing_version += 1,
        }
        if kind == RecordKind::Chunk && is_unfinished(root, dimension) {
            survey.unfinished_chunks += 1;
        }
    }
    Ok(())
}

/// Whether the chunk record `root` of an upgradable or current version was never finished,
/// so that the upgraded world generates it anew.
fn is_unfinished(mut root: Compound, dimension: &str) -> bool {
    let Some(version) = root.int("DataVersion") else {
        return false;
    };
    if !is_upgradable(version) && version != to_data_version() {
        return false;
    }
    let status = root
        .string(if is_26_3(version) { "Status" } else { "status" })
        .map(|status| namespaced(Some(status)));
    // Most records are finished: nothing to convert for them.
    if matches!(status.as_deref(), None | Some("minecraft:full")) {
        return false;
    }
    if is_26_3(version) {
        fix_chunk(&mut root, dimension);
    }
    crate::codec::generated_anew_in_26_4(&root)
}

/// The data version the upgrade produces.
const fn to_data_version() -> i32 {
    GameVersion::V26_4.data_version()
}

/// Upgrades `world` in place from `from` to `to`. Only an upgrade to the 26.4 mode (26.4.1)
/// is supported, from a 26.3 world or from a 26.4 one; every record is converted by its own
/// stored `DataVersion`, so `from` only says which worlds the caller meant.
///
/// The caller must already be working on a copy. On error the marker stays, so the next
/// start refuses the copy.
pub fn upgrade_world(
    world: &Path,
    from: GameVersion,
    to: GameVersion,
) -> Result<UpgradeReport, UpgradeError> {
    if !(matches!(from, GameVersion::V26_3 | GameVersion::V26_4) && to == GameVersion::V26_4) {
        return Err(UpgradeError::Unsupported {
            world: world.to_path_buf(),
            from,
            to,
        });
    }
    let marker = UpgradeMarker::begin(world, from, to)?;
    let mut report = UpgradeReport::default();
    upgrade_level_dat(world)?;
    upgrade_saved_data(world, &mut report)?;
    upgrade_players(world, &mut report)?;
    for dimension in dimensions(world)? {
        let name = dimension_name(world, &dimension);
        for (folder, kind) in [
            ("region", RecordKind::Chunk),
            ("entities", RecordKind::Entities),
            ("poi", RecordKind::Poi),
        ] {
            upgrade_region_dir(&dimension.join(folder), kind, &name, &mut report)?;
        }
    }
    marker.finish()?;
    if report.older_records > 0 {
        tracing::warn!(
            "{} chunk, entity or POI records are older than 26.3 and were kept untouched; \
             open the world once in the Minecraft version that wrote them to upgrade them",
            report.older_records
        );
    }
    if report.missing_version_records > 0 {
        tracing::warn!(
            "{} chunk, entity or POI records had no DataVersion and were kept untouched",
            report.missing_version_records
        );
    }
    let carried = report.older_records
        + report.missing_version_records
        + report.damaged_records
        + report.older_documents;
    if carried > report.named_records {
        tracing::warn!(
            "{} more records or documents were carried over unchanged",
            carried - report.named_records
        );
    }
    info!(
        "Upgraded the world copy to Minecraft {}: {} chunks, {} entity records, {} POI \
         records, {} player files, {} saved-data files",
        to.release_name(),
        report.chunks,
        report.entity_records,
        report.poi_records,
        report.player_files,
        report.saved_data_files
    );
    Ok(report)
}

/// The dimension folders of a world: the overworld root and every folder under
/// `dimensions/<namespace>/<dimension>`. Only a missing `dimensions` folder means none: one
/// that cannot be listed stops the caller.
fn dimensions(world: &Path) -> Result<Vec<PathBuf>, UpgradeError> {
    let mut out = vec![world.to_path_buf()];
    for namespace in list(&world.join("dimensions"))? {
        if !is_folder(&namespace)? {
            continue;
        }
        // A dimension id may hold slashes (`my:deep/cave`), so its folders nest.
        let mut stack = vec![namespace];
        while let Some(dir) = stack.pop() {
            for entry in list(&dir)? {
                if is_folder(&entry)? {
                    stack.push(entry.clone());
                    out.push(entry);
                }
            }
        }
    }
    out.sort();
    Ok(out)
}

/// The entries of `dir`, sorted; none when it does not exist.
fn list(dir: &Path) -> Result<Vec<PathBuf>, UpgradeError> {
    let error = |source| UpgradeError::Io {
        path: dir.to_path_buf(),
        source,
    };
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(found) if found.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(source) => return Err(error(source)),
    };
    let mut paths = entries
        .map(|entry| entry.map(|entry| entry.path()).map_err(error))
        .collect::<Result<Vec<_>, _>>()?;
    paths.sort();
    Ok(paths)
}

/// Whether `path` is a folder, following links; a missing target is not one.
fn is_folder(path: &Path) -> Result<bool, UpgradeError> {
    match fs::metadata(path) {
        Ok(found) => Ok(found.is_dir()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(source) => Err(UpgradeError::Io {
            path: path.to_path_buf(),
            source,
        }),
    }
}

/// The dimension id of a folder: `dimensions/minecraft/the_nether` is
/// `minecraft:the_nether`; the world root is the overworld.
fn dimension_name(world: &Path, dir: &Path) -> String {
    if dir == world {
        return "minecraft:overworld".to_owned();
    }
    let rest = dir.strip_prefix(world.join("dimensions")).unwrap_or(dir);
    let parts: Vec<String> = rest
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    if parts.len() >= 2 {
        // The whole path after the namespace is the dimension's path (`deep/cave`).
        format!("{}:{}", parts[0], parts[1..].join("/"))
    } else {
        "minecraft:overworld".to_owned()
    }
}

// --- level.dat ------------------------------------------------------------------------------

/// Rewrites `level.dat`'s version keys and its embedded single-player player.
fn upgrade_level_dat(world: &Path) -> Result<(), UpgradeError> {
    let path = world.join("level.dat");
    let Some(mut root) = nbt_file::read_gzip_nbt(&path)? else {
        return Ok(());
    };
    let data = root.compound_entry("Data");
    match version_decision(data) {
        VersionDecision::Upgrade => {}
        // Already 26.4: the copy is usable as it is.
        VersionDecision::Upgraded => return Ok(()),
        // The level file is the world's identity: an old, newer or unversioned one cannot
        // be carried into a copy that would open (the other files can, the level cannot).
        VersionDecision::Carry | VersionDecision::Unversioned | VersionDecision::Newer => {
            return Err(UpgradeError::StoredVersion {
                file: path,
                found: data.int("DataVersion"),
            });
        }
    }
    let from_26_3 = data.int("DataVersion").is_some_and(is_26_3);
    data.insert("DataVersion", GameVersion::V26_4.data_version());
    data.insert("version", 19133);
    data.insert(
        "Version",
        Compound::new()
            .with("Name", GameVersion::V26_4.release_name())
            .with("Id", GameVersion::V26_4.data_version())
            .with("Snapshot", false)
            .with("Series", "main"),
    );
    let mut history: Vec<i32> = data
        .list("version_history")
        .unwrap_or_default()
        .iter()
        .map(|entry| entry.to_int().unwrap_or(-1))
        .collect();
    if history.last() != Some(&GameVersion::V26_4.data_version()) {
        history.push(GameVersion::V26_4.data_version());
    }
    data.insert(
        "version_history",
        Tag::List(history.into_iter().map(Tag::Int).collect()),
    );
    if let Some(player) = data.compound_mut("Player") {
        player.insert("DataVersion", GameVersion::V26_4.data_version());
        if from_26_3 {
            fix_items_tree(player);
        }
    }
    write_gzip(&path, &root)
}

// --- saved data and players ------------------------------------------------------------------

/// Stamps every `.dat` document under `data/` (all dimensions) and fixes the items of those
/// the official fixer reaches items in.
fn upgrade_saved_data(world: &Path, report: &mut UpgradeReport) -> Result<(), UpgradeError> {
    for dimension in dimensions(world)? {
        let data = dimension.join("data");
        let mut files = Vec::new();
        dat_files(&data, &mut files)?;
        for file in files {
            let read = nbt_file::read_nbt_any(&file);
            let Some(mut root) = upgradable_document(report, &file, read)? else {
                continue;
            };
            let from_26_3 = root.int("DataVersion").is_some_and(is_26_3);
            root.insert("DataVersion", GameVersion::V26_4.data_version());
            if from_26_3 && file.strip_prefix(&data).is_ok_and(holds_texts) {
                fix_items_tree(&mut root);
            }
            write_gzip(&file, &root)?;
            report.saved_data_files += 1;
        }
    }
    Ok(())
}

/// Whether the saved document at `path`, relative to its `data` folder, is one whose items the
/// official fixer converts. It does so only inside a text that shows an item, and only the
/// scoreboard, the custom boss bars and the maps (banner names) have typed texts. Every other
/// document, command storage and unknown ones included, is free-form to it. Both layouts
/// count: `minecraft/<id>.dat` and the older flat names.
fn holds_texts(path: &Path) -> bool {
    let map = |name: &str, prefix: &str| {
        name.strip_prefix(prefix)
            .and_then(|rest| rest.strip_suffix(".dat"))
            .is_some_and(|id| !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit()))
    };
    let parts: Option<Vec<_>> = path.iter().map(std::ffi::OsStr::to_str).collect();
    match parts.unwrap_or_default().as_slice() {
        ["scoreboard.dat"] | ["minecraft", "scoreboard.dat" | "custom_boss_events.dat"] => true,
        ["minecraft", "maps", name] => map(name, ""),
        [name] => map(name, "map_"),
        _ => false,
    }
}

/// Fixes every player file under `playerdata/`.
fn upgrade_players(world: &Path, report: &mut UpgradeReport) -> Result<(), UpgradeError> {
    for file in player_files(world)? {
        let read = nbt_file::read_gzip_nbt(&file);
        let Some(mut root) = upgradable_document(report, &file, read)? else {
            continue;
        };
        let from_26_3 = root.int("DataVersion").is_some_and(is_26_3);
        root.insert("DataVersion", GameVersion::V26_4.data_version());
        if from_26_3 {
            fix_items_tree(&mut root);
        }
        write_gzip(&file, &root)?;
        report.player_files += 1;
    }
    Ok(())
}

/// The document of `file` when the upgrade has to rewrite it. One that cannot be read, has
/// no `DataVersion` or is older than 26.3 is carried over byte for byte, counted and named; a
/// newer one stops the upgrade.
fn upgradable_document(
    report: &mut UpgradeReport,
    file: &Path,
    read: Result<Option<Compound>, NbtFileError>,
) -> Result<Option<Compound>, UpgradeError> {
    let root = match readable(read)? {
        Ok(Some(root)) => root,
        Ok(None) => return Ok(None),
        Err(error) => {
            report.damaged_documents += 1;
            carry_document(report, file, &format!("cannot be read ({error})"));
            return Ok(None);
        }
    };
    match version_decision(&root) {
        VersionDecision::Upgrade => return Ok(Some(root)),
        VersionDecision::Upgraded => {}
        VersionDecision::Carry => {
            report.older_documents += 1;
            carry_document(report, file, "is older than 26.3");
        }
        VersionDecision::Unversioned => {
            report.unversioned_documents += 1;
            carry_document(report, file, "has no DataVersion");
        }
        VersionDecision::Newer => {
            return Err(UpgradeError::StoredVersion {
                file: file.to_path_buf(),
                found: root.int("DataVersion"),
            });
        }
    }
    Ok(None)
}

/// Every `*.dat` under `dir`, recursively, sorted.
fn dat_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), UpgradeError> {
    for path in list(dir)? {
        // A link that cannot be followed is left to the read, which names it.
        if path.is_dir() {
            dat_files(&path, out)?;
        } else if path.extension().is_some_and(|ext| ext == "dat") {
            out.push(path);
        }
    }
    Ok(())
}

// --- region-backed records: chunks, entities, POI -------------------------------------------

/// The kind of document stored in a region record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecordKind {
    Chunk,
    Entities,
    Poi,
}

/// Rewrites every record in the region files of `dir`.
fn upgrade_region_dir(
    dir: &Path,
    kind: RecordKind,
    dimension: &str,
    report: &mut UpgradeReport,
) -> Result<(), UpgradeError> {
    for file in region_files(dir)? {
        upgrade_region(&file, kind, dimension, report)?;
    }
    Ok(())
}

/// Names one carried record in the log, at most 20 per world, and counts the rest.
fn name_record(report: &mut UpgradeReport, what: &str, file: &Path, pos: ChunkPos) {
    if report.named_records < NAMED_RECORDS {
        tracing::warn!(
            "Chunk [{}, {}] in {} is {what}; it is carried over unchanged and never written",
            pos.x,
            pos.z,
            file.display()
        );
        report.named_records += 1;
    }
}

/// Rewrites the records of one region file. A damaged record is carried over byte for byte
/// (never written); only an I/O error stops the upgrade.
fn upgrade_region(
    file: &Path,
    kind: RecordKind,
    dimension: &str,
    report: &mut UpgradeReport,
) -> Result<(), UpgradeError> {
    let Some(mut region) = RegionFile::open(file, OpenMode::ReadWrite)? else {
        return Ok(());
    };
    for pos in region.occupied() {
        let (record, mut root) = match read_record(&mut region, pos)? {
            Ok(Some(read)) => read,
            Ok(None) => continue,
            Err(_) => {
                report.damaged_records += 1;
                name_record(report, "damaged", file, pos);
                continue;
            }
        };
        let stored = root.int("DataVersion");
        match stored {
            // 5016-5023 all have exactly the 26.3 stored format (gate.rs); 5136-5140 are
            // 26.4 data, which only the 5138 heightmap fix reaches.
            Some(version) if is_upgradable(version) => {}
            Some(version) if version == GameVersion::V26_4.data_version() => continue,
            // A chunk nobody visited since an earlier update: vanilla would run the whole
            // datafixer chain, Plank only knows the adjacent step. Keep it byte for byte
            // (it is never overwritten) and report it, instead of refusing the whole world.
            Some(version) if version < OLDEST_26_3 => {
                report.older_records += 1;
                name_record(report, "older", file, pos);
                continue;
            }
            // No version is damage, not age: report it apart, with where it is.
            None => {
                report.missing_version_records += 1;
                name_record(report, "without a DataVersion", file, pos);
                continue;
            }
            found => {
                return Err(UpgradeError::StoredVersion {
                    file: file.to_path_buf(),
                    found,
                });
            }
        }
        let from_26_3 = stored.is_some_and(is_26_3);
        match kind {
            RecordKind::Chunk => {
                if from_26_3 {
                    fix_chunk(&mut root, dimension);
                }
                if stored.is_some_and(|version| version < CLEAR_HEIGHTMAPS) {
                    clear_heightmaps(&mut root);
                }
            }
            RecordKind::Entities => {
                if from_26_3 {
                    fix_items_tree(&mut root);
                }
            }
            RecordKind::Poi => {}
        }
        root.insert("DataVersion", GameVersion::V26_4.data_version());
        let raw = plank_nbt::to_file_bytes("", &root).map_err(EncodeError::from)?;
        let Some(compression) = record.compression() else {
            return Err(UpgradeError::Decode {
                file: file.to_path_buf(),
                reason: format!(
                    "chunk [{}, {}] uses unknown compression id {}",
                    pos.x, pos.z, record.compression
                ),
            });
        };
        let compressed = compression
            .compress(&raw)
            .map_err(|source| UpgradeError::Io {
                path: file.to_path_buf(),
                source,
            })?;
        region.write(pos, compression, &compressed, region.timestamp(pos))?;
        match kind {
            RecordKind::Chunk => report.chunks += 1,
            RecordKind::Entities => report.entity_records += 1,
            RecordKind::Poi => report.poi_records += 1,
        }
    }
    region.sync()?;
    Ok(())
}

// --- the 5023 -> 5136 document fixes ---------------------------------------------------------

/// What to do with a stored document, by its `DataVersion`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VersionDecision {
    /// Fix it and write it.
    Upgrade,
    /// Already at the running version: leave it.
    Upgraded,
    /// Older than the adjacent step: carry it unchanged.
    Carry,
    /// No `DataVersion`: damage rather than age.
    Unversioned,
    /// Newer than the running version: stop, the world is not ours to touch.
    Newer,
}

/// The decision for one document.
fn version_decision(root: &Compound) -> VersionDecision {
    match root.int("DataVersion") {
        // Every 26.3 snapshot format is source data; the fixes are registered from 5023 on,
        // and no fix exists between 5016 and 5023 (gate.rs).
        Some(version) if is_upgradable(version) => VersionDecision::Upgrade,
        Some(version) if version == GameVersion::V26_4.data_version() => VersionDecision::Upgraded,
        Some(version) if version < OLDEST_26_3 => VersionDecision::Carry,
        Some(_) => VersionDecision::Newer,
        None => VersionDecision::Unversioned,
    }
}

/// Names one carried document (at most 20 per world).
fn carry_document(report: &mut UpgradeReport, file: &Path, what: &str) {
    if report.named_records < NAMED_RECORDS {
        tracing::warn!("{} {what}; it is carried over unchanged", file.display());
        report.named_records += 1;
    }
}

/// The 5138 fix on a chunk root: drops the stored `WORLD_SURFACE`, `OCEAN_FLOOR`,
/// `MOTION_BLOCKING` and `MOTION_BLOCKING_NO_LEAVES` heightmaps, whatever the chunk's status.
/// The chunk recomputes them when it loads (`codec::heightmaps` primes every missing one), which
/// is what cures rain falling in caves and monsters not spawning in chunks saved by older
/// versions. Other kinds (the `_WG` ones, unknown names) stay.
pub fn clear_heightmaps(root: &mut Compound) {
    if let Some(Tag::Compound(heightmaps)) = root.get_mut("Heightmaps") {
        for kind in [
            "WORLD_SURFACE",
            "OCEAN_FLOOR",
            "MOTION_BLOCKING",
            "MOTION_BLOCKING_NO_LEAVES",
        ] {
            heightmaps.remove(kind);
        }
    }
}

/// The 5116, 5122 and 5123 fixes on a chunk root.
fn fix_chunk(root: &mut Compound, dimension: &str) {
    // 5116: Status -> status, section biomes -> noise_biomes, below_zero_retrogen -> retrogen.
    if let Some(status) = root.remove("Status") {
        root.insert("status", status);
    }
    if let Some(Tag::List(sections)) = root.get_mut("sections") {
        for section in sections.iter_mut() {
            if let Tag::Compound(section) = section
                && let Some(biomes) = section.remove("biomes")
            {
                section.insert("noise_biomes", biomes);
            }
        }
    }
    if let Some(retrogen) = root.remove("below_zero_retrogen") {
        root.insert("retrogen", retrogen);
    }
    fix_status_and_retrogen(root);
    // 5122: blending data.
    fix_blending(root, dimension);
    // 5123: flowing fluid names in the tick lists.
    rename_fluid_ticks(root);
    // 5125: the default sounds of item components (block entities in the chunk).
    fix_items_tree(root);
}

/// The statuses whose biome container is not regenerated by the 5116 fix.
const STATUSES_WITHOUT_BIOMES: [&str; 4] = [
    "minecraft:empty",
    "minecraft:structure_starts",
    "minecraft:structure_references",
    "minecraft:noise_biomes",
];

/// Every chunk status in generation order (26.4's list).
const ALL_STATUSES: [&str; 11] = [
    "minecraft:empty",
    "minecraft:structure_starts",
    "minecraft:structure_references",
    "minecraft:noise_biomes",
    "minecraft:biomes",
    "minecraft:terrain",
    "minecraft:features",
    "minecraft:initialize_light",
    "minecraft:light",
    "minecraft:spawn",
    "minecraft:full",
];

/// A registry name with the default namespace, like vanilla's `ensureNamespaced`; a missing
/// value reads as `minecraft:empty`.
fn namespaced(value: Option<&str>) -> String {
    match value {
        Some(text) if text.contains(':') => text.to_owned(),
        Some(text) => format!("minecraft:{text}"),
        None => "minecraft:empty".to_owned(),
    }
}

/// 5116's status and retrogen rewrite: a chunk that still needs its biome container gets the
/// `noise_biomes` status and a retrogen record saying which statuses to rerun.
fn fix_status_and_retrogen(root: &mut Compound) {
    let status = namespaced(root.string("status"));
    let status = if status == "minecraft:biomes" {
        "minecraft:noise_biomes".to_owned()
    } else {
        status
    };
    root.insert("status", Tag::String(status.clone()));
    let needs_biomes = !STATUSES_WITHOUT_BIOMES.contains(&status.as_str());
    match root.compound("retrogen").cloned() {
        Some(mut retrogen) => {
            let target = namespaced(retrogen.string("target_status"));
            let rerun = statuses_to_rerun(&status, &target, needs_biomes);
            if needs_biomes {
                root.insert("status", Tag::from("minecraft:noise_biomes"));
            }
            retrogen.insert(
                "statuses_to_rerun",
                Tag::List(rerun.into_iter().map(Tag::String).collect()),
            );
            retrogen.insert("has_below_zero_retrogen", true);
            root.insert("retrogen", retrogen);
        }
        None if needs_biomes => {
            let retrogen = Compound::new()
                .with(
                    "statuses_to_rerun",
                    Tag::List(vec![Tag::String("minecraft:biomes".to_owned())]),
                )
                .with("target_status", Tag::String(status));
            root.insert("status", Tag::from("minecraft:noise_biomes"));
            root.insert("retrogen", retrogen);
        }
        None => {}
    }
}

/// The statuses after `status` up to `target`, stopping before a status that must not rerun.
fn statuses_to_rerun(status: &str, target: &str, always_include_biomes: bool) -> Vec<String> {
    let mut out = Vec::new();
    let mut collect = false;
    for rerun in ALL_STATUSES {
        if collect || (always_include_biomes && rerun == "minecraft:biomes") {
            out.push(rerun.to_owned());
        }
        if rerun == target {
            break;
        }
        if rerun == status {
            collect = true;
        }
    }
    out
}

/// The statuses whose blending data is skipped by 5122.
const STATUSES_TO_SKIP_BLENDING: [&str; 5] = [
    "minecraft:empty",
    "minecraft:structure_starts",
    "minecraft:structure_references",
    "minecraft:noise_biomes",
    "minecraft:biomes",
];

/// 5122: removes `blending_data` and rewrites it for overworld chunks that need it.
fn fix_blending(root: &mut Compound, dimension: &str) {
    root.remove("blending_data");
    if dimension != "minecraft:overworld" {
        return;
    }
    let Some(status) = root.string("status") else {
        return;
    };
    let status = namespaced(Some(status));
    let skip = |status: &str| STATUSES_TO_SKIP_BLENDING.contains(&status);
    if !skip(&status) {
        set_blending(root, -64, 384);
    } else if let Some(retrogen) = root.compound("retrogen") {
        let target = namespaced(retrogen.string("target_status"));
        if !skip(&target) {
            if retrogen.boolean("has_below_zero_retrogen").unwrap_or(false) {
                set_blending(root, 0, 256);
            } else {
                set_blending(root, -64, 384);
            }
        }
    }
}

/// Writes blending data covering `height` blocks from `min_y`.
fn set_blending(root: &mut Compound, min_y: i32, height: i32) {
    root.insert(
        "blending_data",
        Compound::new()
            .with("min_section", min_y >> 4)
            .with("max_section", (min_y + height) >> 4),
    );
}

/// 5123: `flowing_water`/`flowing_lava` no longer exist as fluid names.
fn rename_fluid_ticks(root: &mut Compound) {
    if let Some(ticks) = root.get_mut("fluid_ticks") {
        rename_fluid_list(ticks);
    }
    if let Some(Tag::Compound(upgrade)) = root.get_mut("UpgradeData")
        && let Some(ticks) = upgrade.get_mut("neighbor_fluid_ticks")
    {
        rename_fluid_list(ticks);
    }
}

/// Renames the flowing fluid of a fluid-tick list's entries.
fn rename_fluid_list(list: &mut Tag) {
    let Tag::List(entries) = list else {
        return;
    };
    for entry in entries.iter_mut() {
        if let Tag::Compound(entry) = entry
            && let Some(Tag::String(fluid)) = entry.get_mut("i")
        {
            let renamed = match fluid.as_str() {
                "minecraft:flowing_water" => Some("minecraft:water"),
                "minecraft:flowing_lava" => Some("minecraft:lava"),
                _ => None,
            };
            if let Some(renamed) = renamed {
                renamed.clone_into(fluid);
            }
        }
    }
}

/// Component payloads stored as opaque NBT: the official data fixer does not look inside
/// them, so neither does Plank.
const OPAQUE_COMPONENTS: [&str; 2] = ["minecraft:custom_data", "minecraft:bucket_entity_data"];

/// Walks the tree and fixes every item-stack compound (a string `id` and a `components`
/// compound), except inside opaque component payloads.
pub(crate) fn fix_items_tree(root: &mut Compound) {
    let keys: Vec<String> = root.iter().map(|(key, _)| key.to_owned()).collect();
    for key in keys {
        let Some(mut value) = root.remove(&key) else {
            continue;
        };
        fix_items_tag(&mut value);
        root.insert(key, value);
    }
}

/// [`fix_items_tree`] on one tag.
fn fix_items_tag(tag: &mut Tag) {
    match tag {
        Tag::Compound(compound) => {
            if compound.string("id").is_some()
                && let Some(components) = compound.compound_mut("components")
            {
                if let Some(equippable) = components.compound_mut("minecraft:equippable") {
                    if !equippable.contains_key("equip_sound") {
                        equippable.insert("equip_sound", "minecraft:item.armor.equip_generic");
                    }
                    if !equippable.contains_key("shearing_sound") {
                        equippable.insert("shearing_sound", "minecraft:item.shears.snip");
                    }
                }
                if let Some(consumable) = components.compound_mut("minecraft:consumable")
                    && !consumable.contains_key("sound")
                {
                    consumable.insert("sound", "minecraft:entity.generic.eat");
                }
            }
            let keys: Vec<String> = compound.iter().map(|(key, _)| key.to_owned()).collect();
            for key in keys {
                // User data under an opaque component is left exactly as stored.
                if OPAQUE_COMPONENTS.contains(&key.as_str()) {
                    continue;
                }
                let Some(mut value) = compound.remove(&key) else {
                    continue;
                };
                fix_items_tag(&mut value);
                compound.insert(key, value);
            }
        }
        Tag::List(items) => {
            for item in items.iter_mut() {
                fix_items_tag(item);
            }
        }
        _ => {}
    }
}

// --- small file helpers ---------------------------------------------------------------------

/// Writes a gzip NBT document atomically.
fn write_gzip(path: &Path, root: &Compound) -> Result<(), UpgradeError> {
    let bytes = nbt_file::encode_gzip_nbt(root)?;
    nbt_file::write_atomic(path, &bytes).map_err(|source| UpgradeError::Io {
        path: path.to_path_buf(),
        source,
    })
}

#[cfg_attr(
    not(unix),
    expect(clippy::unnecessary_wraps, reason = "only the Unix part can fail")
)]
fn sync_dir(path: &Path) -> Result<(), UpgradeError> {
    #[cfg(unix)]
    {
        fs::File::open(path)
            .and_then(|file| file.sync_all())
            .map_err(|source| UpgradeError::Io {
                path: path.to_path_buf(),
                source,
            })?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// Errors of the world upgrade.
#[derive(Debug, thiserror::Error)]
pub enum UpgradeError {
    /// A file operation failed.
    #[error("{path}: {source}")]
    Io {
        /// The path involved.
        path: PathBuf,
        /// The I/O error.
        source: io::Error,
    },
    /// A level or player document could not be read or written.
    #[error(transparent)]
    NbtFile(#[from] NbtFileError),
    /// A document could not be encoded.
    #[error(transparent)]
    Encode(#[from] EncodeError),
    /// A region file operation failed.
    #[error(transparent)]
    Region(#[from] RegionError),
    /// The world is not a 26.3 or 26.4 world to be upgraded to 26.4.1.
    #[error(
        "the world at {} is stored by Minecraft {} and cannot be upgraded to {}; only a 26.3 \
         or 26.4 world upgrades to 26.4.1",
        world.display(),
        from.release_name(),
        to.release_name()
    )]
    Unsupported {
        /// The world folder.
        world: PathBuf,
        /// The stored version.
        from: GameVersion,
        /// The requested version.
        to: GameVersion,
    },
    /// A document is not at the source version.
    #[error(
        "{} holds data of DataVersion {found:?}, but the upgrade only reads 26.3 data \
         (DataVersion 5023); it was left untouched",
        .file.display()
    )]
    StoredVersion {
        /// The document.
        file: PathBuf,
        /// Its version, `None` when absent.
        found: Option<i32>,
    },
    /// A record could not be decoded.
    #[error("{} could not be decoded: {reason}", .file.display())]
    Decode {
        /// The file.
        file: PathBuf,
        /// What failed.
        reason: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RegionCompression;
    use plank_types::ChunkPos;

    fn level_root(data_version: i32) -> Compound {
        Compound::new().with(
            "Data",
            Compound::new()
                .with("DataVersion", data_version)
                .with("version", 19133)
                .with(
                    "Version",
                    Compound::new()
                        .with("Name", "26.3")
                        .with("Id", 5023)
                        .with("Snapshot", false)
                        .with("Series", "main"),
                )
                .with("LevelName", "world")
                .with("version_history", Tag::List(vec![Tag::Int(5023)])),
        )
    }

    fn write_level(dir: &Path, data_version: i32) {
        fs::create_dir_all(dir).unwrap();
        let bytes = nbt_file::encode_gzip_nbt(&level_root(data_version)).unwrap();
        fs::write(dir.join("level.dat"), bytes).unwrap();
    }

    fn read_level(dir: &Path) -> Compound {
        nbt_file::read_gzip_nbt(&dir.join("level.dat"))
            .unwrap()
            .unwrap()
    }

    #[test]
    fn the_marker_is_removed_only_by_finish() {
        let dir = tempfile::tempdir().unwrap();
        let marker =
            UpgradeMarker::begin(dir.path(), GameVersion::V26_3, GameVersion::V26_4).unwrap();
        assert!(interrupted(dir.path()).is_some());
        drop(marker);
        assert!(
            interrupted(dir.path()).is_some(),
            "an unfinished marker stays"
        );
        let marker =
            UpgradeMarker::begin(dir.path(), GameVersion::V26_3, GameVersion::V26_4).unwrap();
        marker.finish().unwrap();
        assert_eq!(interrupted(dir.path()), None);
    }

    #[test]
    fn a_level_dat_is_upgraded_to_26_4() {
        let dir = tempfile::tempdir().unwrap();
        write_level(dir.path(), 5023);
        let report = upgrade_world(dir.path(), GameVersion::V26_3, GameVersion::V26_4).unwrap();
        assert_eq!(report, UpgradeReport::default());
        let data = read_level(dir.path()).compound("Data").unwrap().clone();
        assert_eq!(data.int("DataVersion"), Some(5141));
        assert_eq!(
            data.compound("Version").unwrap().string("Name"),
            Some("26.4.1")
        );
        assert_eq!(data.compound("Version").unwrap().int("Id"), Some(5141));
        let history: Vec<i32> = data
            .list("version_history")
            .unwrap()
            .iter()
            .map(|tag| tag.to_int().unwrap())
            .collect();
        assert_eq!(history, [5023, 5141]);
        assert_eq!(interrupted(dir.path()), None);
    }

    #[test]
    fn a_document_at_another_version_is_refused_and_keeps_the_marker() {
        let dir = tempfile::tempdir().unwrap();
        write_level(dir.path(), 4903);
        let error = upgrade_world(dir.path(), GameVersion::V26_3, GameVersion::V26_4).unwrap_err();
        assert!(matches!(
            error,
            UpgradeError::StoredVersion {
                found: Some(4903),
                ..
            }
        ));
        assert!(interrupted(dir.path()).is_some());
    }

    #[test]
    fn a_chunk_moves_its_biomes_to_noise_biomes() {
        let mut root = Compound::new()
            .with("Status", "minecraft:full")
            .with(
                "sections",
                Tag::List(vec![Tag::Compound(Compound::new().with("Y", 0i8).with(
                    "biomes",
                    Compound::new().with("palette", Tag::List(vec![Tag::from("minecraft:plains")])),
                ))]),
            )
            .with(
                "below_zero_retrogen",
                Compound::new().with("target_status", "minecraft:spawn"),
            );
        fix_chunk(&mut root, "minecraft:overworld");
        assert_eq!(root.string("status"), Some("minecraft:noise_biomes"));
        assert!(!root.contains_key("Status"));
        assert!(!root.contains_key("below_zero_retrogen"));
        let section = root.list("sections").unwrap()[0].as_compound().unwrap();
        assert!(section.contains_key("noise_biomes"));
        assert!(!section.contains_key("biomes"));
        let retrogen = root.compound("retrogen").unwrap();
        assert_eq!(retrogen.string("target_status"), Some("minecraft:spawn"));
        assert_eq!(retrogen.boolean("has_below_zero_retrogen"), Some(true));
        assert_eq!(
            retrogen.list("statuses_to_rerun").unwrap(),
            [Tag::from("minecraft:biomes")]
        );
        // 5122 rewrites the overworld blending data for the rerun statuses.
        assert!(root.contains_key("blending_data"));
    }

    #[test]
    fn a_chunk_without_biomes_keeps_its_status() {
        let mut root = Compound::new().with("Status", "minecraft:structure_references");
        fix_chunk(&mut root, "minecraft:overworld");
        assert_eq!(
            root.string("status"),
            Some("minecraft:structure_references")
        );
        assert!(!root.contains_key("retrogen"));
        assert!(!root.contains_key("blending_data"));
    }

    #[test]
    fn the_biomes_status_is_renamed() {
        let mut root = Compound::new().with("Status", "minecraft:biomes");
        fix_chunk(&mut root, "minecraft:overworld");
        // The fixer renames the status first; `noise_biomes` then needs no biome rerun.
        assert_eq!(root.string("status"), Some("minecraft:noise_biomes"));
        assert!(!root.contains_key("retrogen"));
    }

    #[test]
    fn flowing_fluids_are_renamed() {
        let mut root = Compound::new()
            .with(
                "fluid_ticks",
                Tag::List(vec![Tag::Compound(
                    Compound::new()
                        .with("i", "minecraft:flowing_water")
                        .with("x", 1i32),
                )]),
            )
            .with(
                "UpgradeData",
                Compound::new().with(
                    "neighbor_fluid_ticks",
                    Tag::List(vec![Tag::Compound(
                        Compound::new().with("i", "minecraft:flowing_lava"),
                    )]),
                ),
            );
        rename_fluid_ticks(&mut root);
        assert_eq!(
            root.list("fluid_ticks").unwrap()[0]
                .as_compound()
                .unwrap()
                .string("i"),
            Some("minecraft:water")
        );
        assert_eq!(
            root.compound("UpgradeData")
                .unwrap()
                .list("neighbor_fluid_ticks")
                .unwrap()[0]
                .as_compound()
                .unwrap()
                .string("i"),
            Some("minecraft:lava")
        );
    }

    #[test]
    fn item_component_defaults_are_added() {
        let mut root = Compound::new().with(
            "Inventory",
            Tag::List(vec![Tag::Compound(
                Compound::new()
                    .with("Slot", 0i8)
                    .with("id", "minecraft:leather_boots")
                    .with("count", 1i32)
                    .with(
                        "components",
                        Compound::new().with("minecraft:equippable", Compound::new()),
                    ),
            )]),
        );
        fix_items_tree(&mut root);
        let components = root.list("Inventory").unwrap()[0]
            .as_compound()
            .unwrap()
            .compound("components")
            .unwrap();
        let equippable = components.compound("minecraft:equippable").unwrap();
        assert_eq!(
            equippable.string("equip_sound"),
            Some("minecraft:item.armor.equip_generic")
        );
        assert_eq!(
            equippable.string("shearing_sound"),
            Some("minecraft:item.shears.snip")
        );
    }

    /// Gates audit WF4: the official fixer types `block_entity_data` and `entity_data`, so it
    /// also reaches the items inside them; `custom_data` stays as it is.
    #[test]
    fn gates_items_inside_block_and_entity_data_get_their_defaults() {
        let horn = || {
            Compound::new()
                .with("id", "minecraft:stick")
                .with("count", 1i32)
                .with(
                    "components",
                    Compound::new().with("minecraft:consumable", Compound::new()),
                )
        };
        let mut root = Compound::new().with(
            "Inventory",
            Tag::List(vec![Tag::Compound(
                Compound::new()
                    .with("id", "minecraft:chest")
                    .with("count", 1i32)
                    .with(
                        "components",
                        Compound::new()
                            .with(
                                "minecraft:block_entity_data",
                                Compound::new()
                                    .with("id", "minecraft:chest")
                                    .with("Items", Tag::List(vec![Tag::Compound(horn())])),
                            )
                            .with(
                                "minecraft:entity_data",
                                Compound::new()
                                    .with("id", "minecraft:item")
                                    .with("Item", horn()),
                            )
                            .with(
                                "minecraft:custom_data",
                                Compound::new().with("Item", horn()),
                            ),
                    ),
            )]),
        );
        fix_items_tree(&mut root);
        let components = root.list("Inventory").unwrap()[0]
            .as_compound()
            .and_then(|stack| stack.compound("components"))
            .unwrap();
        let sound = |item: Option<&Compound>| {
            item.and_then(|item| item.compound("components"))
                .and_then(|components| components.compound("minecraft:consumable"))
                .unwrap()
                .string("sound")
                .map(str::to_owned)
        };
        let in_block = components
            .compound("minecraft:block_entity_data")
            .and_then(|data| data.list("Items"))
            .and_then(|items| items[0].as_compound());
        let in_entity = components
            .compound("minecraft:entity_data")
            .and_then(|data| data.compound("Item"));
        let in_custom = components
            .compound("minecraft:custom_data")
            .and_then(|data| data.compound("Item"));
        let eat = Some("minecraft:entity.generic.eat".to_owned());
        assert_eq!(
            [sound(in_block), sound(in_entity), sound(in_custom)],
            [eat.clone(), eat, None],
            "sounds in block entity data, entity data and custom data"
        );
    }

    #[test]
    fn a_region_record_is_upgraded() {
        let dir = tempfile::tempdir().unwrap();
        let region_dir = dir.path().join("region");
        fs::create_dir_all(&region_dir).unwrap();
        let file = region_dir.join("r.0.0.mca");
        let root = Compound::new()
            .with("DataVersion", 5023i32)
            .with("Status", "minecraft:full")
            .with("xPos", 0i32)
            .with("zPos", 0i32)
            .with("sections", Tag::List(Vec::new()));
        let raw = plank_nbt::to_file_bytes("", &root).unwrap();
        let compressed = RegionCompression::Zlib.compress(&raw).unwrap();
        {
            let mut region = RegionFile::open(&file, OpenMode::ReadWrite)
                .unwrap()
                .unwrap();
            region
                .write(ChunkPos::new(0, 0), RegionCompression::Zlib, &compressed, 1)
                .unwrap();
            region.sync().unwrap();
        }
        let mut report = UpgradeReport::default();
        upgrade_region_dir(
            &region_dir,
            RecordKind::Chunk,
            "minecraft:overworld",
            &mut report,
        )
        .unwrap();
        assert_eq!(report.chunks, 1);
        let mut region = RegionFile::open(&file, OpenMode::ReadOnly)
            .unwrap()
            .unwrap();
        let record = region.read(ChunkPos::new(0, 0)).unwrap().unwrap();
        let (bytes, error) = record.decompress_prefix(crate::region::WORLD_RECORD_BYTES);
        assert!(error.is_none());
        let (_, root, _) = plank_nbt::from_world_file_prefix(&bytes).unwrap();
        assert_eq!(root.int("DataVersion"), Some(5141));
        assert_eq!(root.string("status"), Some("minecraft:noise_biomes"));
        assert!(!root.contains_key("Status"));
    }
}

#[cfg(test)]
mod older_tests {
    use super::*;
    use crate::RegionCompression;
    use crate::region::{OpenMode, RegionFile};
    use plank_types::ChunkPos;

    #[test]
    fn an_older_record_is_kept_and_counted() {
        let dir = tempfile::tempdir().unwrap();
        let region_dir = dir.path().join("region");
        fs::create_dir_all(&region_dir).unwrap();
        let file = region_dir.join("r.0.0.mca");
        let root = Compound::new()
            .with("DataVersion", 4903i32)
            .with("Level", Compound::new().with("Status", "full"));
        let raw = plank_nbt::to_file_bytes("", &root).unwrap();
        let compressed = RegionCompression::Zlib.compress(&raw).unwrap();
        {
            let mut region = RegionFile::open(&file, OpenMode::ReadWrite)
                .unwrap()
                .unwrap();
            region
                .write(ChunkPos::new(0, 0), RegionCompression::Zlib, &compressed, 7)
                .unwrap();
            region.sync().unwrap();
        }
        let before = fs::read(&file).unwrap();
        let survey = survey_world(dir.path()).unwrap();
        assert_eq!(survey.chunks.older, 1);
        assert!(!survey.is_clean());
        let mut report = UpgradeReport::default();
        upgrade_region_dir(
            &region_dir,
            RecordKind::Chunk,
            "minecraft:overworld",
            &mut report,
        )
        .unwrap();
        assert_eq!(report.older_records, 1);
        assert_eq!(report.chunks, 0);
        // The record is untouched (the region file is not rewritten at all).
        assert_eq!(fs::read(&file).unwrap(), before);
    }

    #[test]
    fn a_record_without_a_version_is_counted_apart() {
        let dir = tempfile::tempdir().unwrap();
        let region_dir = dir.path().join("region");
        fs::create_dir_all(&region_dir).unwrap();
        let file = region_dir.join("r.0.0.mca");
        let root = Compound::new().with("Level", Compound::new().with("Status", "full"));
        let raw = plank_nbt::to_file_bytes("", &root).unwrap();
        let compressed = RegionCompression::Zlib.compress(&raw).unwrap();
        {
            let mut region = RegionFile::open(&file, OpenMode::ReadWrite)
                .unwrap()
                .unwrap();
            region
                .write(
                    ChunkPos::new(3, -2),
                    RegionCompression::Zlib,
                    &compressed,
                    7,
                )
                .unwrap();
            region.sync().unwrap();
        }
        let before = fs::read(&file).unwrap();
        let survey = survey_world(dir.path()).unwrap();
        assert_eq!(survey.chunks.missing_version, 1);
        assert_eq!(survey.chunks.older, 0);
        let mut report = UpgradeReport::default();
        upgrade_region_dir(
            &region_dir,
            RecordKind::Chunk,
            "minecraft:overworld",
            &mut report,
        )
        .unwrap();
        assert_eq!(report.missing_version_records, 1);
        assert_eq!(report.older_records, 0);
        assert_eq!(fs::read(&file).unwrap(), before);
    }
}

#[cfg(test)]
mod keep_tests {
    use super::*;
    use crate::RegionCompression;
    use crate::region::{OpenMode, RegionFile};
    use plank_types::ChunkPos;

    fn chunk_root() -> Compound {
        Compound::new()
            .with("DataVersion", 5023i32)
            .with("Status", "minecraft:full")
            .with("xPos", 0i32)
            .with("zPos", 0i32)
            .with("BukkitValues", Compound::new().with("plugin:key", "kept"))
            .with(
                "sections",
                Tag::List(vec![Tag::Compound(Compound::new().with("Y", 0i8).with(
                    "block_states",
                    Compound::new().with(
                        "palette",
                        Tag::List(vec![Tag::Compound(
                                Compound::new()
                                    .with("Name", "mymod:unknown_block")
                                    .with("Properties", Compound::new().with("facing", "north")),
                            )]),
                    ),
                ))]),
            )
            .with(
                "block_entities",
                Tag::List(vec![Tag::Compound(
                    Compound::new()
                        .with("id", "mymod:unknown_block_entity")
                        .with("x", 0i32)
                        .with("y", 0i32)
                        .with("z", 0i32)
                        .with("BukkitValues", Compound::new().with("plugin:data", 5i32)),
                )]),
            )
    }

    fn write_record(file: &Path, root: &Compound) {
        let raw = plank_nbt::to_file_bytes("", root).unwrap();
        let compressed = RegionCompression::Zlib.compress(&raw).unwrap();
        let mut region = RegionFile::open(file, OpenMode::ReadWrite)
            .unwrap()
            .unwrap();
        region
            .write(ChunkPos::new(0, 0), RegionCompression::Zlib, &compressed, 7)
            .unwrap();
        region.sync().unwrap();
    }

    fn read_root(file: &Path) -> Compound {
        let mut region = RegionFile::open(file, OpenMode::ReadOnly).unwrap().unwrap();
        let record = region.read(ChunkPos::new(0, 0)).unwrap().unwrap();
        let (bytes, _) = record.decompress_prefix(crate::region::WORLD_RECORD_BYTES);
        plank_nbt::from_world_file_prefix(&bytes).unwrap().1
    }

    /// Gates audit WF7: a dimension id may hold slashes (`my:deep/cave`), so its folder lies
    /// more than one level below the namespace.
    #[test]
    fn gates_a_dimension_with_a_slash_in_its_id_is_upgraded() {
        let dir = tempfile::tempdir().unwrap();
        let level = Compound::new().with("Data", Compound::new().with("DataVersion", 5023i32));
        let bytes = nbt_file::encode_gzip_nbt(&level).unwrap();
        fs::write(dir.path().join("level.dat"), bytes).unwrap();
        let files = ["my/flat", "my/deep/cave"].map(|id| {
            let region = dir.path().join("dimensions").join(id).join("region");
            fs::create_dir_all(&region).unwrap();
            let file = region.join("r.0.0.mca");
            write_record(&file, &chunk_root());
            file
        });
        let survey = survey_world(dir.path()).unwrap();
        upgrade_world(dir.path(), GameVersion::V26_3, GameVersion::V26_4).unwrap();
        let versions = files.map(|file| read_root(&file).int("DataVersion"));
        assert_eq!(
            (survey.chunks.upgradable, versions),
            (2, [Some(5141), Some(5141)]),
            "chunks seen by the survey, versions after the upgrade (flat, with a slash)"
        );
    }

    /// A record that costs more memory than the quota of other documents is a record like any
    /// other: it is upgraded, not carried over as damaged.
    #[test]
    fn a_large_record_is_upgraded() {
        let dir = tempfile::tempdir().unwrap();
        let level = Compound::new().with("Data", Compound::new().with("DataVersion", 5023i32));
        let bytes = nbt_file::encode_gzip_nbt(&level).unwrap();
        fs::write(dir.path().join("level.dat"), bytes).unwrap();
        let region = dir.path().join("dimensions/minecraft/overworld/region");
        fs::create_dir_all(&region).unwrap();
        let file = region.join("r.0.0.mca");
        write_record(
            &file,
            &chunk_root().with("plank_test", Tag::List(vec![Tag::Byte(1); 16_000_000])),
        );
        let survey = survey_world(dir.path()).unwrap();
        assert_eq!((survey.chunks.upgradable, survey.damaged_records), (1, 0));
        upgrade_world(dir.path(), GameVersion::V26_3, GameVersion::V26_4).unwrap();
        let root = read_root(&file);
        assert_eq!(root.int("DataVersion"), Some(5141));
        assert_eq!(root.list("plank_test").map(<[_]>::len), Some(16_000_000));
    }

    #[test]
    fn unknown_names_and_plugin_data_survive() {
        let dir = tempfile::tempdir().unwrap();
        let region_dir = dir.path().join("region");
        fs::create_dir_all(&region_dir).unwrap();
        let file = region_dir.join("r.0.0.mca");
        write_record(&file, &chunk_root());
        let mut report = UpgradeReport::default();
        upgrade_region_dir(
            &region_dir,
            RecordKind::Chunk,
            "minecraft:overworld",
            &mut report,
        )
        .unwrap();
        assert_eq!(report.chunks, 1);
        let root = read_root(&file);
        assert_eq!(root.int("DataVersion"), Some(5141));
        assert_eq!(
            root.compound("BukkitValues").unwrap().string("plugin:key"),
            Some("kept")
        );
        let section = root.list("sections").unwrap()[0].as_compound().unwrap();
        let palette = section
            .compound("block_states")
            .unwrap()
            .list("palette")
            .unwrap();
        assert_eq!(
            palette[0].as_compound().unwrap().string("Name"),
            Some("mymod:unknown_block")
        );
        let block_entity = root.list("block_entities").unwrap()[0]
            .as_compound()
            .unwrap();
        assert_eq!(
            block_entity.string("id"),
            Some("mymod:unknown_block_entity")
        );
        assert_eq!(
            block_entity
                .compound("BukkitValues")
                .unwrap()
                .int("plugin:data"),
            Some(5)
        );
    }

    #[test]
    fn a_truncated_record_is_carried_over() {
        let dir = tempfile::tempdir().unwrap();
        let region_dir = dir.path().join("region");
        fs::create_dir_all(&region_dir).unwrap();
        let file = region_dir.join("r.0.0.mca");
        write_record(&file, &chunk_root());
        // Cut the payload short: the header still points past the end of the record.
        let mut bytes = fs::read(&file).unwrap();
        let cut = bytes.len() - 10;
        bytes.truncate(cut);
        fs::write(&file, &bytes).unwrap();
        let mut report = UpgradeReport::default();
        upgrade_region_dir(
            &region_dir,
            RecordKind::Chunk,
            "minecraft:overworld",
            &mut report,
        )
        .unwrap();
        assert_eq!((report.damaged_records, report.chunks), (1, 0));
        assert!(fs::read(&file).unwrap() == bytes, "the file is unchanged");
    }

    #[test]
    fn an_external_record_is_upgraded() {
        let dir = tempfile::tempdir().unwrap();
        let region_dir = dir.path().join("region");
        fs::create_dir_all(&region_dir).unwrap();
        let file = region_dir.join("r.0.0.mca");
        // Poorly compressible bytes push the record past 256 sectors, into a .mcc file.
        let mut x = 0x1234_5678u32;
        let noise: Vec<i8> = (0..2_000_000)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                (x & 0xff) as i8
            })
            .collect();
        let root = chunk_root().with("Noise", Tag::ByteArray(noise));
        write_record(&file, &root);
        assert!(
            fs::read_dir(&region_dir)
                .unwrap()
                .flatten()
                .any(|entry| entry.path().extension().is_some_and(|ext| ext == "mcc")),
            "the record is external"
        );
        let mut report = UpgradeReport::default();
        upgrade_region_dir(
            &region_dir,
            RecordKind::Chunk,
            "minecraft:overworld",
            &mut report,
        )
        .unwrap();
        assert_eq!(report.chunks, 1);
        assert_eq!(read_root(&file).int("DataVersion"), Some(5141));
    }
}

#[cfg(test)]
mod version_tests {
    use super::*;
    use crate::RegionCompression;
    use crate::region::{OpenMode, RegionFile};
    use plank_types::ChunkPos;

    /// The versions the upgrader decides about: one below the 26.3 range, its ends, the
    /// release and the target.
    const VERSIONS: [i32; 7] = [5015, 5016, 5022, 5023, 5136, 5140, 5141];

    fn write_gzip(path: &Path, root: &Compound) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let bytes = nbt_file::encode_gzip_nbt(root).unwrap();
        fs::write(path, bytes).unwrap();
    }

    fn read_gzip(path: &Path) -> Compound {
        nbt_file::read_gzip_nbt(path).unwrap().unwrap()
    }

    #[test]
    fn the_chunk_record_version_limits() {
        for version in VERSIONS {
            let dir = tempfile::tempdir().unwrap();
            let region_dir = dir.path().join("region");
            fs::create_dir_all(&region_dir).unwrap();
            let file = region_dir.join("r.0.0.mca");
            let root = Compound::new()
                .with("DataVersion", version)
                .with("Level", Compound::new());
            let raw = plank_nbt::to_file_bytes("", &root).unwrap();
            let compressed = RegionCompression::Zlib.compress(&raw).unwrap();
            {
                let mut region = RegionFile::open(&file, OpenMode::ReadWrite)
                    .unwrap()
                    .unwrap();
                region
                    .write(ChunkPos::new(0, 0), RegionCompression::Zlib, &compressed, 1)
                    .unwrap();
                region.sync().unwrap();
            }
            let before = fs::read(&file).unwrap();
            let mut report = UpgradeReport::default();
            upgrade_region_dir(
                &region_dir,
                RecordKind::Chunk,
                "minecraft:overworld",
                &mut report,
            )
            .unwrap();
            let mut region = RegionFile::open(&file, OpenMode::ReadOnly)
                .unwrap()
                .unwrap();
            let record = region.read(ChunkPos::new(0, 0)).unwrap().unwrap();
            let (bytes, _) = record.decompress_prefix(crate::region::WORLD_RECORD_BYTES);
            let root = plank_nbt::from_world_file_prefix(&bytes).unwrap().1;
            match version {
                5015 => {
                    assert_eq!(report.older_records, 1, "{version}");
                    assert_eq!(root.int("DataVersion"), Some(5015));
                    assert_eq!(fs::read(&file).unwrap(), before);
                }
                5141 => {
                    assert_eq!(report.chunks, 0, "{version}");
                    assert_eq!(root.int("DataVersion"), Some(5141));
                }
                _ => {
                    assert_eq!(report.chunks, 1, "{version}");
                    assert_eq!(root.int("DataVersion"), Some(5141), "{version}");
                }
            }
        }
    }

    #[test]
    fn a_newer_record_is_seen_by_the_survey_and_refused_by_the_upgrade() {
        let dir = tempfile::tempdir().unwrap();
        let region_dir = dir.path().join("region");
        fs::create_dir_all(&region_dir).unwrap();
        let file = region_dir.join("r.0.0.mca");
        let root = Compound::new().with("DataVersion", 5200i32);
        let raw = plank_nbt::to_file_bytes("", &root).unwrap();
        let compressed = RegionCompression::Zlib.compress(&raw).unwrap();
        {
            let mut region = RegionFile::open(&file, OpenMode::ReadWrite)
                .unwrap()
                .unwrap();
            region
                .write(ChunkPos::new(0, 0), RegionCompression::Zlib, &compressed, 1)
                .unwrap();
            region.sync().unwrap();
        }
        let survey = survey_world(dir.path()).unwrap();
        assert_eq!(survey.chunks.newer, 1);
        assert!(survey.has_newer());
        let mut report = UpgradeReport::default();
        let error = upgrade_region_dir(
            &region_dir,
            RecordKind::Chunk,
            "minecraft:overworld",
            &mut report,
        )
        .unwrap_err();
        assert!(matches!(
            error,
            UpgradeError::StoredVersion {
                found: Some(5200),
                ..
            }
        ));
    }

    #[test]
    fn the_player_and_saved_data_version_limits() {
        for version in VERSIONS {
            // A player file.
            let dir = tempfile::tempdir().unwrap();
            let player = dir
                .path()
                .join("players/data/00000000-0000-0000-0000-000000000000.dat");
            write_gzip(&player, &Compound::new().with("DataVersion", version));
            let mut report = UpgradeReport::default();
            let result = upgrade_players(dir.path(), &mut report);
            // A saved-data document.
            let dir2 = tempfile::tempdir().unwrap();
            let saved = dir2.path().join("data/minecraft/test.dat");
            write_gzip(&saved, &Compound::new().with("DataVersion", version));
            let mut report2 = UpgradeReport::default();
            let result2 = upgrade_saved_data(dir2.path(), &mut report2);
            if version == 5015 {
                // Too old for the adjacent step: carried unchanged.
                result.unwrap();
                result2.unwrap();
                assert_eq!(read_gzip(&player).int("DataVersion"), Some(5015));
                assert_eq!(read_gzip(&saved).int("DataVersion"), Some(5015));
                assert_eq!(report.older_documents, 1, "{version}");
                assert_eq!(report2.older_documents, 1, "{version}");
                continue;
            }
            result.unwrap();
            result2.unwrap();
            assert_eq!(
                read_gzip(&player).int("DataVersion"),
                Some(5141),
                "{version}"
            );
            assert_eq!(
                read_gzip(&saved).int("DataVersion"),
                Some(5141),
                "{version}"
            );
            let expected = usize::from(version != 5141);
            assert_eq!(report.player_files, expected, "{version}");
            assert_eq!(report2.saved_data_files, expected, "{version}");
        }
    }
}

#[cfg(test)]
mod failure_tests {
    use super::*;

    fn snapshot(root: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        fn walk(dir: &Path, out: &mut Vec<(PathBuf, Vec<u8>)>) {
            let mut entries: Vec<_> = fs::read_dir(dir)
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .collect();
            entries.sort();
            for path in entries {
                if path.is_dir() {
                    walk(&path, out);
                } else {
                    out.push((path.clone(), fs::read(&path).unwrap()));
                }
            }
        }
        let mut out = Vec::new();
        walk(root, &mut out);
        out
    }

    #[test]
    fn an_io_failure_during_the_upgrade_keeps_the_marker_and_the_original() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source");
        fs::create_dir_all(&source).unwrap();
        let level = Compound::new().with(
            "Data",
            Compound::new()
                .with("DataVersion", 5023i32)
                .with("version", 19133i32),
        );
        fs::write(
            source.join("level.dat"),
            nbt_file::encode_gzip_nbt(&level).unwrap(),
        )
        .unwrap();
        let original = snapshot(&source);

        // The copy is upgraded; a file where the saved-data folder belongs makes the write
        // fail (a full disk fails the same way: an I/O error in the middle).
        let copy = dir.path().join("copy");
        fs::create_dir_all(&copy).unwrap();
        fs::copy(source.join("level.dat"), copy.join("level.dat")).unwrap();
        fs::write(copy.join("data"), b"not a folder").unwrap();
        let error = upgrade_world(&copy, GameVersion::V26_3, GameVersion::V26_4).unwrap_err();
        assert!(matches!(error, UpgradeError::Io { .. }), "{error}");
        // The marker stays, so the next start refuses the copy, and the original is intact.
        assert!(interrupted(&copy).is_some());
        assert_eq!(snapshot(&source), original);
    }
}

#[cfg(test)]
mod document_tests {
    use super::*;

    fn put(path: &Path, root: &Compound) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, nbt_file::encode_gzip_nbt(root).unwrap()).unwrap();
    }

    fn get(path: &Path) -> Compound {
        nbt_file::read_gzip_nbt(path).unwrap().unwrap()
    }

    fn world() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let data = Compound::new()
            .with("DataVersion", 5023i32)
            .with("version", 19133i32);
        put(
            &dir.path().join("level.dat"),
            &Compound::new().with("Data", data),
        );
        dir
    }

    fn upgrade(world: &Path) -> Result<UpgradeReport, UpgradeError> {
        upgrade_world(world, GameVersion::V26_3, GameVersion::V26_4)
    }

    /// A document whose contents look like an item the upgrade would add sounds to.
    fn item_document() -> Compound {
        let item = Compound::new().with("id", "x").with(
            "components",
            Compound::new()
                .with("minecraft:consumable", Compound::new())
                .with("minecraft:equippable", Compound::new().with("slot", "head")),
        );
        Compound::new().with("DataVersion", 5023i32).with(
            "data",
            Compound::new().with("contents", Compound::new().with("a", item)),
        )
    }

    /// Upgrades a world holding the same item-like document at every path and says whether
    /// each one's content was converted; all of them are stamped.
    fn converted(paths: &[&str]) -> Vec<bool> {
        let dir = world();
        let document = item_document();
        for path in paths {
            put(&dir.path().join(path), &document);
        }
        upgrade(dir.path()).unwrap();
        paths
            .iter()
            .map(|path| {
                let stored = get(&dir.path().join(path));
                assert_eq!(stored.int("DataVersion"), Some(5141), "{path}");
                stored.compound("data") != document.compound("data")
            })
            .collect()
    }

    /// Command storage and documents Plank does not know are free-form NBT: the upgrade
    /// stamps them and changes nothing in them.
    #[test]
    fn free_form_documents_are_not_converted() {
        let paths = [
            "data/command_storage_minecraft.dat",
            "data/minecraft/command_storage.dat",
            "data/minecraft/command_storage_minecraft.dat",
            "data/mymap/command_storage.dat",
            "dimensions/minecraft/overworld/data/minecraft/command_storage_minecraft.dat",
            "dimensions/my/deep/cave/data/mymap/command_storage.dat",
            "data/myplugin/state.dat",
            "data/mymap/scoreboard.dat",
            "data/mymap/maps/1.dat",
            "dimensions/minecraft/the_nether/data/plugin.dat",
            "data/minecraft/maps/last_id.dat",
            "data/minecraft/raids.dat",
        ];
        for (path, changed) in paths.iter().zip(converted(&paths)) {
            assert!(!changed, "{path} was converted");
        }
    }

    /// The documents whose texts can show an item are converted, in both layouts.
    #[test]
    fn documents_with_texts_are_converted() {
        let paths = [
            "data/minecraft/scoreboard.dat",
            "data/minecraft/custom_boss_events.dat",
            "data/minecraft/maps/0.dat",
            "dimensions/minecraft/overworld/data/minecraft/maps/3.dat",
            "data/scoreboard.dat",
            "data/map_2.dat",
        ];
        for (path, changed) in paths.iter().zip(converted(&paths)) {
            assert!(changed, "{path} was not converted");
        }
    }

    /// A document that cannot be read or has no `DataVersion` is carried byte for byte,
    /// counted before the upgrade asks, and the others are still upgraded.
    #[test]
    fn a_bad_document_is_carried_and_the_others_are_upgraded() {
        let dir = world();
        let root = dir.path();
        let good_data = root.join("data/minecraft/scoreboard.dat");
        let good_player = root.join("players/data/00000000-0000-0000-0000-000000000001.dat");
        let current = Compound::new().with("DataVersion", 5023i32);
        put(&good_data, &current);
        put(&good_player, &current);
        let damaged = [
            root.join("data/minecraft/maps/12.dat"),
            root.join("players/data/00000000-0000-0000-0000-000000000002.dat"),
        ];
        for path in &damaged {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, b"\x1f\x8b\x08 cut short").unwrap();
        }
        let unversioned = [
            root.join("dimensions/minecraft/the_nether/data/plugin.dat"),
            root.join("players/data/00000000-0000-0000-0000-000000000003.dat"),
        ];
        for path in &unversioned {
            put(path, &Compound::new().with("x", 1i32));
        }
        let kept: Vec<(PathBuf, Vec<u8>)> = damaged
            .iter()
            .chain(&unversioned)
            .map(|path| (path.clone(), fs::read(path).unwrap()))
            .collect();

        let survey = survey_world(root).unwrap();
        assert_eq!(survey.damaged_documents, 2);
        assert_eq!(survey.unversioned_documents, 2);
        let report = upgrade(root).unwrap();
        assert_eq!(report.damaged_documents, 2);
        assert_eq!(report.unversioned_documents, 2);
        for (path, bytes) in kept {
            assert_eq!(fs::read(&path).unwrap(), bytes, "{}", path.display());
        }
        assert_eq!(get(&good_data).int("DataVersion"), Some(5141));
        assert_eq!(get(&good_player).int("DataVersion"), Some(5141));
        assert_eq!(interrupted(root), None);

        // A version that really is newer still stops the upgrade.
        let dir = world();
        put(
            &dir.path().join("data/minecraft/scoreboard.dat"),
            &Compound::new().with("DataVersion", 5200i32),
        );
        assert!(matches!(
            upgrade(dir.path()),
            Err(UpgradeError::StoredVersion {
                found: Some(5200),
                ..
            })
        ));
    }
}

#[cfg(test)]
mod heightmap_tests {
    use super::*;
    use crate::RegionCompression;
    use crate::region::{OpenMode, RegionFile};

    /// A stored `Heightmaps` compound: the four kinds the 5138 fix drops, one that stays and one
    /// nobody knows.
    fn heightmaps() -> Compound {
        let longs = || Tag::LongArray(vec![1; 37]);
        Compound::new()
            .with("WORLD_SURFACE", longs())
            .with("OCEAN_FLOOR", longs())
            .with("MOTION_BLOCKING", longs())
            .with("MOTION_BLOCKING_NO_LEAVES", longs())
            .with("WORLD_SURFACE_WG", longs())
            .with("PLUGIN_KIND", longs())
    }

    fn chunk(data_version: i32, status_key: &str) -> Compound {
        Compound::new()
            .with("DataVersion", data_version)
            .with(status_key, "minecraft:full")
            .with("xPos", 0i32)
            .with("zPos", 0i32)
            .with("sections", Tag::List(Vec::new()))
            .with("Heightmaps", heightmaps())
    }

    /// Writes the chunk into a fresh world's overworld, upgrades it and reads it back.
    fn upgraded(root: &Compound, from: GameVersion) -> (Compound, UpgradeReport) {
        let dir = tempfile::tempdir().unwrap();
        let region_dir = dir.path().join("region");
        fs::create_dir_all(&region_dir).unwrap();
        let file = region_dir.join("r.0.0.mca");
        let raw = plank_nbt::to_file_bytes("", root).unwrap();
        let compressed = RegionCompression::Zlib.compress(&raw).unwrap();
        {
            let mut region = RegionFile::open(&file, OpenMode::ReadWrite)
                .unwrap()
                .unwrap();
            region
                .write(ChunkPos::new(0, 0), RegionCompression::Zlib, &compressed, 1)
                .unwrap();
            region.sync().unwrap();
        }
        let level = Compound::new().with(
            "Data",
            Compound::new()
                .with("DataVersion", root.int("DataVersion").unwrap())
                .with("version", 19133i32),
        );
        fs::write(
            dir.path().join("level.dat"),
            nbt_file::encode_gzip_nbt(&level).unwrap(),
        )
        .unwrap();
        let report = upgrade_world(dir.path(), from, GameVersion::V26_4).unwrap();
        let mut region = RegionFile::open(&file, OpenMode::ReadOnly)
            .unwrap()
            .unwrap();
        let record = region.read(ChunkPos::new(0, 0)).unwrap().unwrap();
        let (bytes, _) = record.decompress_prefix(crate::region::WORLD_RECORD_BYTES);
        (plank_nbt::from_world_file_prefix(&bytes).unwrap().1, report)
    }

    fn kinds(root: &Compound) -> Vec<String> {
        root.compound("Heightmaps").map_or_else(Vec::new, |maps| {
            maps.iter().map(|(key, _)| key.to_owned()).collect()
        })
    }

    #[test]
    fn the_fix_drops_the_four_stored_heightmaps_and_nothing_else() {
        let mut root = chunk(5136, "status");
        clear_heightmaps(&mut root);
        assert_eq!(kinds(&root), ["WORLD_SURFACE_WG", "PLUGIN_KIND"]);
        // A chunk without heightmaps, or with a wrong tag, is left as it is.
        let mut bare = Compound::new().with("status", "minecraft:empty");
        clear_heightmaps(&mut bare);
        assert_eq!(bare, Compound::new().with("status", "minecraft:empty"));
        let mut odd = Compound::new().with("Heightmaps", 1i32);
        clear_heightmaps(&mut odd);
        assert_eq!(odd.int("Heightmaps"), Some(1));
    }

    #[test]
    fn a_26_4_chunk_loses_its_heightmaps_and_changes_nothing_else() {
        let before = chunk(5136, "status");
        let (after, report) = upgraded(&before, GameVersion::V26_4);
        assert_eq!(report.chunks, 1);
        assert_eq!(after.int("DataVersion"), Some(5141));
        assert_eq!(kinds(&after), ["WORLD_SURFACE_WG", "PLUGIN_KIND"]);
        // No 26.3 fix ran: the keys, the status and the sections are as they were.
        let mut expected = before.clone();
        clear_heightmaps(&mut expected);
        expected.insert("DataVersion", 5141i32);
        assert_eq!(after, expected);
    }

    #[test]
    fn a_26_3_chunk_gets_the_26_3_fixes_and_then_the_heightmap_fix() {
        let (after, report) = upgraded(&chunk(5023, "Status"), GameVersion::V26_3);
        assert_eq!(report.chunks, 1);
        assert_eq!(after.int("DataVersion"), Some(5141));
        // The 5116 rename ran, and the heightmaps are gone so the chunk recomputes them.
        assert_eq!(after.string("status"), Some("minecraft:noise_biomes"));
        assert!(!after.contains_key("Status"));
        assert_eq!(kinds(&after), ["WORLD_SURFACE_WG", "PLUGIN_KIND"]);
    }

    #[test]
    fn a_chunk_saved_after_the_fix_keeps_its_heightmaps() {
        // 5138 is the first version that already ran the fix; 5141 is the release.
        for version in [5138, 5139, 5140] {
            let (after, report) = upgraded(&chunk(version, "status"), GameVersion::V26_4);
            assert_eq!(report.chunks, 1, "{version}");
            assert_eq!(after.int("DataVersion"), Some(5141), "{version}");
            assert_eq!(kinds(&after).len(), 6, "{version}");
        }
        let (current, report) = upgraded(&chunk(5141, "status"), GameVersion::V26_4);
        assert_eq!(report.chunks, 0);
        assert_eq!(kinds(&current).len(), 6);
        // Before it, the pre-releases are treated as 26.4 data and the fix runs.
        let (early, _) = upgraded(&chunk(5137, "status"), GameVersion::V26_4);
        assert_eq!(kinds(&early), ["WORLD_SURFACE_WG", "PLUGIN_KIND"]);
    }

    #[test]
    fn the_source_versions_are_the_ones_the_upgrade_reads() {
        for (version, upgradable, release) in [
            (5015, false, None),
            (5016, true, Some("26.3")),
            (5023, true, Some("26.3")),
            (5024, false, None),
            (5135, false, None),
            (5136, true, Some("26.4")),
            (5137, true, Some("a 26.4.1 pre-release")),
            (5140, true, Some("a 26.4.1 pre-release")),
            (5141, false, Some("26.4.1")),
            (5142, false, None),
        ] {
            assert_eq!(is_upgradable(version), upgradable, "{version}");
            assert_eq!(stored_release(version), release, "{version}");
        }
        assert_eq!(source_version(5136), Some(GameVersion::V26_4));
        assert_eq!(source_version(5141), Some(GameVersion::V26_4));
        assert_eq!(source_version(5142), None);
    }

    #[test]
    fn a_world_newer_than_26_4_1_stops_the_upgrade() {
        let dir = tempfile::tempdir().unwrap();
        let level = Compound::new().with("Data", Compound::new().with("DataVersion", 5142i32));
        fs::write(
            dir.path().join("level.dat"),
            nbt_file::encode_gzip_nbt(&level).unwrap(),
        )
        .unwrap();
        let error = upgrade_world(dir.path(), GameVersion::V26_4, GameVersion::V26_4).unwrap_err();
        assert!(matches!(
            error,
            UpgradeError::StoredVersion {
                found: Some(5142),
                ..
            }
        ));
    }

    #[test]
    fn a_26_4_level_file_is_stamped_without_touching_its_items() {
        let dir = tempfile::tempdir().unwrap();
        let player = Compound::new().with(
            "Inventory",
            Tag::List(vec![Tag::Compound(
                Compound::new().with("id", "minecraft:leather_boots").with(
                    "components",
                    Compound::new().with("minecraft:equippable", Compound::new()),
                ),
            )]),
        );
        let level = Compound::new().with(
            "Data",
            Compound::new()
                .with("DataVersion", 5136i32)
                .with("version", 19133i32)
                .with("version_history", Tag::List(vec![Tag::Int(5136)]))
                .with("Player", player.clone()),
        );
        fs::write(
            dir.path().join("level.dat"),
            nbt_file::encode_gzip_nbt(&level).unwrap(),
        )
        .unwrap();
        upgrade_world(dir.path(), GameVersion::V26_4, GameVersion::V26_4).unwrap();
        let data = nbt_file::read_gzip_nbt(&dir.path().join("level.dat"))
            .unwrap()
            .unwrap()
            .compound("Data")
            .unwrap()
            .clone();
        assert_eq!(data.int("DataVersion"), Some(5141));
        assert_eq!(
            data.compound("Version").unwrap().string("Name"),
            Some("26.4.1")
        );
        let history: Vec<i32> = data
            .list("version_history")
            .unwrap()
            .iter()
            .map(|tag| tag.to_int().unwrap())
            .collect();
        assert_eq!(history, [5136, 5141]);
        // The 26.3 item defaults are not added to 26.4 data.
        let stored = data.compound("Player").unwrap();
        assert_eq!(stored.int("DataVersion"), Some(5141));
        assert_eq!(stored.get("Inventory"), player.get("Inventory"));
        assert_eq!(interrupted(dir.path()), None);
    }
}
