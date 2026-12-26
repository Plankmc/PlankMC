//! Whole-file NBT documents (`level.dat`, saved data, player files) and the file operations
//! that keep them safe (R7, R56, R65).
//!
//! * Reading never treats an I/O error as absence: a missing file is `Ok(None)`, any other
//!   error is [`NbtFileError::Io`] ("unavailable"), and only damaged content is corrupt
//!   ([`NbtFileError::is_corrupt`]).
//! * Like vanilla, a reader parses exactly one root tag from the decompressed stream and
//!   ignores what follows it, including a damaged gzip trailer after a complete root.
//! * Writers never leave a half-written file in place: they write and sync a temporary file
//!   in the same folder and then rename it ([`write_atomic`], [`safe_replace`]) or link it
//!   ([`write_new`]).

use std::collections::hash_map::RandomState;
use std::fs::{self, File, OpenOptions};
use std::hash::{BuildHasher, Hasher};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use flate2::read::MultiGzDecoder;
use flate2::{Compression, GzBuilder};
use plank_nbt::{Compound, NbtError};
use tracing::{debug, warn};

use crate::error::{EncodeError, NbtFileError};

/// Decompressed bytes a reader accepts before giving up (the chunk limit of R3, decision 41).
const MAX_DECOMPRESSED_BYTES: usize = 1 << 30;

/// How often a rename is attempted before a write gives up (vanilla `Util.runWithRetries` uses
/// 10 immediate attempts; Plank backs off between attempts, see `with_retries`).
const RENAME_ATTEMPTS: u32 = 12;

/// The pause between rename attempts, so a transient Windows sharing violation (an antivirus
/// or indexer holding the file) can clear.
const RENAME_RETRY_DELAY: Duration = Duration::from_millis(10);

/// Reads a gzip-compressed NBT file. `Ok(None)` when the file does not exist.
pub fn read_gzip_nbt(path: &Path) -> Result<Option<Compound>, NbtFileError> {
    let Some(bytes) = read_file(path)? else {
        return Ok(None);
    };
    parse_gzip(path, &bytes).map(Some)
}

/// Reads an NBT file that is either gzip-compressed or raw, told apart by the gzip magic
/// `1f 8b` like vanilla's `SavedDataStorage.readTagFromDisk`. `Ok(None)` when the file does
/// not exist.
pub fn read_nbt_any(path: &Path) -> Result<Option<Compound>, NbtFileError> {
    let Some(bytes) = read_file(path)? else {
        return Ok(None);
    };
    if bytes.starts_with(&[0x1f, 0x8b]) {
        parse_gzip(path, &bytes).map(Some)
    } else {
        parse_root(path, &bytes).map(Some)
    }
}

/// Encodes a root compound as a gzip NBT file exactly as vanilla's `NbtIo.writeCompressed`
/// does: an unnamed root, deflate level 6 and the header `1f 8b 08 00 00 00 00 00 00 ff`
/// (no modification time, unknown OS), so files written by Plank and by Paper differ only in
/// their content.
pub fn encode_gzip_nbt(root: &Compound) -> Result<Vec<u8>, EncodeError> {
    let raw = plank_nbt::to_file_bytes("", root)?;
    let mut encoder = GzBuilder::new()
        .mtime(0)
        .operating_system(0xff)
        .write(Vec::with_capacity(raw.len() / 2 + 64), Compression::new(6));
    encoder
        .write_all(&raw)
        .and_then(|()| encoder.finish())
        .map_err(|e| EncodeError::Invalid(format!("gzip compression failed: {e}")))
}

/// Replaces `path` with `bytes` atomically: a synced temporary file in the same folder is
/// renamed over it (renames are retried), so readers see the old or the new content, never a
/// partial file. Creates the parent folder if needed.
///
/// Used for saved data (vanilla writes those in place; Plank does not leave a window where a
/// crash truncates them).
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = parent_dir(path)?;
    fs::create_dir_all(dir)?;
    let temp = write_temp(dir, &temp_prefix_for(path), ".tmp", bytes)?;
    let renamed = with_retries(|| fs::rename(&temp, path));
    if renamed.is_err() {
        remove_quietly(&temp);
    }
    renamed
}

