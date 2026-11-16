//! # plank-userfiles
//!
//! **Layer:** adapter (driven side). Depends only on `plank-ports`; never on the application
//! crate or on other adapters.
//!
//! The JSON files in the server folder that vanilla and Paper keep next to
//! `server.properties`: `ops.json`, `whitelist.json`, `banned-players.json` and
//! `banned-ips.json`, behind the [`AdminListStore`] port ([`UserFiles`]).
//!
//! Formats and rules are Paper's, so files move freely between Plank and Paper:
//!
//! * Gson's pretty printing, byte for byte (two spaces, HTML-safe escapes, `[]` when empty, no
//!   trailing newline), with vanilla's property order per list;
//! * ban dates as `yyyy-MM-dd HH:mm:ss Z` in the server's time zone, `forever` for a ban that
//!   never ends, no `reason` property when there is none;
//! * bans that have already expired are dropped when a file is read;
//! * a file that cannot be read is renamed to `<name>.backup` and the list starts from the
//!   entries read before the problem (Paper's `Unable to read file ...` recovery);
//! * at startup, as vanilla, the ban lists and `ops.json` are written back (normalised) and
//!   `whitelist.json` is created if it does not exist.
//!
//! Writes never run on the caller's thread: one worker (`Plank User Files`) writes the lists
//! in submission order, each through a temporary file renamed over the target, and a save
//! still waiting is replaced by a newer save of the same list. Legacy `.txt` lists are not
//! converted (a warning names them).

#![forbid(unsafe_code)]

mod codec;
mod dates;
mod gson;
mod worker;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

pub use jiff::tz::TimeZone;
use plank_ports::{
    AdminListEntries, AdminListKind, AdminListStore, AdminLists, IoCompletionSink, StorageError,
};
use tracing::warn;

use worker::Writer;

/// Every list, in vanilla's startup order (user bans, IP bans, ops, whitelist).
const KINDS: [AdminListKind; 4] = [
    AdminListKind::BannedPlayers,
    AdminListKind::BannedIps,
    AdminListKind::Ops,
    AdminListKind::Whitelist,
];

/// The legacy (pre-1.7.6) list files vanilla would convert.
const LEGACY_FILES: [&str; 4] = [
    "banned-ips.txt",
    "banned-players.txt",
    "ops.txt",
    "white-list.txt",
];

/// The file name of a list.
pub fn file_name(kind: AdminListKind) -> &'static str {
    match kind {
        AdminListKind::Ops => "ops.json",
        AdminListKind::Whitelist => "whitelist.json",
        AdminListKind::BannedPlayers => "banned-players.json",
        AdminListKind::BannedIps => "banned-ips.json",
    }
}

/// The admin list files of one server folder (implements [`AdminListStore`]).
pub struct UserFiles {
    dir: PathBuf,
    zone: TimeZone,
    writer: Writer,
}

impl std::fmt::Debug for UserFiles {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UserFiles")
            .field("dir", &self.dir)
            .finish_non_exhaustive()
    }
}

impl UserFiles {
    /// The lists in `dir` (the server folder), with dates in the system time zone (UTC when
    /// it cannot be determined). Failed saves are reported to `sink`.
    pub fn open(dir: impl Into<PathBuf>, sink: Arc<dyn IoCompletionSink>) -> Self {
        Self::with_time_zone(dir, sink, system_time_zone())
    }

    /// Like [`UserFiles::open`] with dates in `zone`.
    pub fn with_time_zone(
        dir: impl Into<PathBuf>,
        sink: Arc<dyn IoCompletionSink>,
        zone: TimeZone,
    ) -> Self {
        let dir = dir.into();
        let writer = Writer::start(dir.clone(), zone.clone(), sink);
        Self { dir, zone, writer }
    }

    /// The server folder.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The time zone of the dates written.
    pub fn time_zone(&self) -> &TimeZone {
        &self.zone
    }

    /// The path of a list's file.
    pub fn path(&self, kind: AdminListKind) -> PathBuf {
        self.dir.join(file_name(kind))
    }

    /// Reads one list (backing a corrupt file up), at `now_ms`.
    fn read(&self, kind: AdminListKind, now_ms: i64) -> AdminListEntries {
        read_list(&self.path(kind), kind, now_ms)
    }
}

/// The system time zone, or UTC when it cannot be determined (for example on Windows, where
/// Plank ships no time zone database).
pub fn system_time_zone() -> TimeZone {
    TimeZone::try_system().unwrap_or(TimeZone::UTC)
}

impl AdminListStore for UserFiles {
    fn load_all(&self) -> Result<AdminLists, StorageError> {
        for legacy in LEGACY_FILES {
            if self.dir.join(legacy).exists() {
                warn!(
                    "Found {legacy}: legacy list files are not converted by Plank; add its \
                     entries again with commands"
                );
            }
        }
        let now = now_ms();
        let mut lists = AdminLists::default();
        for kind in KINDS {
            match self.read(kind, now) {
                AdminListEntries::Ops(entries) => lists.ops = entries,
                AdminListEntries::Whitelist(entries) => lists.whitelist = entries,
                AdminListEntries::BannedPlayers(entries) => lists.banned_players = entries,
                AdminListEntries::BannedIps(entries) => lists.banned_ips = entries,
            }
        }
        // Vanilla's startup saves: the ban lists and the operators always (normalised, expired
        // bans gone), the whitelist only when its file does not exist.
        self.save(AdminListEntries::BannedPlayers(
            lists.banned_players.clone(),
        ));
        self.save(AdminListEntries::BannedIps(lists.banned_ips.clone()));
        self.save(AdminListEntries::Ops(lists.ops.clone()));
        if !self.path(AdminListKind::Whitelist).exists() {
            self.save(AdminListEntries::Whitelist(lists.whitelist.clone()));
        }
        Ok(lists)
    }

    fn save(&self, entries: AdminListEntries) {
        self.writer.submit(entries);
    }

    fn load(&self, kind: AdminListKind) -> Result<AdminListEntries, StorageError> {
        self.writer.wait_idle(kind);
        Ok(self.read(kind, now_ms()))
    }

    fn shutdown(&self) {
        self.writer.shutdown();
    }
}

impl Drop for UserFiles {
    fn drop(&mut self) {
        self.writer.shutdown();
    }
}

/// Reads and decodes a list file. A missing file is an empty list; an unreadable one is
/// warned about and read as empty; a corrupt one is backed up (Paper).
fn read_list(path: &Path, kind: AdminListKind, now_ms: i64) -> AdminListEntries {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return codec::empty(kind),
        Err(e) => {
            warn!("Failed to load {}: {e}", path.display());
            return codec::empty(kind);
        }
    };
    let text = String::from_utf8_lossy(&bytes);
    let decoded = codec::decode(kind, &text, now_ms);
    if let Some(corrupt) = decoded.corrupt {
        let backup = backup_path(path);
        warn!(
            "Unable to read file {}, backing it up to {} and creating new copy. ({})",
            path.display(),
            backup.display(),
            corrupt.0
        );
        if let Err(e) = std::fs::rename(path, &backup) {
            warn!("Could not back up {}: {e}", path.display());
        }
        let _ = std::fs::remove_file(path);
    }
    decoded.entries
}

/// `<file>.backup` next to the file.
fn backup_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".backup");
    PathBuf::from(name)
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

#[cfg(test)]
mod tests;
