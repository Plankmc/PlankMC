//! Worlds Plank cannot open as they are, and the copy that keeps the original intact.
//!
//! Plank v1.0 runs vanilla's built-in data only: a world that enables data packs would
//! silently change or lose its content, so startup refuses it and offers to work on a
//! numbered copy instead. The owner's rule is that the original world is never modified:
//! Plank copies it, cleans the copy, and starts on that. The same mechanism is meant for
//! game-version upgrades later (the [`Incompatibility::GameVersion`] extension point).
//!
//! Everything here is read-only until [`copy_world`], which writes only the new copy
//! (through a temporary name in the same parent folder, renamed into place at the end).

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

use plank_nbt::{Compound, Tag};

use crate::error::{EncodeError, NbtFileError};
use crate::nbt_file;

/// The data-pack names that are built into the game (Paper's `paper` and `bukkit` packs
/// included), with or without the `minecraft:` prefix. Anything else enabled is a user pack:
/// `file/...` entries and the names of zips or folders in `datapacks/`.
pub const BUILTIN_PACKS: &[&str] = &[
    "vanilla",
    "bundle",
    "trade_rebalance",
    "redstone_experiments",
    "minecart_improvements",
    "paper",
    "bukkit",
];

/// The marker file a copied world carries: the name of the world folder it was copied from.
/// A copy is always a sibling of its original, so the name inside the same parent identifies
/// it however the path was spelled or wherever the server folder moved.
pub const COPY_MARKER: &str = ".plank-copy";

/// Why a world cannot be opened as it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Incompatibility {
    /// The world enables data packs Plank does not support (only this reason is produced).
    DataPacks(DataPacks),
    /// A world stored by another game version. Extension point, not wired yet: no check
    /// produces it, and a copy made for it would need the version-upgrade work (M15).
    GameVersion(GameVersion),
}

/// The data-pack reason: the non-built-in packs the world uses.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DataPacks {
    /// The user packs found, sorted and without duplicates.
    pub packs: Vec<String>,
}

/// The game-version reason (extension point): the version the world stores and the one
/// Plank runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GameVersion {
    /// The world's stored data version.
    pub stored: i32,
    /// The data version Plank supports.
    pub supported: i32,
}

impl Incompatibility {
    /// The packs this reason names, when it is the data-pack reason.
    pub fn packs(&self) -> Option<&[String]> {
        match self {
            Self::DataPacks(data) => Some(&data.packs),
            Self::GameVersion(_) => None,
        }
    }
}

/// Whether `pack` is built into the game (see [`BUILTIN_PACKS`]).
pub fn is_builtin_pack(pack: &str) -> bool {
    let name = pack.strip_prefix("minecraft:").unwrap_or(pack);
    BUILTIN_PACKS.contains(&name)
}

/// Inspects a world without writing anything, for the version this server runs
/// (`supported`, its data version): a world stored by another version is the
/// [`Incompatibility::GameVersion`] reason (checked first, since upgrading it also rewrites its
/// data packs), else any data-pack reason is returned as [`inspect`] finds it.
pub fn inspect_version(
    world_dir: &Path,
    version: plank_data::GameVersion,
) -> Result<Option<Incompatibility>, WorldCopyError> {
    let supported = version.data_version();
    if let Some(stored) = stored_data_version(world_dir)?
        && stored != supported
        // The running version's gate already knows the stored versions it reads: a 26.3
        // snapshot (5016-5022) opens in 26.3 mode in place.
        && !matches!(
            crate::gate::gate_for(version, crate::gate::DataKind::LevelDat, Some(stored)),
            crate::gate::Gate::Accept
        )
    {
        return Ok(Some(Incompatibility::GameVersion(GameVersion {
            stored,
            supported,
        })));
    }
    inspect(world_dir)
}

/// The `DataVersion` stored in `level.dat` (or `level.dat_old` when the main file is unusable),
/// `None` when the world has no level file yet or it carries no version.
pub fn stored_data_version(world_dir: &Path) -> Result<Option<i32>, WorldCopyError> {
    Ok(read_level_dat(world_dir)?.and_then(|root| {
        root.compound("Data")
            .and_then(|data| data.int("DataVersion"))
    }))
}

