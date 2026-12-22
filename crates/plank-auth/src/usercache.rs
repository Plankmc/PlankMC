//! The per-server user-name cache (`usercache.json`).
//!
//! Vanilla remembers the last name of every player so a rename can be reported on the next
//! join. [`UserCacheFile`] reads the file once at startup (pruning expired entries), answers
//! [`UserCache::previous_name`] from memory, and persists [`UserCache::record`] calls on its own
//! thread with a temp-file + rename so a crash never leaves a half-written cache. Entries
//! expire one calendar month after they are written and a save keeps the most recently used
//! ones up to Paper's `settings.user-cache-size` (1000), like `CachedUserNameToIdResolver`.
//!
//! The file is advisory: a corrupt or unreadable cache logs and starts empty, and a failed
//! write only logs. This adapter never decides who may join and never records at login; the
//! application calls `record` after an accepted join.

use std::collections::HashMap;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use jiff::tz::TimeZone;
use plank_ports::UserCache;
use plank_types::GameProfile;
use serde::Deserialize;
use uuid::Uuid;

/// The cache file name, as in vanilla.
const FILE_NAME: &str = "usercache.json";
/// The temporary file used for the atomic replace; vanilla uses the same convention.
const TEMP_NAME: &str = "usercache.json.tmp";
/// The most entries a save writes when nothing else is configured: Paper's
/// `settings.user-cache-size` in `spigot.yml`.
const DEFAULT_USER_CACHE_SIZE: usize = 1_000;
/// How long [`Drop`] waits for the writer thread before detaching it.
const STOP_TIMEOUT: Duration = Duration::from_millis(500);
/// The writer thread name, visible in thread dumps.
const THREAD_NAME: &str = "plank-auth-usercache";

/// One remembered name and when it stops being trusted.
struct Entry {
    name: String,
    expires_on: i64,
    /// Vanilla's `lastAccess`: a save keeps the highest values up to the cache size.
    last_access: u64,
}

/// The name map, shared between the cache and its writer thread, and the counter that orders
/// its entries by use.
struct Names {
    entries: Mutex<HashMap<Uuid, Entry>>,
    operations: AtomicU64,
}

