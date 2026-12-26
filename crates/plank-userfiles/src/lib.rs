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
//! * a file that cannot be opened or read (no access, a disk error, a link to nothing) is
//!   never written: a ban list, or the white list while it is on, then stops the start before
//!   any list is touched; `ops.json` leaves the server without operators, and an unreadable
//!   `whitelist.json` keeps the white list that is off from being switched on;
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

use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

pub use jiff::tz::TimeZone;
use plank_ports::{
    AdminListEntries, AdminListKind, AdminListStore, AdminLists, IoCompletionSink, StorageError,
    StorageErrorKind,
};
use tracing::{error, warn};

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
    /// Whether the white list is on, so that a start needs `whitelist.json`.
    white_list: bool,
    /// The lists the server starts without although their file cannot be read.
    left_out: BTreeSet<AdminListKind>,
    /// The lists whose file could not be read: saves of them are dropped.
    unreadable: Mutex<BTreeSet<AdminListKind>>,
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
        Self {
            dir,
            zone,
            writer,
            white_list: true,
            left_out: BTreeSet::new(),
            unreadable: Mutex::default(),
        }
    }

    /// The lists of a server whose white list is `on` or off (on unless said): while it is
    /// off, a start does not need `whitelist.json`.
    #[must_use]
    pub fn white_list(mut self, on: bool) -> Self {
        self.white_list = on;
        self
    }

    /// The lists of a server that was told to start without `lists` should their files not
    /// be readable ([`unreadable_lists`]): they are then empty and never written.
    #[must_use]
    pub fn without(mut self, lists: &[AdminListKind]) -> Self {
        self.left_out = lists.iter().copied().collect();
        self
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

    /// Remembers whether the file of `kind` could be read and, if it could, decodes it at
    /// `now_ms` (backing a corrupt file up).
    fn settle(
        &self,
        kind: AdminListKind,
        file: io::Result<Option<Vec<u8>>>,
        now_ms: i64,
    ) -> io::Result<AdminListEntries> {
        if file.is_ok() {
            self.blocked().remove(&kind);
        } else {
            self.blocked().insert(kind);
        }
        file.map(|bytes| decode_list(&self.path(kind), kind, bytes, now_ms))
    }

    fn blocked(&self) -> MutexGuard<'_, BTreeSet<AdminListKind>> {
        self.unreadable
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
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
        // Every file is read before any is recovered: a corrupt file is renamed, and its
        // good entries are lost when the start then stops at another file before they are
        // saved.
        let files = KINDS.map(|kind| (kind, read_file(&self.path(kind))));
        for (kind, file) in &files {
            if let Err(e) = file
                && needed_to_start(*kind, self.white_list)
                && !self.left_out.contains(kind)
            {
                return Err(refusal(&self.path(*kind), e));
            }
        }
        let now = now_ms();
        let mut lists = AdminLists::default();
        for (kind, file) in files {
            let entries = match self.settle(kind, file, now) {
                Ok(entries) => entries,
                // No operators is the safe side: the server runs and nobody gets rights.
                Err(e) if kind == AdminListKind::Ops => {
                    error!(
                        "Failed to load operators list: {} cannot be read ({e}). No player is \
                         an operator, and the file is not changed; correct it and restart the \
                         server",
                        self.path(kind).display()
                    );
                    continue;
                }
                Err(e) if self.left_out.contains(&kind) && kind == AdminListKind::Whitelist => {
                    warn!(
                        "The white list is on and {} was not read ({e}): only operators can join \
                         in this run. The file is not changed; correct it and run /whitelist \
                         reload",
                        self.path(kind).display()
                    );
                    continue;
                }
                Err(e) if self.left_out.contains(&kind) => {
                    warn!(
                        "The bans in {} do not work in this run: the file was not read ({e}). It \
                         is not changed, and no ban of this list can be added or lifted; correct \
                         it and restart the server",
                        self.path(kind).display()
                    );
                    continue;
                }
                // Only the white list that is off gets here.
                Err(e) => {
                    error!(
                        "Failed to load white-list: {} cannot be read ({e}). The white list is \
                         off, so the server starts; the file is not changed, and the white list \
                         cannot be switched on until /whitelist reload reads it",
                        self.path(kind).display()
                    );
                    continue;
                }
            };
            match entries {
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
        // An unreadable file holds entries the server never saw.
        if !self.blocked().contains(&entries.kind()) {
            self.writer.submit(entries);
        }
    }

    fn unreadable(&self, kind: AdminListKind) -> bool {
        self.blocked().contains(&kind)
    }

    fn load(&self, kind: AdminListKind) -> Result<AdminListEntries, StorageError> {
        self.writer.wait_idle(kind);
        let file = read_file(&self.path(kind));
        self.settle(kind, file, now_ms()).map_err(|e| {
            StorageError::new(
                StorageErrorKind::Io,
                format!("{} cannot be read ({e})", self.path(kind).display()),
            )
        })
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

/// Whether a server must not start without this file: without its bans, or the white list
/// that is on, it would let in the players they keep out.
fn needed_to_start(kind: AdminListKind, white_list: bool) -> bool {
    match kind {
        AdminListKind::Ops => false,
        AdminListKind::Whitelist => white_list,
        AdminListKind::BannedPlayers | AdminListKind::BannedIps => true,
    }
}

/// Why a start stops at the list file `path`, which cannot be read.
pub fn refusal(path: &Path, error: &io::Error) -> StorageError {
    StorageError::new(
        StorageErrorKind::Io,
        format!(
            "{} cannot be read ({error}). Plank does not start without it: give the server \
             read access to the file, or move it away to start with an empty list",
            path.display()
        ),
    )
}

/// The bytes of a list file, `None` when there is none. A link to nothing is an error: the
/// list it stands for is elsewhere, on a disk that is not there.
fn read_file(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            if std::fs::symlink_metadata(path).is_ok() {
                Err(io::Error::new(e.kind(), "the link points to nothing"))
            } else {
                Ok(None)
            }
        }
        Err(e) => Err(e),
    }
}

/// The lists the server in `dir` must not start without ([`UserFiles::white_list`] says
/// which the white list is) and whose file cannot be read, each with why. Nothing is
/// changed.
pub fn unreadable_lists(dir: &Path, white_list: bool) -> Vec<(AdminListKind, io::Error)> {
    KINDS
        .into_iter()
        .filter(|kind| needed_to_start(*kind, white_list))
        .filter_map(|kind| {
            let path = dir.join(file_name(kind));
            read_file(&path).err().map(|e| (kind, e))
        })
        .collect()
}

/// Fails, changing nothing, when there is one of [`unreadable_lists`]. For a start to call
/// before it changes anything else.
pub fn check_lists(dir: &Path, white_list: bool) -> Result<(), StorageError> {
    match unreadable_lists(dir, white_list).into_iter().next() {
        Some((kind, error)) => Err(refusal(&dir.join(file_name(kind)), &error)),
        None => Ok(()),
    }
}

/// Decodes the bytes of a list file. A missing file is an empty list; a corrupt one is backed
/// up (Paper).
fn decode_list(
    path: &Path,
    kind: AdminListKind,
    bytes: Option<Vec<u8>>,
    now_ms: i64,
) -> AdminListEntries {
    let Some(bytes) = bytes else {
        return codec::empty(kind);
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