/// Inspects a world folder without writing anything: `Some` when it uses data packs (any
/// entry in `datapacks/`, or a non-built-in pack in `level.dat`'s `Data.DataPacks.Enabled`).
///
/// A world that does not exist yet is never affected. `level.dat_old` is read only when
/// `level.dat` is missing or damaged, like the open does. An I/O error reading either file is
/// reported: it may hide packs.
pub fn inspect(world_dir: &Path) -> Result<Option<Incompatibility>, WorldCopyError> {
    let mut packs = BTreeSet::new();
    packs_in_folder(world_dir, &mut packs)?;
    packs_in_level_dat(world_dir, &mut packs)?;
    if packs.is_empty() {
        Ok(None)
    } else {
        Ok(Some(Incompatibility::DataPacks(DataPacks {
            packs: packs.into_iter().collect(),
        })))
    }
}

/// Adds the entries of `<world>/datapacks/` (zips and folders alike).
fn packs_in_folder(world_dir: &Path, packs: &mut BTreeSet<String>) -> Result<(), WorldCopyError> {
    let dir = world_dir.join("datapacks");
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            return Ok(());
        }
        Err(source) => {
            return Err(WorldCopyError::Io { path: dir, source });
        }
    };
    for entry in entries {
        let entry = entry.map_err(|source| WorldCopyError::Io {
            path: dir.clone(),
            source,
        })?;
        packs.insert(entry.file_name().to_string_lossy().into_owned());
    }
    Ok(())
}

/// Adds the non-built-in packs in `Data.DataPacks.Enabled`.
fn packs_in_level_dat(
    world_dir: &Path,
    packs: &mut BTreeSet<String>,
) -> Result<(), WorldCopyError> {
    let Some(root) = read_level_dat(world_dir)? else {
        return Ok(());
    };
    let enabled = root
        .compound("Data")
        .and_then(|data| data.compound("DataPacks"))
        .and_then(|data_packs| data_packs.list("Enabled"));
    for pack in enabled.unwrap_or_default() {
        if let Tag::String(name) = pack
            && !is_builtin_pack(name)
        {
            packs.insert(name.clone());
        }
    }
    Ok(())
}

/// Reads `level.dat`, falling back to `level.dat_old` when it is missing or damaged (the
/// open's fallback, without its restore). `None` when neither is usable.
fn read_level_dat(world_dir: &Path) -> Result<Option<Compound>, WorldCopyError> {
    for file in ["level.dat", "level.dat_old"] {
        let path = world_dir.join(file);
        match nbt_file::read_gzip_nbt(&path) {
            Ok(Some(root)) => return Ok(Some(root)),
            Err(error @ NbtFileError::Io { .. }) => return Err(WorldCopyError::Nbt(error)),
            Ok(None) | Err(_) => {}
        }
    }
    Ok(None)
}

/// The name of the copy of `base`: `_v<N+1>` when `base` ends with `_v<N>` (`N` at least 2,
/// the original counting as v1), else `_v2`; increased until `exists` says the name is free.
///
/// Examples: `world` -> `world_v2`; `world_v2` -> `world_v3`; `world_v3` with `world_v4`
/// taken -> `world_v5`.
pub fn next_copy_name(base: &str, exists: impl Fn(&str) -> bool) -> String {
    let (stem, version) = split_version(base);
    let mut version = version + 1;
    loop {
        let candidate = format!("{stem}_v{version}");
        if !exists(&candidate) {
            return candidate;
        }
        version += 1;
    }
}

/// Whether `name` is one [`next_copy_name`] can give a copy of `base`.
pub fn is_copy_name(base: &str, name: &str) -> bool {
    let (stem, version) = split_version(base);
    let (found_stem, found) = split_version(name);
    found > version && found_stem == stem
}

/// Splits a trailing `_v<N>` (`N` at least 2) off `base`; anything else counts as v1.
fn split_version(base: &str) -> (&str, u64) {
    if let Some((stem, suffix)) = base.rsplit_once("_v")
        && let Ok(version) = suffix.parse::<u64>()
        && version >= 2
    {
        return (stem, version);
    }
    (base, 1)
}

/// Copies the world at `source` to the free name `target` for `reason`, then makes the copy
/// runnable and renames it into place.
///
/// * Sibling dimension folders of a legacy layout (`<name>_nether`, `<name>_the_end`) are
///   copied too, renamed after the copy. Plank's Paper layout keeps every dimension inside
///   the world folder, so a current world has none.
/// * In the copy only: `datapacks/` is emptied and `level.dat`'s enabled user packs move to
///   `Disabled` (built-in packs stay enabled). Every other byte is copied unchanged.
/// * The copy is made under a temporary name in the same parent and renamed at the end, so a
///   crash never leaves something that looks like a valid world under `target`. The
///   original is only ever read.
/// * It refuses before copying when the estimated size does not fit the free space.
pub fn copy_world(
    source: &Path,
    target: &Path,
    reason: &Incompatibility,
) -> Result<(), WorldCopyError> {
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    let free = available_space(parent).map_err(|source| WorldCopyError::Io {
        path: parent.to_path_buf(),
        source,
    })?;
    copy_world_with_space(source, target, reason, free)
}