/// Creates `path` with `bytes` only if nothing exists at that path, whatever it is (a file,
/// a corrupt file, a folder): `Ok(false)` means something was there and nothing was written.
/// Creates the parent folder if needed.
///
/// The content is written to a synced temporary file first and hard-linked into place, which
/// fails atomically if the target exists, so the target never appears half-written. Where
/// hard links are unsupported, the file is created with `create_new` and written in place; a
/// partial file is removed if that write fails. Used to import and create saved data without
/// ever replacing what is there (R52, R55).
pub fn write_new(path: &Path, bytes: &[u8]) -> io::Result<bool> {
    let dir = parent_dir(path)?;
    fs::create_dir_all(dir)?;
    if fs::symlink_metadata(path).is_ok() {
        return Ok(false);
    }
    let temp = write_temp(dir, &temp_prefix_for(path), ".tmp", bytes)?;
    let linked = fs::hard_link(&temp, path);
    remove_quietly(&temp);
    match linked {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        Err(e) => {
            debug!(
                "Cannot hard-link {} ({e}); creating it in place",
                path.display()
            );
            create_new_in_place(path, bytes)
        }
    }
}

/// Replaces `target` with `bytes`, keeping the previous content as `backup`, with vanilla's
/// `Util.safeReplaceFile` steps (R56, R65):
///
/// 1. write and sync a temporary file `<temp_prefix><random>.dat` next to `target`;
/// 2. if `target` exists: delete `backup`, then rename `target` to `backup`;
/// 3. rename the temporary file to `target`; if that fails, rename `backup` back to `target`.
///
/// Each rename is attempted up to 12 times with exponential backoff (see `with_retries`). A crash at any point leaves either
/// `target` or `backup` holding a complete copy (readers fall back to the backup). A `target`
/// that exists but is not a regular file (for example a folder) is refused and left alone.
pub fn safe_replace(
    target: &Path,
    bytes: &[u8],
    backup: &Path,
    temp_prefix: &str,
) -> io::Result<()> {
    safe_replace_with(target, bytes, backup, temp_prefix, &mut |from, to| {
        fs::rename(from, to)
    })
}

/// [`safe_replace`] with the rename operation injectable, so tests can fail any step.
fn safe_replace_with(
    target: &Path,
    bytes: &[u8],
    backup: &Path,
    temp_prefix: &str,
    rename: &mut dyn FnMut(&Path, &Path) -> io::Result<()>,
) -> io::Result<()> {
    let dir = parent_dir(target)?;
    fs::create_dir_all(dir)?;
    let target_exists = match fs::symlink_metadata(target) {
        Ok(meta) if meta.is_file() => true,
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} exists but is not a regular file", target.display()),
            ));
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => false,
        Err(e) => return Err(e),
    };
    let temp = write_temp(dir, temp_prefix, ".dat", bytes)?;

    if target_exists
        && let Err(e) = with_retries(|| {
            remove_if_exists(backup)?;
            rename(target, backup)
        })
    {
        remove_quietly(&temp);
        return Err(e);
    }
    if let Err(e) = with_retries(|| rename(&temp, target)) {
        if target_exists && let Err(restore) = with_retries(|| rename(backup, target)) {
            warn!(
                "Failed to restore {} from {}: {restore}",
                target.display(),
                backup.display()
            );
        }
        remove_quietly(&temp);
        return Err(e);
    }
    Ok(())
}

/// Copies a damaged file aside before it is replaced or ignored, as vanilla's
/// `PlayerDataStorage.backup` does: `<folder of path>/<stem>_corrupted_<timestamp><suffix>`,
/// with [`utc_file_timestamp`] of `now`. An existing backup of the same name is replaced.
/// Returns the backup's path.
///
/// For a player file, `stem` is the UUID and `suffix` `.dat` or `.dat_old`.
pub fn backup_corrupted(
    path: &Path,
    stem: &str,
    suffix: &str,
    now: SystemTime,
) -> io::Result<PathBuf> {
    let backup = parent_dir(path)?.join(format!(
        "{stem}_corrupted_{}{suffix}",
        utc_file_timestamp(now)
    ));
    fs::copy(path, &backup)?;
    Ok(backup)
}