impl Names {
    fn new(entries: HashMap<Uuid, Entry>, operations: u64) -> Self {
        Self {
            entries: Mutex::new(entries),
            operations: AtomicU64::new(operations),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<Uuid, Entry>> {
        match self.entries.lock() {
            Ok(names) => names,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    /// The next `lastAccess` value (vanilla's `getNextOperation`).
    fn next_access(&self) -> u64 {
        self.operations.fetch_add(1, Ordering::Relaxed) + 1
    }
}

/// A name cache backed by a map, optionally persisted under the server directory.
pub struct UserCacheFile {
    names: Arc<Names>,
    writer: Option<Writer>,
}

impl UserCacheFile {
    /// Opens the cache in `dir`, loading and pruning `usercache.json`.
    ///
    /// A missing or corrupt file starts empty. The returned cache persists later `record` calls
    /// on its own thread.
    pub fn open(dir: &Path) -> Arc<dyn UserCache> {
        Self::open_handle(dir)
    }

    fn open_handle(dir: &Path) -> Arc<Self> {
        Self::open_with_size(dir, DEFAULT_USER_CACHE_SIZE)
    }

    #[cfg_attr(not(test), allow(dead_code, reason = "used by the user cache tests"))]
    fn open_with_size(dir: &Path, size: usize) -> Arc<Self> {
        let (entries, operations) = load(dir);
        let names = Arc::new(Names::new(entries, operations));
        let writer = Some(Writer::start(dir.to_path_buf(), Arc::clone(&names), size));
        Arc::new(Self { names, writer })
    }

    /// Creates an empty in-memory cache with no writer thread.
    pub fn in_memory() -> Arc<dyn UserCache> {
        Arc::new(Self {
            names: Arc::new(Names::new(HashMap::new(), 0)),
            writer: None,
        })
    }

    /// Waits until every recorded name has been written. Tests only.
    #[cfg(test)]
    fn flush(&self) {
        if let Some(writer) = &self.writer {
            writer.flush();
        }
    }

    /// Number of completed write attempts. Tests only.
    #[cfg(test)]
    fn writes(&self) -> u64 {
        self.writer.as_ref().map_or(0, Writer::writes)
    }

    /// Pauses the next write so a test can record during it. Tests only.
    #[cfg(test)]
    fn gate_next_write(
        &self,
    ) -> (
        std::sync::mpsc::Receiver<()>,
        std::sync::mpsc::Sender<()>,
        Arc<std::sync::atomic::AtomicBool>,
    ) {
        match &self.writer {
            Some(writer) => writer.gate_next_write(),
            None => panic!("an in-memory cache has no writer to gate"),
        }
    }
}

impl UserCache for UserCacheFile {
    fn previous_name(&self, uuid: Uuid) -> Option<String> {
        let mut names = self.names.lock();
        let access = self.names.next_access();
        let entry = names.get_mut(&uuid)?;
        entry.last_access = access;
        Some(entry.name.clone())
    }

    fn by_name(&self, name: &str) -> Option<GameProfile> {
        let wanted = name.to_lowercase();
        let now = unix_now();
        let mut names = self.names.lock();
        let access = self.names.next_access();
        let (uuid, entry) = names
            .iter_mut()
            .find(|(_, entry)| entry.expires_on >= now && entry.name.to_lowercase() == wanted)?;
        entry.last_access = access;
        Some(GameProfile {
            id: *uuid,
            name: entry.name.clone(),
            properties: Vec::new(),
        })
    }

    fn record(&self, name: &str, uuid: Uuid) {
        {
            let mut names = self.names.lock();
            let access = self.names.next_access();
            // Vanilla's `add` renews the expiry on every accepted join, even when the
            // name did not change, and saves.
            names.insert(
                uuid,
                Entry {
                    name: name.to_owned(),
                    expires_on: one_month_later_in(unix_now(), &TimeZone::system()),
                    last_access: access,
                },
            );
        }
        if let Some(writer) = &self.writer {
            writer.mark_dirty();
        }
    }
}

impl Drop for UserCacheFile {
    fn drop(&mut self) {
        if let Some(mut writer) = self.writer.take() {
            writer.stop();
        }
    }
}

/// The background writer: one thread, coalescing every `record` between two writes.
struct Writer {
    inner: Arc<WriterInner>,
    thread: Option<JoinHandle<()>>,
}

struct WriterInner {
    dir: PathBuf,
    names: Arc<Names>,
    /// The most entries a save writes (Paper's `settings.user-cache-size`).
    size: usize,
    state: Mutex<WriterState>,
    wake: Condvar,
    writes: AtomicU64,
    /// Test-only pause between the snapshot and the rename, so shutdown drain tests are
    /// deterministic.
    #[cfg(test)]
    gate: Mutex<Option<TestGate>>,
    /// Test-only flag set by [`Writer::stop`] so a test can wait until shutdown began.
    #[cfg(test)]
    stopping: Arc<std::sync::atomic::AtomicBool>,
}

#[cfg(test)]
struct TestGate {
    reached: std::sync::mpsc::Sender<()>,
    release: std::sync::mpsc::Receiver<()>,
}

#[derive(Default)]
struct WriterState {
    stop: bool,
    dirty: bool,
    writing: bool,
}

impl Writer {
    fn start(dir: PathBuf, names: Arc<Names>, size: usize) -> Self {
        let inner = Arc::new(WriterInner {
            dir,
            names,
            size,
            state: Mutex::new(WriterState::default()),
            wake: Condvar::new(),
            writes: AtomicU64::new(0),
            #[cfg(test)]
            gate: Mutex::new(None),
            #[cfg(test)]
            stopping: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        });
        let worker = Arc::clone(&inner);
        let spawned = thread::Builder::new()
            .name(THREAD_NAME.to_owned())
            .spawn(move || write_loop(&worker));
        let thread = if let Ok(thread) = spawned {
            Some(thread)
        } else {
            tracing::error!("could not start the user cache writer");
            None
        };
        Self { inner, thread }
    }

    fn mark_dirty(&self) {
        let mut state = self.lock();
        state.dirty = true;
        self.inner.wake.notify_all();
    }

    #[cfg_attr(not(test), allow(dead_code, reason = "used by the user cache tests"))]
    fn flush(&self) {
        let mut state = self.lock();
        while (state.dirty || state.writing) && !state.stop {
            state = match self.inner.wake.wait(state) {
                Ok(state) => state,
                Err(poisoned) => poisoned.into_inner(),
            };
        }
    }

    #[cfg_attr(not(test), allow(dead_code, reason = "used by the user cache tests"))]
    fn writes(&self) -> u64 {
        self.inner.writes.load(Ordering::Relaxed)
    }

    fn stop(&mut self) {
        {
            let mut state = self.lock();
            state.stop = true;
            #[cfg(test)]
            self.inner
                .stopping
                .store(true, std::sync::atomic::Ordering::SeqCst);
            self.inner.wake.notify_all();
        }
        if let Some(thread) = self.thread.take() {
            let deadline = Instant::now() + STOP_TIMEOUT;
            while !thread.is_finished() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(1));
            }
            if thread.is_finished() {
                let _ = thread.join();
            } else {
                tracing::warn!("the user cache writer did not stop in time");
            }
        }
    }

    #[cfg(test)]
    fn gate_next_write(
        &self,
    ) -> (
        std::sync::mpsc::Receiver<()>,
        std::sync::mpsc::Sender<()>,
        Arc<std::sync::atomic::AtomicBool>,
    ) {
        let (reached, at_write) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel();
        {
            let mut gate = match self.inner.gate.lock() {
                Ok(gate) => gate,
                Err(poisoned) => poisoned.into_inner(),
            };
            *gate = Some(TestGate {
                reached,
                release: released,
            });
        }
        (at_write, release, Arc::clone(&self.inner.stopping))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, WriterState> {
        match self.inner.state.lock() {
            Ok(state) => state,
            Err(poisoned) => poisoned.into_inner(),
        }
    }
}

fn write_loop(inner: &WriterInner) {
    loop {
        {
            let mut state = match inner.state.lock() {
                Ok(state) => state,
                Err(poisoned) => poisoned.into_inner(),
            };
            while !state.dirty && !state.stop {
                state = match inner.wake.wait(state) {
                    Ok(state) => state,
                    Err(poisoned) => poisoned.into_inner(),
                };
            }
            // Stop means "drain then exit": a record that was not written yet is flushed by
            // the snapshot below, and the check after the write repeats until nothing is
            // pending.
            if state.stop && !state.dirty {
                return;
            }
            state.dirty = false;
            state.writing = true;
        }

        let result = write_once(inner);
        inner.writes.fetch_add(1, Ordering::Relaxed);

        let stopping_done = {
            let mut state = match inner.state.lock() {
                Ok(state) => state,
                Err(poisoned) => poisoned.into_inner(),
            };
            state.writing = false;
            inner.wake.notify_all();
            state.stop && !state.dirty
        };
        if let Err(error) = result {
            tracing::warn!("could not write the user cache: {error}");
        }
        if stopping_done {
            return;
        }
    }
}

fn write_once(inner: &WriterInner) -> io::Result<()> {
    let bytes = {
        let names = inner.names.lock();
        serialize_names(&names, inner.size)?
    };
    #[cfg(test)]
    pause_before_write(inner);
    atomic_write(&inner.dir.join(FILE_NAME), &inner.dir, &bytes)
}

/// Test-only pause after the snapshot and before the rename.
#[cfg(test)]
fn pause_before_write(inner: &WriterInner) {
    let gate = {
        let mut gate = match inner.gate.lock() {
            Ok(gate) => gate,
            Err(poisoned) => poisoned.into_inner(),
        };
        gate.take()
    };
    if let Some(gate) = gate {
        let _ = gate.reached.send(());
        // Bounded so a detached worker can never stay parked forever.
        let _ = gate.release.recv_timeout(Duration::from_secs(2));
    }
}

/// Builds the JSON array vanilla reads: the `limit` most recently used entries, newest
/// first (ties broken by UUID so the file is deterministic).
fn serialize_names(names: &HashMap<Uuid, Entry>, limit: usize) -> io::Result<Vec<u8>> {
    let mut entries: Vec<(&Uuid, &Entry)> = names.iter().collect();
    entries.sort_by(|(uuid_a, a), (uuid_b, b)| {
        b.last_access
            .cmp(&a.last_access)
            .then_with(|| uuid_a.as_u128().cmp(&uuid_b.as_u128()))
    });
    entries.truncate(limit);
    let document: Vec<WrittenEntry<'_>> = entries
        .into_iter()
        .map(|(uuid, entry)| WrittenEntry {
            name: &entry.name,
            // Vanilla's `NameAndId.fromJson` uses `UUID.fromString`, which rejects the
            // undashed form and silently discards such entries; write the dashed spelling.
            uuid: uuid.to_string(),
            expires_on: format_timestamp(entry.expires_on),
        })
        .collect();
    serde_json::to_vec(&document).map_err(io::Error::other)
}

#[derive(serde::Serialize)]
struct WrittenEntry<'a> {
    name: &'a str,
    uuid: String,
    #[serde(rename = "expiresOn")]
    expires_on: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CacheEntry {
    name: Option<String>,
    uuid: Option<String>,
    expires_on: Option<String>,
}

/// Reads and prunes the cache; every failure is advisory and starts an empty map. The
/// operation counter continues from the file's size so the first entry in the file (which
/// vanilla loads last, after reversing) is the most recently used one.
fn load(dir: &Path) -> (HashMap<Uuid, Entry>, u64) {
    let body = match std::fs::read(dir.join(FILE_NAME)) {
        Ok(body) => body,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return (HashMap::new(), 0),
        Err(error) => {
            tracing::warn!("could not read the user cache: {error}");
            return (HashMap::new(), 0);
        }
    };
    let Ok(rows) = serde_json::from_slice::<Vec<CacheEntry>>(&body) else {
        tracing::warn!("ignoring a corrupt user cache");
        return (HashMap::new(), 0);
    };
    let now = unix_now();
    let mut names = HashMap::with_capacity(rows.len());
    let mut pruned = 0usize;
    let mut operations = 0u64;
    for row in rows.into_iter().rev() {
        let (Some(name), Some(uuid), Some(expires_on)) = (row.name, row.uuid, row.expires_on)
        else {
            continue;
        };
        let Ok(uuid) = Uuid::parse_str(&uuid) else {
            continue;
        };
        let Some(expires_on) = parse_timestamp(&expires_on) else {
            continue;
        };
        if expires_on < now {
            pruned += 1;
            continue;
        }
        operations += 1;
        names.insert(
            uuid,
            Entry {
                name,
                expires_on,
                last_access: operations,
            },
        );
    }
    if pruned > 0 {
        tracing::debug!(pruned, "pruned expired user cache entries");
    }
    (names, operations)
}

/// Replaces `target` with `bytes`: write a temporary file, then rename over the old one.
///
/// A failed write leaves the previous file untouched (the rename is the commit point).
fn atomic_write(target: &Path, dir: &Path, bytes: &[u8]) -> io::Result<()> {
    let temp = dir.join(TEMP_NAME);
    {
        let mut file = std::fs::File::create(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    if let Err(error) = std::fs::rename(&temp, target) {
        let _ = std::fs::remove_file(&temp);
        return Err(error);
    }
    Ok(())
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX)
        })
}

/// One calendar month after `unix` in `zone`, as Java's `Calendar.add(Calendar.MONTH, 1)`:
/// the day is clamped to the target month's length (Jan 31 -> Feb 28/29) and the wall-clock
/// time is kept across a DST change. A timestamp jiff cannot represent is returned unchanged.
fn one_month_later_in(unix: i64, zone: &TimeZone) -> i64 {
    let Ok(timestamp) = jiff::Timestamp::from_second(unix) else {
        return unix;
    };
    let zoned = timestamp.to_zoned(zone.clone());
    zoned
        .checked_add(jiff::Span::new().months(1))
        .map_or(unix, |later| later.timestamp().as_second())
}

/// Formats a timestamp as vanilla's `yyyy-MM-dd HH:mm:ss +0000`.
fn format_timestamp(unix: i64) -> String {
    let days = unix.div_euclid(86_400);
    let seconds = unix.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02} +0000",
        seconds / 3_600,
        seconds % 3_600 / 60,
        seconds % 60
    )
}