/// [`copy_world`] with the free space injected (`None`: unknown, so only a failed write can
/// report it).
fn copy_world_with_space(
    source: &Path,
    target: &Path,
    reason: &Incompatibility,
    free: Option<u64>,
) -> Result<(), WorldCopyError> {
    let pairs = folder_pairs(source, target);
    for (_, to) in &pairs {
        if to.exists() {
            return Err(WorldCopyError::TargetExists(to.clone()));
        }
    }
    let needed = pairs.iter().try_fold(0u64, |total, (from, _)| {
        tree_size(from)
            .map(|size| total.saturating_add(size))
            .map_err(|source| WorldCopyError::Io {
                path: from.clone(),
                source,
            })
    })?;
    if let Some(available) = free
        && available < needed
    {
        return Err(WorldCopyError::NotEnoughSpace { needed, available });
    }

    let token = temp_token();
    let temps: Vec<(PathBuf, PathBuf)> = pairs
        .iter()
        .map(|(_, to)| {
            let name = to.file_name().unwrap_or_default().to_string_lossy();
            let temp = to.with_file_name(format!(".{name}.copying-{token}"));
            (temp.clone(), to.clone())
        })
        .collect();
    let main_temp = temps[0].0.clone();
    let result = (|| {
        for ((from, _), (temp, _)) in pairs.iter().zip(&temps) {
            copy_world_folder(from, temp).map_err(|source| WorldCopyError::Io {
                path: from.clone(),
                source,
            })?;
        }
        clean_copy(&main_temp, reason)?;
        // Before the rename: a folder under the target name is always a marked copy.
        record_copy(&main_temp, source)?;
        sync_dirs(&temps)?;
        // Siblings first, the level folder last: until the last rename there is no valid
        // world under the target name.
        for (temp, to) in temps.iter().skip(1) {
            rename(temp, to)?;
        }
        rename(&main_temp, &pairs[0].1)?;
        // The copy is in place; a failure to flush the parent folder must not turn a
        // successful copy into an error.
        if let Err(error) = sync_dir(target.parent().unwrap_or_else(|| Path::new("."))) {
            tracing::warn!(
                "The world copy {} could not be synced to disk: {error}",
                target.display()
            );
        }
        Ok(())
    })();
    if result.is_err() {
        for (temp, to) in &temps {
            remove_quietly(temp);
            // A sibling renamed before the failure is ours to remove; the original never
            // had that name (it was checked free).
            if to != &pairs[0].1 && to.exists() && !temp.exists() {
                remove_quietly(to);
            }
        }
    }
    result
}

/// Records in `copy` which world it was copied from: the folder name, not a path (the
/// parent folder is the same for both, and a path may be relative or the folder may move).
fn record_copy(copy: &Path, source: &Path) -> Result<(), WorldCopyError> {
    let name = source.file_name().unwrap_or_default().to_string_lossy();
    let path = copy.join(COPY_MARKER);
    File::create(&path)
        .and_then(|mut file| {
            io::Write::write_all(&mut file, format!("from={name}\n").as_bytes())?;
            file.sync_all()
        })
        .map_err(|source| WorldCopyError::Io { path, source })
}

/// The (source, target) pairs of a world: the level folder, then its legacy sibling
/// dimension folders that exist.
fn folder_pairs(source: &Path, target: &Path) -> Vec<(PathBuf, PathBuf)> {
    let source_name = source.file_name().unwrap_or_default().to_string_lossy();
    let target_name = target.file_name().unwrap_or_default().to_string_lossy();
    let source_parent = source.parent().unwrap_or_else(|| Path::new("."));
    let target_parent = target.parent().unwrap_or_else(|| Path::new("."));
    let mut pairs = vec![(source.to_path_buf(), target.to_path_buf())];
    for suffix in ["_nether", "_the_end"] {
        let from = source_parent.join(format!("{source_name}{suffix}"));
        if from.exists() {
            pairs.push((from, target_parent.join(format!("{target_name}{suffix}"))));
        }
    }
    pairs
}