/// Formats a time as vanilla's `FileNameDateFormatter` does, `yyyy-MM-dd_HH-mm-ss`, in UTC
/// (vanilla uses the local time zone; UTC keeps names stable across machines). Years beyond
/// 9999 get a `+` sign and negative years a `-`, as Java's `SignStyle.EXCEEDS_PAD`.
pub fn utc_file_timestamp(time: SystemTime) -> String {
    let seconds = match time.duration_since(UNIX_EPOCH) {
        Ok(after) => i64::try_from(after.as_secs()).unwrap_or(i64::MAX),
        Err(before) => {
            let before = before.duration();
            let whole = i64::try_from(before.as_secs()).unwrap_or(i64::MAX);
            // Round toward negative infinity: 0.5 s before the epoch is 23:59:59.
            -whole - i64::from(before.subsec_nanos() > 0)
        }
    };
    let days = seconds.div_euclid(86_400);
    let of_day = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let year = if year > 9999 {
        format!("+{year}")
    } else if year < 0 {
        format!("-{:04}", year.unsigned_abs())
    } else {
        format!("{year:04}")
    };
    format!(
        "{year}-{month:02}-{day:02}_{:02}-{:02}-{:02}",
        of_day / 3600,
        of_day % 3600 / 60,
        of_day % 60
    )
}

/// The proleptic Gregorian date of a day count since 1970-01-01 (Howard Hinnant's
/// `civil_from_days`).
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// Reads a whole file; `Ok(None)` only when it does not exist.
fn read_file(path: &Path) -> Result<Option<Vec<u8>>, NbtFileError> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(NbtFileError::Io {
            path: path.to_path_buf(),
            source,
        }),
    }
}

/// Decompresses (multi-member) gzip and parses the root from the bytes produced before any
/// decompression error.
fn parse_gzip(path: &Path, bytes: &[u8]) -> Result<Compound, NbtFileError> {
    let (raw, error) = gunzip_prefix(bytes, MAX_DECOMPRESSED_BYTES);
    match (parse_root(path, &raw), error) {
        (Ok(root), None) => Ok(root),
        (Ok(root), Some(error)) => {
            debug!(
                "{}: ignoring a compression error after the NBT root: {error}",
                path.display()
            );
            Ok(root)
        }
        (Err(e), None) => Err(e),
        (Err(_), Some(source)) => Err(NbtFileError::Decompress {
            path: path.to_path_buf(),
            source,
        }),
    }
}

/// Parses one root compound and ignores trailing bytes (vanilla `NbtIo.read`).
fn parse_root(path: &Path, bytes: &[u8]) -> Result<Compound, NbtFileError> {
    match plank_nbt::from_file_prefix(bytes) {
        Ok((_, root, _)) => Ok(root),
        Err(NbtError::RootNotCompound(_)) => Err(NbtFileError::NotCompound {
            path: path.to_path_buf(),
        }),
        Err(source) => Err(NbtFileError::Parse {
            path: path.to_path_buf(),
            source,
        }),
    }
}

/// Decompresses gzip members until the end of the data, an error, or `limit` bytes.
fn gunzip_prefix(data: &[u8], limit: usize) -> (Vec<u8>, Option<io::Error>) {
    let mut decoder = MultiGzDecoder::new(data);
    let mut out = Vec::new();
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        match decoder.read(&mut buffer) {
            Ok(0) => return (out, None),
            Ok(n) => {
                if out.len().saturating_add(n) > limit {
                    let room = limit - out.len();
                    out.extend_from_slice(&buffer[..room]);
                    let error = io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("more than {limit} bytes once decompressed"),
                    );
                    return (out, Some(error));
                }
                out.extend_from_slice(&buffer[..n]);
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return (out, Some(e)),
        }
    }
}