/// Parses vanilla's timestamp, tolerating an ISO `T`/`Z` spelling and `+HH:MM` offsets.
fn parse_timestamp(text: &str) -> Option<i64> {
    let text = text.trim();
    let text = text.strip_suffix('Z').unwrap_or(text);
    let normalized = text.replace('T', " ");
    let mut parts = normalized.split_whitespace();
    let date = parts.next()?;
    let time = parts.next()?;
    let offset = parts.next();
    if parts.next().is_some() {
        return None;
    }

    let mut date = date.split('-');
    let year: i64 = date.next()?.parse().ok()?;
    let month: u32 = date.next()?.parse().ok()?;
    let day: u32 = date.next()?.parse().ok()?;
    if date.next().is_some() {
        return None;
    }
    // Bound the year before the civil-day arithmetic; a corrupt row such as
    // `999999999999-01-01` would otherwise overflow `days * 86_400`.
    if !(1..=9999).contains(&year) {
        return None;
    }

    let time = time.split('.').next()?;
    let mut time = time.split(':');
    let hour: i64 = time.next()?.parse().ok()?;
    let minute: i64 = time.next()?.parse().ok()?;
    let second: i64 = time.next()?.parse().ok()?;
    if time.next().is_some() {
        return None;
    }
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 {
        return None;
    }
    if second > 60 {
        return None;
    }

    let offset = match offset {
        None => 0,
        Some(offset) => parse_offset(offset)?,
    };
    // The year bound already keeps this far from `i64` limits; `checked_*` makes a future
    // loosening of the bounds fail closed instead of panicking.
    let seconds = days_from_civil(year, month, day)
        .checked_mul(86_400)?
        .checked_add(hour * 3_600)?
        .checked_add(minute * 60)?
        .checked_add(second)?
        .checked_sub(offset)?;
    Some(seconds)
}