/// The total size of the files under `path`.
fn tree_size(path: &Path) -> io::Result<u64> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() {
        return Ok(0);
    }
    if !meta.is_dir() {
        return Ok(meta.len());
    }
    let mut total = 0u64;
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        total = total.saturating_add(tree_size(&entry.path())?);
    }
    Ok(total)
}

/// [`copy_tree`] of one world folder, leaving out its `session.lock`: the caller holds it
/// (Windows cannot read a locked file, and on Unix closing any handle of it would drop the
/// lock), and the copy gets its own when it opens.
fn copy_world_folder(from: &Path, to: &Path) -> io::Result<()> {
    if fs::symlink_metadata(from)?.file_type().is_symlink() {
        return copy_tree(from, to);
    }
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        if entry.file_name() != "session.lock" {
            copy_tree(&entry.path(), &to.join(entry.file_name()))?;
        }
    }
    sync_dir(to)
}

/// Copies a file or folder recursively, syncing every file it writes. Symbolic links are
/// refused: a world copy must not follow a link out of the world.
fn copy_tree(from: &Path, to: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(from)?;
    let kind = meta.file_type();
    if kind.is_symlink() {
        return Err(io::Error::other(format!(
            "refusing to copy the symbolic link {}",
            from.display()
        )));
    }
    if kind.is_dir() {
        fs::create_dir_all(to)?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            copy_tree(&entry.path(), &to.join(entry.file_name()))?;
        }
        sync_dir(to)?;
        return Ok(());
    }
    if !kind.is_file() {
        return Err(io::Error::other(format!(
            "{} is not a regular file or folder",
            from.display()
        )));
    }
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut reader = File::open(from)?;
    let mut writer = File::create(to)?;
    io::copy(&mut reader, &mut writer)?;
    writer.sync_all()?;
    fs::set_permissions(to, meta.permissions())?;
    Ok(())
}

/// Makes the copy runnable: no data packs in the folder and none enabled in `level.dat`, and
/// for a version reason the copy is upgraded to the server's version.
fn clean_copy(world: &Path, reason: &Incompatibility) -> Result<(), WorldCopyError> {
    match reason {
        Incompatibility::DataPacks(_) => {
            empty_datapacks(world).map_err(|source| WorldCopyError::Io {
                path: world.join("datapacks"),
                source,
            })?;
            strip_level_dat_packs(world)
        }
        Incompatibility::GameVersion(version) => {
            // Name what leaves the copy, in one line.
            let mut packs = BTreeSet::new();
            packs_in_folder(world, &mut packs)?;
            packs_in_level_dat(world, &mut packs)?;
            empty_datapacks(world).map_err(|source| WorldCopyError::Io {
                path: world.join("datapacks"),
                source,
            })?;
            strip_level_dat_packs(world)?;
            if !packs.is_empty() {
                tracing::warn!(
                    "The upgraded copy leaves out the data packs: {}",
                    packs.into_iter().collect::<Vec<_>>().join(", ")
                );
            }
            let from = crate::upgrade::source_version(version.stored).ok_or(
                WorldCopyError::UnknownVersion {
                    found: version.stored,
                },
            )?;
            let to = crate::upgrade::source_version(version.supported).ok_or(
                WorldCopyError::UnknownVersion {
                    found: version.supported,
                },
            )?;
            crate::upgrade::upgrade_world(world, from, to)
                .map(|_report| ())
                .map_err(|error| WorldCopyError::Upgrade(Box::new(error)))
        }
    }
}

/// Removes every entry of `<world>/datapacks/` (the folder itself stays).
fn empty_datapacks(world: &Path) -> io::Result<()> {
    let dir = world.join("datapacks");
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            return Ok(());
        }
        Err(error) => return Err(error),
    };
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            fs::remove_dir_all(path)?;
        } else {
            fs::remove_file(path)?;
        }
    }
    Ok(())
}