/// The folder a file lives in (`.` for a bare file name).
fn parent_dir(path: &Path) -> io::Result<&Path> {
    match path.parent() {
        Some(parent) if parent.as_os_str().is_empty() => Ok(Path::new(".")),
        Some(parent) => Ok(parent),
        None => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} has no parent folder", path.display()),
        )),
    }
}

/// `<file name>.` as the prefix of a temporary file next to `path`.
fn temp_prefix_for(path: &Path) -> String {
    let name = path
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    format!("{name}.")
}

/// Creates a new temporary file `<prefix><random><suffix>` in `dir` holding `bytes`, synced to
/// disk. The file is removed again if writing it fails.
fn write_temp(dir: &Path, prefix: &str, suffix: &str, bytes: &[u8]) -> io::Result<PathBuf> {
    let (path, mut file) = create_unique(dir, prefix, suffix)?;
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    match written {
        Ok(()) => Ok(path),
        Err(e) => {
            remove_quietly(&path);
            Err(e)
        }
    }
}

fn create_unique(dir: &Path, prefix: &str, suffix: &str) -> io::Result<(PathBuf, File)> {
    for _ in 0..64 {
        let path = dir.join(format!("{prefix}{}{suffix}", random_token()));
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => return Ok((path, file)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        format!("cannot create a unique temporary file in {}", dir.display()),
    ))
}

/// A number that differs between calls, threads and processes (not cryptographic).
fn random_token() -> u64 {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
    hasher.write_u32(std::process::id());
    if let Ok(now) = SystemTime::now().duration_since(UNIX_EPOCH) {
        hasher.write_u128(now.as_nanos());
    }
    hasher.finish()
}

/// `create_new` + write + sync; removes a partial file on error.
fn create_new_in_place(path: &Path, bytes: &[u8]) -> io::Result<bool> {
    let mut file = match OpenOptions::new().write(true).create_new(true).open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Ok(false),
        Err(e) => return Err(e),
    };
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    match written {
        Ok(()) => Ok(true),
        Err(e) => {
            remove_quietly(path);
            Err(e)
        }
    }
}

pub(crate) fn with_retries(mut operation: impl FnMut() -> io::Result<()>) -> io::Result<()> {
    let mut attempt = 1;
    loop {
        match operation() {
            Ok(()) => return Ok(()),
            Err(e) if attempt >= RENAME_ATTEMPTS => return Err(e),
            Err(_) => {
                // Exponential backoff capped at 320 ms (about 2.2 s in total): on Windows an
                // antivirus or indexer handle on a just-created file can outlast short retries.
                std::thread::sleep(RENAME_RETRY_DELAY * (1 << (attempt - 1).min(5)));
                attempt += 1;
            }
        }
    }
}