fn parse_offset(text: &str) -> Option<i64> {
    let sign = match text.as_bytes().first()? {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    let digits = text[1..].replace(':', "");
    if digits.len() != 4 || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let hours: i64 = digits[..2].parse().ok()?;
    let minutes: i64 = digits[2..].parse().ok()?;
    if hours > 23 || minutes > 59 {
        return None;
    }
    Some(sign * (hours * 3_600 + minutes * 60))
}

/// Days since 1970-01-01 for a civil date (Howard Hinnant's algorithm).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let shifted_month = if month > 2 {
        i64::from(month - 3)
    } else {
        i64::from(month + 9)
    };
    let day_of_year = (153 * shifted_month + 2) / 5 + i64::from(day) - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// The inverse of [`days_from_civil`].
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let shifted = days + 719_468;
    let era = if shifted >= 0 {
        shifted
    } else {
        shifted - 146_096
    } / 146_097;
    let day_of_era = shifted - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = if month <= 2 { year + 1 } else { year };
    (
        year,
        u32::try_from(month).unwrap_or(1),
        u32::try_from(day).unwrap_or(1),
    )
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            let unique = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("system clock after the epoch")
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "plank-usercache-{label}-{}-{unique}",
                std::process::id()
            ));
            std::fs::create_dir_all(&path).expect("create test directory");
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn now() -> i64 {
        i64::try_from(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("system clock after the epoch")
                .as_secs(),
        )
        .expect("unix seconds fit in i64")
    }

    fn write_cache(dir: &Path, body: &str) {
        std::fs::write(dir.join(FILE_NAME), body).expect("write test cache");
    }

    #[test]
    fn records_and_returns_the_last_known_name() {
        let cache = UserCacheFile::in_memory();
        let uuid = Uuid::from_u128(7);
        assert_eq!(cache.previous_name(uuid), None);

        cache.record("Alex", uuid);
        assert_eq!(cache.previous_name(uuid), Some("Alex".to_owned()));

        cache.record("Alexandra", uuid);
        assert_eq!(cache.previous_name(uuid), Some("Alexandra".to_owned()));
        assert_eq!(cache.previous_name(Uuid::from_u128(8)), None);
    }

    #[test]
    fn a_corrupt_or_unreadable_file_starts_empty() {
        let dir = TempDir::new("corrupt");
        write_cache(dir.path(), "not a json array");
        let cache = UserCacheFile::open_handle(dir.path());
        assert_eq!(cache.previous_name(Uuid::from_u128(7)), None);

        cache.record("Alex", Uuid::from_u128(7));
        cache.flush();
        assert_eq!(
            cache.previous_name(Uuid::from_u128(7)),
            Some("Alex".to_owned())
        );

        // A directory in place of the file is unreadable, not fatal.
        let unreadable = TempDir::new("unreadable");
        std::fs::create_dir_all(unreadable.path().join(FILE_NAME)).expect("create directory");
        let cache = UserCacheFile::open_handle(unreadable.path());
        assert_eq!(cache.previous_name(Uuid::from_u128(8)), None);
    }

    #[test]
    fn loads_prunes_expired_entries_and_skips_malformed_rows() {
        let dir = TempDir::new("prune");
        let past = now() - 60;
        let future = now() + 3_600;
        write_cache(
            dir.path(),
            &format!(
                r#"[
                    {{"name":"Expired","uuid":"00000000000000000000000000000007",
                      "expiresOn":"{}"}},
                    {{"name":"Current","uuid":"00000000000000000000000000000008",
                      "expiresOn":"{}"}},
                    {{"name":"NoExpiry","uuid":"00000000000000000000000000000009"}},
                    {{"name":"BadUuid","uuid":"nope","expiresOn":"{}"}},
                    {{"name":"BadDate","uuid":"0000000000000000000000000000000a",
                      "expiresOn":"yesterday"}}
                ]"#,
                format_timestamp(past),
                format_timestamp(future),
                format_timestamp(future)
            ),
        );
        let cache = UserCacheFile::open_handle(dir.path());
        assert_eq!(cache.previous_name(Uuid::from_u128(7)), None);
        assert_eq!(
            cache.previous_name(Uuid::from_u128(8)),
            Some("Current".to_owned())
        );
        assert_eq!(cache.previous_name(Uuid::from_u128(9)), None);
        assert_eq!(cache.previous_name(Uuid::from_u128(10)), None);
    }

    /// Vanilla's `add` renews the expiry on every accepted join and saves (Paper saves it
    /// asynchronously), even when the name did not change: the entry stays trusted.
    #[test]
    fn recording_a_known_name_renews_the_expiry_and_saves() {
        let dir = TempDir::new("renew");
        let uuid = Uuid::from_u128(8);
        let soon = now() + 3_600;
        write_cache(
            dir.path(),
            &format!(
                r#"[{{"name":"Alex","uuid":"{}","expiresOn":"{}"}}]"#,
                uuid.as_simple(),
                format_timestamp(soon)
            ),
        );
        let cache = UserCacheFile::open_handle(dir.path());
        assert_eq!(cache.writes(), 0);

        cache.record("Alex", uuid);
        cache.flush();
        assert_eq!(cache.writes(), 1, "a join must save the renewed entry");
        let expires = saved_entries(dir.path())[0]["expiresOn"]
            .as_str()
            .and_then(parse_timestamp)
            .expect("a written expiry");
        assert!(
            expires > soon,
            "the expiry must be renewed: {expires} <= {soon}"
        );
        assert!(
            expires > now() + 28 * 86_400,
            "the renewed expiry is about a month away: {expires}"
        );

        cache.record("Alexandra", uuid);
        cache.flush();
        assert_eq!(cache.writes(), 2, "a changed name is saved too");
    }

    #[test]
    fn a_recorded_name_survives_a_restart() {
        let dir = TempDir::new("restart");
        let uuid = Uuid::from_u128(8);
        {
            let cache = UserCacheFile::open_handle(dir.path());
            cache.record("Alex", uuid);
            cache.flush();
        }

        let body = std::fs::read_to_string(dir.path().join(FILE_NAME)).expect("read cache");
        let document: serde_json::Value = serde_json::from_str(&body).expect("cache is JSON");
        let entries = document.as_array().expect("cache is an array");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["name"], "Alex");
        assert_eq!(
            entries[0]["uuid"],
            Uuid::from_u128(8).to_string(),
            "vanilla only reads the dashed uuid form"
        );
        let expires = entries[0]["expiresOn"].as_str().expect("expiresOn string");
        assert!(
            parse_timestamp(expires).expect("parse written expiry") > now(),
            "a written entry must not be expired: {expires}"
        );

        let reopened = UserCacheFile::open_handle(dir.path());
        assert_eq!(reopened.previous_name(uuid), Some("Alex".to_owned()));
    }

    #[test]
    fn loads_vanilla_dashed_uuids_as_well_as_legacy_undashed_ones() {
        let dir = TempDir::new("uuid-spelling");
        let future = format_timestamp(now() + 3_600);
        write_cache(
            dir.path(),
            &format!(
                r#"[
                    {{"name":"Dashed","uuid":"00000000-0000-0000-0000-000000000007",
                      "expiresOn":"{future}"}},
                    {{"name":"Undashed","uuid":"00000000000000000000000000000008",
                      "expiresOn":"{future}"}}
                ]"#
            ),
        );
        let cache = UserCacheFile::open_handle(dir.path());
        assert_eq!(
            cache.previous_name(Uuid::from_u128(7)),
            Some("Dashed".to_owned())
        );
        assert_eq!(
            cache.previous_name(Uuid::from_u128(8)),
            Some("Undashed".to_owned())
        );
    }

    #[test]
    fn dropping_the_cache_drains_a_record_that_waited_for_the_writer() {
        let dir = TempDir::new("drain");
        let cache = UserCacheFile::open_handle(dir.path());
        let (at_write, release, stopping) = cache.gate_next_write();
        let first = Uuid::from_u128(7);
        let pending = Uuid::from_u128(8);

        cache.record("Alex", first);
        at_write
            .recv_timeout(Duration::from_secs(2))
            .expect("the writer reached the paused write");
        // The snapshot of the in-flight write is already taken; this record is still pending.
        cache.record("Bob", pending);

        let dropper = std::thread::spawn(move || drop(cache));
        let deadline = Instant::now() + Duration::from_secs(2);
        while !stopping.load(Ordering::SeqCst) {
            assert!(
                Instant::now() < deadline,
                "the writer never saw the stop request"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        release.send(()).expect("release the paused write");
        dropper.join().expect("drop returns");

        let reopened = UserCacheFile::open_handle(dir.path());
        assert_eq!(reopened.previous_name(first), Some("Alex".to_owned()));
        assert_eq!(
            reopened.previous_name(pending),
            Some("Bob".to_owned()),
            "a record pending at Drop must be flushed before the writer exits"
        );
    }

    #[test]
    fn dropping_a_cache_whose_writer_is_stuck_returns_within_the_bound() {
        let dir = TempDir::new("stuck");
        let cache = UserCacheFile::open_handle(dir.path());
        let (at_write, release, _stopping) = cache.gate_next_write();
        cache.record("Alex", Uuid::from_u128(7));
        at_write
            .recv_timeout(Duration::from_secs(2))
            .expect("the writer reached the paused write");

        let started = Instant::now();
        drop(cache);
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "Drop waited indefinitely for a stuck writer"
        );
        // Let the detached worker finish instead of leaving it parked.
        drop(release);
    }

    #[test]
    fn a_failed_atomic_write_keeps_the_previous_file() {
        let dir = TempDir::new("atomic");
        let target = dir.path().join(FILE_NAME);
        std::fs::write(&target, b"old cache").expect("write old cache");
        // A directory where the temporary file belongs makes the write fail on every platform.
        std::fs::create_dir_all(dir.path().join(TEMP_NAME)).expect("create blocking directory");

        assert!(atomic_write(&target, dir.path(), b"new cache").is_err());
        assert_eq!(
            std::fs::read(&target).expect("old cache still readable"),
            b"old cache"
        );
    }

    #[test]
    fn timestamps_round_trip_and_accept_vanilla_offsets() {
        for seconds in [0, 1_700_000_000, now()] {
            let text = format_timestamp(seconds);
            assert_eq!(parse_timestamp(&text), Some(seconds), "text {text}");
        }
        assert_eq!(
            parse_timestamp("2024-01-02 03:04:05 +0200"),
            Some(1_704_157_445)
        );
        assert_eq!(parse_timestamp("2024-01-02T03:04:05Z"), Some(1_704_164_645));
        assert_eq!(parse_timestamp("2024-13-02 03:04:05 +0000"), None);
        assert_eq!(parse_timestamp("not a date"), None);
        for corrupt in [
            "999999999999-01-01 00:00:00 +0000",
            "9223372036854775807-12-31 23:59:59 +0000",
            "10000-01-01 00:00:00 +0000",
            "0000-01-01 00:00:00 +0000",
        ] {
            assert_eq!(
                parse_timestamp(corrupt),
                None,
                "a corrupt extreme year must not overflow: {corrupt}"
            );
        }
        assert!(
            parse_timestamp("9999-12-31 23:59:59 +0000").is_some(),
            "the last supported year must still parse"
        );
    }

    #[test]
    fn writing_to_a_missing_directory_is_not_fatal() {
        let dir = TempDir::new("missing");
        let missing = dir.path().join("does-not-exist");
        let cache = UserCacheFile::open_handle(&missing);
        cache.record("Alex", Uuid::from_u128(7));
        cache.flush();
        assert_eq!(
            cache.previous_name(Uuid::from_u128(7)),
            Some("Alex".to_owned())
        );
        assert!(!missing.join(FILE_NAME).exists());
    }

    #[test]
    fn by_name_matches_ignoring_case_and_skips_expired_entries() {
        let dir = TempDir::new("by-name");
        let past = format_timestamp(now() - 60);
        let future = format_timestamp(now() + 3_600);
        write_cache(
            dir.path(),
            &format!(
                r#"[
                    {{"name":"Expired","uuid":"00000000-0000-0000-0000-000000000007",
                      "expiresOn":"{past}"}},
                    {{"name":"Steve","uuid":"00000000-0000-0000-0000-000000000008",
                      "expiresOn":"{future}"}}
                ]"#
            ),
        );
        let cache = UserCacheFile::open_handle(dir.path());
        assert_eq!(cache.by_name("expired"), None);
        assert_eq!(
            cache.by_name("sTeVe"),
            Some(GameProfile {
                id: Uuid::from_u128(8),
                name: "Steve".to_owned(),
                properties: Vec::new(),
            })
        );
        assert_eq!(cache.by_name("nobody"), None);
    }

    #[test]
    fn open_around_an_in_memory_cache_has_no_thread() {
        let cache = UserCacheFile::in_memory();
        cache.record("Alex", Uuid::from_u128(7));
        assert_eq!(
            cache.previous_name(Uuid::from_u128(7)),
            Some("Alex".to_owned())
        );
    }

    /// The saved cache as JSON objects, in file order.
    fn saved_entries(dir: &Path) -> Vec<serde_json::Value> {
        let body = std::fs::read(dir.join(FILE_NAME)).expect("read saved cache");
        serde_json::from_slice(&body).expect("the cache is a JSON array")
    }

    fn saved_uuids(dir: &Path) -> Vec<String> {
        saved_entries(dir)
            .iter()
            .map(|entry| entry["uuid"].as_str().expect("uuid string").to_owned())
            .collect()
    }

    /// Java's `Calendar.add(MONTH, 1)` is a calendar month, not 30 days: the day is clamped
    /// to the target month's length (Jan 31 -> Feb 28/29) and the time of day is kept.
    #[test]
    fn an_entry_expires_one_calendar_month_later() {
        let zone = jiff::tz::TimeZone::UTC;
        let noon = 12 * 3_600;
        for ((year, month, day), (end_year, end_month, end_day)) in [
            ((2024, 1, 31), (2024, 2, 29)),
            ((2023, 1, 31), (2023, 2, 28)),
            ((2024, 2, 29), (2024, 3, 29)),
            ((2024, 12, 31), (2025, 1, 31)),
            ((2024, 3, 15), (2024, 4, 15)),
        ] {
            let start = days_from_civil(year, month, day) * 86_400 + noon;
            assert_eq!(
                one_month_later_in(start, &zone),
                days_from_civil(end_year, end_month, end_day) * 86_400 + noon,
                "{year}-{month}-{day}"
            );
        }
    }

    /// Paper saves the most recently used entries up to `settings.user-cache-size`
    /// (default 1000), not every entry ever seen.
    #[test]
    fn the_saved_cache_keeps_the_most_recent_entries_up_to_the_cap() {
        let dir = TempDir::new("cap");
        let cache = UserCacheFile::open_with_size(dir.path(), 3);
        for i in 0..5u128 {
            cache.record(&format!("Name{i}"), Uuid::from_u128(i));
        }
        cache.flush();

        let saved = saved_uuids(dir.path());
        assert_eq!(saved.len(), 3);
        for i in 0..2u128 {
            assert!(
                !saved.contains(&Uuid::from_u128(i).to_string()),
                "the oldest entries are the ones dropped (entry {i} survived)"
            );
        }
        assert!(saved.contains(&Uuid::from_u128(4).to_string()));
    }

    /// The cap keeps the most recently *used* entries: a read makes an old entry recent.
    #[test]
    fn the_saved_cache_keeps_the_most_recently_used_entries() {
        let dir = TempDir::new("mru");
        let cache = UserCacheFile::open_with_size(dir.path(), 3);
        for i in 0..3u128 {
            cache.record(&format!("Name{i}"), Uuid::from_u128(i));
        }
        cache.flush();

        assert_eq!(
            cache.previous_name(Uuid::from_u128(0)),
            Some("Name0".to_owned())
        );
        cache.record("Newest", Uuid::from_u128(3));
        cache.flush();

        let saved = saved_uuids(dir.path());
        assert_eq!(saved.len(), 3);
        let has = |i: u128| saved.contains(&Uuid::from_u128(i).to_string());
        assert!(has(0), "the entry read last must be kept");
        assert!(has(3), "the entry recorded last must be kept");
        assert!(!has(1), "the least recently used entry must be dropped");
    }
}