/// Moves the enabled user packs of `level.dat` (or `level.dat_old` when it is the usable
/// one) to `Disabled`, keeping the built-in packs enabled and every other key untouched.
fn strip_level_dat_packs(world: &Path) -> Result<(), WorldCopyError> {
    let path = world.join("level.dat");
    let Some(mut root) = read_level_dat(world)? else {
        return Ok(());
    };
    if !root
        .compound("Data")
        .is_some_and(|data| data.contains_key("DataPacks"))
    {
        return Ok(());
    }
    let data = root.compound_entry("Data");
    let data_packs = data.compound_entry("DataPacks");
    let enabled = data_packs.list("Enabled").unwrap_or_default().to_vec();
    let mut kept = Vec::with_capacity(enabled.len());
    let mut moved = Vec::new();
    for pack in enabled {
        match &pack {
            Tag::String(name) if !is_builtin_pack(name) => moved.push(pack),
            _ => kept.push(pack),
        }
    }
    if moved.is_empty() {
        return Ok(());
    }
    let mut disabled = data_packs.list("Disabled").unwrap_or_default().to_vec();
    for pack in moved {
        if !disabled.contains(&pack) {
            disabled.push(pack);
        }
    }
    data_packs.insert("Enabled", Tag::List(kept));
    data_packs.insert("Disabled", Tag::List(disabled));
    let bytes = nbt_file::encode_gzip_nbt(&root).map_err(WorldCopyError::Encode)?;
    nbt_file::write_atomic(&path, &bytes).map_err(|source| WorldCopyError::Io {
        path: path.clone(),
        source,
    })?;
    sync_dir(world).map_err(|source| WorldCopyError::Io {
        path: world.to_path_buf(),
        source,
    })
}

/// Renames with the file writers' retries: on Windows a folder cannot be renamed while a
/// scanner holds one of the files just copied into it.
fn rename(from: &Path, to: &Path) -> Result<(), WorldCopyError> {
    nbt_file::with_retries(|| fs::rename(from, to)).map_err(|source| WorldCopyError::Io {
        path: from.to_path_buf(),
        source,
    })
}

/// Syncs every folder of the temporary copies (files are already synced).
fn sync_dirs(temps: &[(PathBuf, PathBuf)]) -> Result<(), WorldCopyError> {
    for (temp, _) in temps {
        sync_dir(temp).map_err(|source| WorldCopyError::Io {
            path: temp.clone(),
            source,
        })?;
    }
    Ok(())
}

/// Flushes a folder's entries to disk. A folder cannot be opened for syncing on Windows.
#[cfg_attr(
    not(unix),
    expect(clippy::unnecessary_wraps, reason = "only the Unix part can fail")
)]
fn sync_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        File::open(dir)?.sync_all()?;
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
    }
    Ok(())
}

/// The free bytes available to the current user under `path`; `None` on platforms where the
/// check is not implemented (the copy then reports a full disk from its write error).
#[cfg_attr(
    not(unix),
    expect(clippy::unnecessary_wraps, reason = "only the Unix part can fail")
)]
pub(crate) fn available_space(path: &Path) -> io::Result<Option<u64>> {
    #[cfg(unix)]
    {
        let stats = rustix::fs::statvfs(path).map_err(io::Error::from)?;
        Ok(Some(stats.f_bavail.saturating_mul(stats.f_frsize)))
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(None)
    }
}

fn remove_quietly(path: &Path) {
    let result = if path.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    };
    let _ = result;
}

/// A token that differs between calls and processes (not cryptographic).
fn temp_token() -> u64 {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    use std::time::{SystemTime, UNIX_EPOCH};

    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u32(std::process::id());
    if let Ok(now) = SystemTime::now().duration_since(UNIX_EPOCH) {
        hasher.write_u128(now.as_nanos());
    }
    hasher.finish()
}