fn remove_if_exists(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

fn remove_quietly(path: &Path) {
    if let Err(e) = remove_if_exists(path) {
        warn!("Failed to remove temporary file {}: {e}", path.display());
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use flate2::write::GzEncoder;
    use plank_nbt::Tag;

    use super::*;

    fn document() -> Compound {
        Compound::new()
            .with("DataVersion", 5023i32)
            .with("data", Compound::new().with("seed", 1_234_567_890i64))
    }

    fn gzip(bytes: &[u8]) -> Vec<u8> {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(bytes).unwrap();
        encoder.finish().unwrap()
    }

    fn files_in(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn gzip_header_matches_vanilla() {
        let bytes = encode_gzip_nbt(&document()).unwrap();
        assert_eq!(
            bytes[..10],
            [0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff]
        );
    }

    #[test]
    fn gzip_round_trip_and_missing_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("level.dat");
        assert!(read_gzip_nbt(&path).unwrap().is_none());
        assert!(read_nbt_any(&path).unwrap().is_none());
        fs::write(&path, encode_gzip_nbt(&document()).unwrap()).unwrap();
        assert_eq!(read_gzip_nbt(&path).unwrap(), Some(document()));
        assert_eq!(read_nbt_any(&path).unwrap(), Some(document()));
    }

    #[test]
    fn a_too_long_string_is_stored_empty() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("level.dat");
        let long = document().with("long", "x".repeat(70_000));
        fs::write(&path, encode_gzip_nbt(&long).unwrap()).unwrap();
        assert_eq!(
            read_gzip_nbt(&path).unwrap(),
            Some(document().with("long", ""))
        );
    }

    #[test]
    fn raw_nbt_is_read_only_by_the_lenient_reader() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("raids.dat");
        fs::write(&path, plank_nbt::to_file_bytes("", &document()).unwrap()).unwrap();
        assert_eq!(read_nbt_any(&path).unwrap(), Some(document()));
        let error = read_gzip_nbt(&path).unwrap_err();
        assert!(
            matches!(error, NbtFileError::Decompress { .. }),
            "{error:?}"
        );
        assert!(error.is_corrupt());
    }

    #[test]
    fn a_small_file_that_expands_past_the_heap_quota_is_corrupt() {
        // `{l: List<Byte>[50_000_000]}`: about 50 KB of gzip, 50 MB decompressed, and several
        // GB once decoded as `Tag`s. Refused as corrupt instead of aborting on allocation.
        let len: i32 = 50_000_000;
        let mut raw = vec![10, 0, 0, 9, 0, 1, b'l', 1];
        raw.extend_from_slice(&len.to_be_bytes());
        raw.resize(raw.len() + 50_000_000, 0);
        raw.push(0);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("level.dat");
        fs::write(&path, gzip(&raw)).unwrap();
        let error = read_gzip_nbt(&path).unwrap_err();
        assert!(
            matches!(
                error,
                NbtFileError::Parse {
                    source: NbtError::TooLarge(plank_nbt::HEAP_QUOTA),
                    ..
                }
            ),
            "{error:?}"
        );
        assert!(error.is_corrupt());
    }

    #[test]
    fn a_folder_at_the_path_is_unavailable_not_corrupt() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("player.dat");
        fs::create_dir(&path).unwrap();
        for result in [read_gzip_nbt(&path), read_nbt_any(&path)] {
            let error = result.unwrap_err();
            assert!(matches!(error, NbtFileError::Io { .. }), "{error:?}");
            assert!(!error.is_corrupt());
            assert_eq!(error.path(), path);
        }
    }

    #[test]
    fn damaged_content_is_corrupt() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.dat");
        let raw = plank_nbt::to_file_bytes("", &document()).unwrap();
        let cases: [(&str, Vec<u8>); 5] = [
            ("empty", Vec::new()),
            ("garbage", b"not gzip at all".to_vec()),
            ("gzip of garbage", gzip(b"\x0a\x00")),
            ("truncated gzip", gzip(&raw)[..20].to_vec()),
            (
                "string root",
                gzip(&plank_nbt::to_network_bytes(&Tag::from("x")).unwrap()),
            ),
        ];
        for (name, bytes) in cases {
            fs::write(&path, bytes).unwrap();
            let error = read_gzip_nbt(&path).unwrap_err();
            assert!(error.is_corrupt(), "{name}: {error:?}");
        }
        fs::write(&path, gzip(&[8, 0, 0, 0, 1, b'x'])).unwrap();
        assert!(matches!(
            read_gzip_nbt(&path),
            Err(NbtFileError::NotCompound { .. })
        ));
        fs::write(&path, gzip(b"\x0a\x00")).unwrap();
        assert!(matches!(
            read_gzip_nbt(&path),
            Err(NbtFileError::Parse { .. })
        ));
    }

    #[test]
    fn only_the_first_root_matters() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.dat");
        let raw = plank_nbt::to_file_bytes("", &document()).unwrap();

        // Bytes after the root.
        let mut padded = raw.clone();
        padded.extend_from_slice(b"trailing");
        fs::write(&path, gzip(&padded)).unwrap();
        assert_eq!(read_gzip_nbt(&path).unwrap(), Some(document()));

        // A damaged CRC after a complete root (vanilla never checks it).
        let mut damaged = gzip(&raw);
        let crc = damaged.len() - 8;
        damaged[crc] ^= 0xff;
        fs::write(&path, &damaged).unwrap();
        assert_eq!(read_gzip_nbt(&path).unwrap(), Some(document()));

        // Several gzip members (Java's GZIPInputStream reads them all).
        let (first, second) = raw.split_at(raw.len() / 2);
        let mut members = gzip(first);
        members.extend_from_slice(&gzip(second));
        fs::write(&path, &members).unwrap();
        assert_eq!(read_gzip_nbt(&path).unwrap(), Some(document()));
    }

    #[test]
    fn decompression_stops_at_the_limit() {
        let raw = plank_nbt::to_file_bytes("", &document()).unwrap();
        let mut padded = raw.clone();
        padded.extend_from_slice(&[0u8; 4096]);
        let compressed = gzip(&padded);
        let (prefix, error) = gunzip_prefix(&compressed, raw.len());
        assert_eq!(prefix, raw);
        assert!(error.is_some());
        let (all, error) = gunzip_prefix(&compressed, MAX_DECOMPRESSED_BYTES);
        assert_eq!(all, padded);
        assert!(error.is_none());
    }

    #[test]
    fn write_atomic_replaces_and_leaves_no_temporary_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir
            .path()
            .join("data")
            .join("minecraft")
            .join("weather.dat");
        write_atomic(&path, b"one").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"one");
        write_atomic(&path, b"two").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"two");
        assert_eq!(files_in(path.parent().unwrap()), ["weather.dat"]);
    }

    #[test]
    fn write_new_never_replaces() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("paper").join("metadata.dat");
        assert!(write_new(&path, b"first").unwrap());
        assert!(!write_new(&path, b"second").unwrap());
        assert_eq!(fs::read(&path).unwrap(), b"first");
        assert_eq!(files_in(path.parent().unwrap()), ["metadata.dat"]);

        // Anything at the path counts as existing, even a folder.
        let folder = dir.path().join("folder.dat");
        fs::create_dir(&folder).unwrap();
        assert!(!write_new(&folder, b"x").unwrap());
        assert!(folder.is_dir());

        // The in-place fallback has the same semantics.
        let fallback = dir.path().join("fallback.dat");
        assert!(create_new_in_place(&fallback, b"a").unwrap());
        assert!(!create_new_in_place(&fallback, b"b").unwrap());
        assert_eq!(fs::read(&fallback).unwrap(), b"a");
    }

    #[test]
    fn safe_replace_rotates_the_backup() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("level.dat");
        let backup = dir.path().join("level.dat_old");

        // No previous file: no backup.
        safe_replace(&target, b"A", &backup, "level").unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"A");
        assert!(!backup.exists());

        fs::write(&backup, b"OLD").unwrap();
        safe_replace(&target, b"B", &backup, "level").unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"B");
        assert_eq!(fs::read(&backup).unwrap(), b"A");
        assert_eq!(files_in(dir.path()), ["level.dat", "level.dat_old"]);
    }

    #[test]
    fn safe_replace_restores_the_target_when_the_final_rename_fails() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("u.dat");
        let backup = dir.path().join("u.dat_old");
        fs::write(&target, b"A").unwrap();
        fs::write(&backup, b"OLD").unwrap();

        let mut attempts = 0;
        let result = safe_replace_with(&target, b"B", &backup, "u-", &mut |from, to| {
            if to == target && from != backup {
                attempts += 1;
                return Err(io::Error::other("injected"));
            }
            fs::rename(from, to)
        });
        assert!(result.is_err());
        assert_eq!(attempts, RENAME_ATTEMPTS);
        assert_eq!(fs::read(&target).unwrap(), b"A");
        // As in vanilla, the restored file is the only copy left.
        assert_eq!(files_in(dir.path()), ["u.dat"]);
    }

    #[test]
    fn safe_replace_keeps_everything_when_the_backup_fails() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("u.dat");
        let backup = dir.path().join("u.dat_old");
        fs::write(&target, b"A").unwrap();
        let result = safe_replace_with(&target, b"B", &backup, "u-", &mut |_, _| {
            Err(io::Error::other("injected"))
        });
        assert!(result.is_err());
        assert_eq!(fs::read(&target).unwrap(), b"A");
        assert_eq!(files_in(dir.path()), ["u.dat"]);
    }

    #[test]
    fn safe_replace_refuses_a_folder_target() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("u.dat");
        let backup = dir.path().join("u.dat_old");
        fs::create_dir(&target).unwrap();
        fs::write(&backup, b"OLD").unwrap();
        assert!(safe_replace(&target, b"B", &backup, "u-").is_err());
        assert!(target.is_dir());
        assert_eq!(fs::read(&backup).unwrap(), b"OLD");
        assert_eq!(files_in(dir.path()), ["u.dat", "u.dat_old"]);
    }

    #[test]
    fn safe_replace_uses_the_temp_prefix() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("u.dat");
        let backup = dir.path().join("u.dat_old");
        let mut seen = None;
        safe_replace_with(&target, b"B", &backup, "uuid-", &mut |from, to| {
            seen = from.file_name().map(|n| n.to_string_lossy().into_owned());
            fs::rename(from, to)
        })
        .unwrap();
        let name = seen.unwrap();
        assert!(name.starts_with("uuid-"), "{name}");
        assert_eq!(Path::new(&name).extension(), Some("dat".as_ref()), "{name}");
    }

    #[test]
    fn corrupted_files_are_copied_aside_with_a_utc_name() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("0000-uuid.dat");
        fs::write(&path, b"broken").unwrap();
        let now = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let backup = backup_corrupted(&path, "0000-uuid", ".dat", now).unwrap();
        assert_eq!(
            backup,
            dir.path()
                .join("0000-uuid_corrupted_2023-11-14_22-13-20.dat")
        );
        assert_eq!(fs::read(&backup).unwrap(), b"broken");
        assert_eq!(fs::read(&path).unwrap(), b"broken");
        // A second backup within the same second replaces the first (vanilla REPLACE_EXISTING).
        fs::write(&path, b"broken again").unwrap();
        backup_corrupted(&path, "0000-uuid", ".dat", now).unwrap();
        assert_eq!(fs::read(&backup).unwrap(), b"broken again");
        assert!(backup_corrupted(&dir.path().join("missing"), "m", ".dat", now).is_err());
    }

    #[test]
    fn utc_file_timestamps() {
        let at = |seconds: u64| utc_file_timestamp(UNIX_EPOCH + Duration::from_secs(seconds));
        assert_eq!(at(0), "1970-01-01_00-00-00");
        assert_eq!(at(1_700_000_000), "2023-11-14_22-13-20");
        assert_eq!(at(951_782_400), "2000-02-29_00-00-00");
        assert_eq!(at(951_868_799), "2000-02-29_23-59-59");
        assert_eq!(at(4_107_542_400), "2100-03-01_00-00-00");
        assert_eq!(at(253_402_300_799), "9999-12-31_23-59-59");
        assert_eq!(at(253_402_300_800), "+10000-01-01_00-00-00");
        assert_eq!(
            utc_file_timestamp(UNIX_EPOCH - Duration::from_secs(1)),
            "1969-12-31_23-59-59"
        );
        assert_eq!(
            utc_file_timestamp(UNIX_EPOCH - Duration::from_millis(500)),
            "1969-12-31_23-59-59"
        );
        // Windows cannot represent times before 1601.
        let year_minus_one = Duration::from_hours(17_277_432); // 62 198 755 200 s
        if let Some(before) = UNIX_EPOCH.checked_sub(year_minus_one) {
            assert_eq!(utc_file_timestamp(before), "-0001-01-01_00-00-00");
        }
    }
}