/// Errors of the world-copy check and copy.
#[derive(Debug, thiserror::Error)]
pub enum WorldCopyError {
    /// A file or folder operation failed.
    #[error("{path}: {source}")]
    Io {
        /// The path being read, written or removed.
        path: PathBuf,
        /// The I/O error.
        source: io::Error,
    },
    /// A level file could not be read.
    #[error("{0}")]
    Nbt(#[from] NbtFileError),
    /// The rewritten `level.dat` could not be encoded.
    #[error("{0}")]
    Encode(#[from] EncodeError),
    /// Something already exists at the copy's name.
    #[error("the copy target {} already exists", .0.display())]
    TargetExists(PathBuf),
    /// The copy could not be upgraded to the server's version; its marker stays.
    #[error("the world copy could not be upgraded: {0}")]
    Upgrade(Box<crate::upgrade::UpgradeError>),
    /// A stored data version this build does not know.
    #[error("DataVersion {found} is not a Minecraft version this build knows")]
    UnknownVersion {
        /// The version found.
        found: i32,
    },
    /// The estimated copy does not fit the free space.
    #[error(
        "not enough disk space for the world copy: it needs about {} MiB but only {} MiB are \
         free",
        .needed / (1024 * 1024),
        .available / (1024 * 1024)
    )]
    NotEnoughSpace {
        /// The estimated bytes needed.
        needed: u64,
        /// The free bytes reported.
        available: u64,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(path: &Path) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, b"x").unwrap();
    }

    fn level_with(enabled: &[&str], disabled: &[&str]) -> Compound {
        let list = |items: &[&str]| Tag::List(items.iter().map(|item| Tag::from(*item)).collect());
        Compound::new().with(
            "Data",
            Compound::new().with("keep", 7i32).with(
                "DataPacks",
                Compound::new()
                    .with("Enabled", list(enabled))
                    .with("Disabled", list(disabled)),
            ),
        )
    }

    fn write_level(dir: &Path, root: &Compound) {
        fs::create_dir_all(dir).unwrap();
        let bytes = nbt_file::encode_gzip_nbt(root).unwrap();
        fs::write(dir.join("level.dat"), bytes).unwrap();
    }

    fn read_level(dir: &Path) -> Compound {
        nbt_file::read_gzip_nbt(&dir.join("level.dat"))
            .unwrap()
            .unwrap()
    }

    /// A rename that is refused for half a second still succeeds (a scanner on Windows holds
    /// new files that long; here the target's parent appears late).
    #[test]
    fn the_copy_rename_outlasts_a_short_refusal() {
        let dir = tempfile::tempdir().unwrap();
        let from = dir.path().join("copying");
        touch(&from.join("level.dat"));
        let parent = dir.path().join("late");
        let to = parent.join("world");
        let later = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(500));
            fs::create_dir(parent).unwrap();
        });
        rename(&from, &to).unwrap();
        later.join().unwrap();
        assert!(to.join("level.dat").is_file());
    }

    fn packs(enabled: &[&str], disabled: &[&str]) -> Vec<String> {
        let dir = tempfile::tempdir().unwrap();
        write_level(dir.path(), &level_with(enabled, disabled));
        match inspect(dir.path()).unwrap() {
            Some(Incompatibility::DataPacks(data)) => data.packs,
            None => Vec::new(),
            other => panic!("expected data packs, got {other:?}"),
        }
    }

    #[test]
    fn a_folder_entry_is_a_data_pack() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(inspect(dir.path()).unwrap(), None);
        touch(&dir.path().join("datapacks/MyPack/pack.mcmeta"));
        let Some(Incompatibility::DataPacks(data)) = inspect(dir.path()).unwrap() else {
            panic!("expected data packs");
        };
        assert_eq!(data.packs, ["MyPack"]);
        // A zip too, and both are listed once each.
        touch(&dir.path().join("datapacks/other.zip"));
        let Some(Incompatibility::DataPacks(data)) = inspect(dir.path()).unwrap() else {
            panic!("expected data packs");
        };
        assert_eq!(data.packs, ["MyPack", "other.zip"]);
    }

    #[test]
    fn enabled_packs_are_read_and_builtins_ignored() {
        assert!(packs(&["vanilla"], &[]).is_empty());
        for builtin in [
            "bundle",
            "trade_rebalance",
            "redstone_experiments",
            "minecart_improvements",
            "paper",
            "bukkit",
            "minecraft:vanilla",
            "minecraft:bundle",
        ] {
            assert!(packs(&[builtin], &[]).is_empty(), "{builtin}");
        }
        assert_eq!(
            packs(
                &[
                    "vanilla",
                    "file/one.zip",
                    "minecraft:bundle",
                    "file/two",
                    "file/one.zip",
                ],
                &["file/disabled.zip"],
            ),
            ["file/one.zip", "file/two"]
        );
        // Disabled packs alone never trigger it.
        assert!(packs(&["vanilla"], &["file/disabled.zip"]).is_empty());
    }

    #[test]
    fn a_fresh_world_is_never_affected() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(inspect(&dir.path().join("missing")).unwrap(), None);
        fs::create_dir_all(dir.path()).unwrap();
        assert_eq!(inspect(dir.path()).unwrap(), None);
        // An empty datapacks folder is not a pack either.
        fs::create_dir_all(dir.path().join("datapacks")).unwrap();
        assert_eq!(inspect(dir.path()).unwrap(), None);
    }

    #[test]
    fn a_damaged_level_dat_falls_back_to_the_old_one() {
        let dir = tempfile::tempdir().unwrap();
        write_level(dir.path(), &level_with(&["vanilla", "file/x"], &[]));
        fs::rename(
            dir.path().join("level.dat"),
            dir.path().join("level.dat_old"),
        )
        .unwrap();
        fs::write(dir.path().join("level.dat"), b"not nbt").unwrap();
        let Some(Incompatibility::DataPacks(data)) = inspect(dir.path()).unwrap() else {
            panic!("expected data packs from level.dat_old");
        };
        assert_eq!(data.packs, ["file/x"]);
    }

    #[test]
    fn copy_names_count_from_v2() {
        let free = |_: &str| false;
        assert_eq!(next_copy_name("world", free), "world_v2");
        assert_eq!(next_copy_name("world_v2", free), "world_v3");
        assert_eq!(next_copy_name("world_v3", free), "world_v4");
        assert_eq!(next_copy_name("my_world", free), "my_world_v2");
        // `_v1` is not a version suffix (the original counts as v1).
        assert_eq!(next_copy_name("world_v1", free), "world_v1_v2");
        // The examples with taken names.
        let taken = ["world_v2"];
        assert_eq!(
            next_copy_name("world", |name| taken.contains(&name)),
            "world_v3"
        );
        let taken = ["world_v4", "world_v5"];
        assert_eq!(
            next_copy_name("world_v3", |name| taken.contains(&name)),
            "world_v6"
        );
        let taken = ["world_v4"];
        assert_eq!(
            next_copy_name("world_v3", |name| taken.contains(&name)),
            "world_v5"
        );
    }

    #[test]
    fn copy_keeps_the_original_and_cleans_the_copy() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("world");
        write_level(
            &source,
            &level_with(&["vanilla", "file/x.zip"], &["file/off"]),
        );
        touch(&source.join("datapacks/x.zip"));
        touch(&source.join("datapacks/folder/pack.mcmeta"));
        touch(&source.join("region/r.0.0.mca"));
        touch(&source.join("dimensions/minecraft/the_nether/region/r.0.0.mca"));
        let original = snapshot(&source);
        let target = dir.path().join("world_v2");
        let reason = Incompatibility::DataPacks(DataPacks {
            packs: vec!["file/x.zip".to_owned()],
        });
        copy_world_with_space(&source, &target, &reason, Some(u64::MAX)).unwrap();

        // The original is byte for byte what it was.
        assert_eq!(snapshot(&source), original);
        // The copy has no packs and keeps every other file.
        assert_eq!(fs::read_dir(target.join("datapacks")).unwrap().count(), 0);
        assert!(target.join("region/r.0.0.mca").is_file());
        assert!(
            target
                .join("dimensions/minecraft/the_nether/region/r.0.0.mca")
                .is_file()
        );
        let level = read_level(&target);
        let data = level.compound("Data").unwrap();
        assert_eq!(data.get("keep"), Some(&Tag::Int(7)));
        let data_packs = data.compound("DataPacks").unwrap();
        assert_eq!(
            data_packs.list("Enabled"),
            Some([Tag::from("vanilla")].as_slice())
        );
        assert_eq!(
            data_packs.list("Disabled"),
            Some([Tag::from("file/off"), Tag::from("file/x.zip")].as_slice())
        );
        // No temporary names are left.
        let mut names: Vec<String> = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, ["world".to_owned(), "world_v2".to_owned()]);
    }

    #[test]
    fn sibling_dimension_folders_are_copied_renamed() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("world");
        write_level(&source, &level_with(&["vanilla", "file/x"], &[]));
        touch(&dir.path().join("world_nether/region/r.0.0.mca"));
        touch(&dir.path().join("world_the_end/region/r.0.0.mca"));
        let reason = Incompatibility::DataPacks(DataPacks::default());
        let target = dir.path().join("world_v2");
        copy_world_with_space(&source, &target, &reason, None).unwrap();
        assert!(target.is_dir());
        assert!(
            dir.path()
                .join("world_v2_nether/region/r.0.0.mca")
                .is_file()
        );
        assert!(
            dir.path()
                .join("world_v2_the_end/region/r.0.0.mca")
                .is_file()
        );
        // The originals stay.
        assert!(dir.path().join("world_nether/region/r.0.0.mca").is_file());
        assert!(dir.path().join("world_the_end/region/r.0.0.mca").is_file());
    }

    #[test]
    fn copy_refuses_a_taken_name_and_a_full_disk() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("world");
        write_level(&source, &level_with(&["vanilla", "file/x"], &[]));
        let reason = Incompatibility::DataPacks(DataPacks::default());
        fs::create_dir(dir.path().join("world_v2")).unwrap();
        assert!(matches!(
            copy_world_with_space(&source, &dir.path().join("world_v2"), &reason, None),
            Err(WorldCopyError::TargetExists(_))
        ));
        let target = dir.path().join("world_v3");
        let needed = tree_size(&source).unwrap();
        assert!(matches!(
            copy_world_with_space(&source, &target, &reason, Some(needed - 1)),
            Err(WorldCopyError::NotEnoughSpace { .. })
        ));
        assert!(!target.exists());
        copy_world_with_space(&source, &target, &reason, Some(needed)).unwrap();
        assert!(target.is_dir());
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_copy_leaves_no_valid_world() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("world");
        write_level(&source, &level_with(&["vanilla"], &[]));
        // A link is refused by the copy.
        touch(&dir.path().join("elsewhere/file"));
        std::os::unix::fs::symlink(dir.path().join("elsewhere"), source.join("link")).unwrap();
        let reason = Incompatibility::DataPacks(DataPacks::default());
        let target = dir.path().join("world_v2");
        assert!(
            copy_world_with_space(&source, &target, &reason, None).is_err(),
            "a symbolic link must be refused"
        );
        assert!(!target.exists());
        let leftovers: Vec<String> = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name != "world" && name != "elsewhere")
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }

    /// Every file under `root` with its bytes, sorted by path.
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
}

#[cfg(test)]
mod upgrade_tests {
    use super::*;
    use crate::RegionCompression;
    use crate::region::{OpenMode, RegionFile};
    use plank_types::ChunkPos;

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

    /// A world saved by 26.3: level.dat at 5023 and one chunk record at 5023.
    fn world_26_3(dir: &Path) -> PathBuf {
        let world = dir.join("world");
        fs::create_dir_all(world.join("region")).unwrap();
        let level = Compound::new().with(
            "Data",
            Compound::new()
                .with("DataVersion", 5023i32)
                .with("version", 19133i32)
                .with("LevelName", "world"),
        );
        fs::write(
            world.join("level.dat"),
            nbt_file::encode_gzip_nbt(&level).unwrap(),
        )
        .unwrap();
        let chunk = Compound::new()
            .with("DataVersion", 5023i32)
            .with("Status", "minecraft:full")
            .with("xPos", 0i32)
            .with("zPos", 0i32)
            .with("sections", Tag::List(Vec::new()));
        let raw = plank_nbt::to_file_bytes("", &chunk).unwrap();
        let compressed = RegionCompression::Zlib.compress(&raw).unwrap();
        let mut region = RegionFile::open(&world.join("region/r.0.0.mca"), OpenMode::ReadWrite)
            .unwrap()
            .unwrap();
        region
            .write(ChunkPos::new(0, 0), RegionCompression::Zlib, &compressed, 1)
            .unwrap();
        region.sync().unwrap();
        world
    }

    #[test]
    fn an_upgrade_copy_leaves_the_original_and_upgrades_the_copy() {
        let dir = tempfile::tempdir().unwrap();
        let world = world_26_3(dir.path());
        let before = snapshot(&world);
        let target = dir.path().join("world_v2");
        let reason = Incompatibility::GameVersion(GameVersion {
            stored: 5023,
            supported: 5141,
        });
        copy_world(&world, &target, &reason).unwrap();

        // The original is byte for byte what it was.
        assert_eq!(snapshot(&world), before);
        // The copy is upgraded and has no marker left.
        assert!(!target.join(crate::upgrade::MARKER).exists());
        let level = nbt_file::read_gzip_nbt(&target.join("level.dat"))
            .unwrap()
            .unwrap();
        assert_eq!(
            level.compound("Data").unwrap().int("DataVersion"),
            Some(5141)
        );
        let mut region = RegionFile::open(&target.join("region/r.0.0.mca"), OpenMode::ReadOnly)
            .unwrap()
            .unwrap();
        let record = region.read(ChunkPos::new(0, 0)).unwrap().unwrap();
        let (bytes, _) = record.decompress_prefix(crate::region::WORLD_RECORD_BYTES);
        let (_, chunk, _) = plank_nbt::from_world_file_prefix(&bytes).unwrap();
        assert_eq!(chunk.int("DataVersion"), Some(5141));
        assert_eq!(chunk.string("status"), Some("minecraft:noise_biomes"));
    }
}
