//! The runtime copy of Mojang's official server jar.
//!
//! Plank may not redistribute Mojang's creative content, so the English translations and the
//! structure templates are read from the official server jar at runtime, like Paper does. The
//! jar is cached next to the server (`cache/mojang_<version>.jar`), downloaded once from
//! Mojang's launcher manifest and verified against the SHA-1 pinned for the release in
//! [`crate::version`]. A host without network can run when a verified jar is already in the
//! cache (the operator copies it there); otherwise startup fails with the expected checksum and
//! the path it belongs at. The jar download has no limit on its length, only on a connection
//! that stops making progress (see [`Limits`]).
//!
//! The downloaded file is the *bundler* jar: the real server jar, which holds the data pack and
//! the assets, is nested at `META-INF/versions/<version>/server-<version>.jar`. It is extracted
//! next to the outer jar (`cache/mojang_<version>.server.jar`); everything else reads entries
//! from it with a zip reader (no Java).
//!
//! Every time the cache is opened the inner jar, the one that is read, is checked against its
//! own pinned SHA-1. When it is right, the outer jar is neither hashed nor needed. When it is
//! missing or wrong (edited, cut, from another build), the outer jar is verified (and, with
//! [`Assets::ensure`], downloaded again if it is missing or wrong), the inner jar is extracted
//! again and renamed over the old file. A jar that still cannot be made right stops the start.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail, ensure};
use sha1::{Digest, Sha1};
use tracing::{info, warn};

use crate::version::GameVersion;

/// The Mojang launcher version manifest (metadata, not game content).
const MANIFEST_URL: &str = "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json";

/// Largest response body accepted: the server jar is about 60 MB.
const MAX_DOWNLOAD_BYTES: u64 = 256 * 1024 * 1024;

/// How often a long download says how far it is.
const PROGRESS_EVERY: Duration = Duration::from_secs(5);

/// The time limits of the requests. None of them bounds how long the jar download takes,
/// which depends on the owner's line. Each one applies again after a redirect.
#[derive(Debug, Clone, Copy)]
struct Limits {
    /// Looking up the host name, and then connecting to it, the TLS handshake included.
    connect: Duration,
    /// Sending the request, and then waiting for the whole response header.
    response: Duration,
    /// One read or write on the connection that moves no data.
    stall: Duration,
    /// Each of the two small JSON requests from start to end, redirects included.
    metadata: Duration,
}

const LIMITS: Limits = Limits {
    connect: Duration::from_secs(30),
    response: Duration::from_secs(30),
    stall: Duration::from_secs(30),
    metadata: Duration::from_secs(30),
};

/// A download the caller stopped through its cancel flag; see [`cancelled`].
#[derive(Debug)]
struct Cancelled;

impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the download of the server jar was cancelled")
    }
}

impl std::error::Error for Cancelled {}

/// Whether `error` is [`Assets::ensure_cancellable`] giving up because its cancel flag was set.
pub fn cancelled(error: &anyhow::Error) -> bool {
    error.downcast_ref::<Cancelled>().is_some()
}

fn check_cancelled(cancel: &AtomicBool) -> Result<()> {
    ensure!(!cancel.load(Ordering::SeqCst), Cancelled);
    Ok(())
}

/// A verified official server jar for one release.
#[derive(Debug, Clone)]
pub struct Assets {
    version: &'static GameVersion,
    /// The downloaded bundler jar (`cache/mojang_<version>.jar`).
    outer: PathBuf,
    /// The real server jar extracted from it (`cache/mojang_<version>.server.jar`).
    inner: PathBuf,
}

impl Assets {
    /// Makes sure the server jar of `version` is present in `cache_dir` with the pinned
    /// SHA-1, downloading the official jar when it is needed for that, and returns the assets.
    ///
    /// An inner jar already in the cache with its pinned SHA-1 is used without any network
    /// access, and so is a verified outer jar that only has to be extracted.
    pub fn ensure(version: &'static GameVersion, cache_dir: &Path) -> Result<Self> {
        Self::ensure_cancellable(version, cache_dir, &AtomicBool::new(false))
    }

    /// [`Self::ensure`] whose download stops when `cancel` is set: between two requests or
    /// two reads of the body, so a waiting request or read ends first (by its own limit at
    /// the latest). Nothing is then left in the cache and the error is [`cancelled`].
    pub fn ensure_cancellable(
        version: &'static GameVersion,
        cache_dir: &Path,
        cancel: &AtomicBool,
    ) -> Result<Self> {
        Self::ensure_with(version, cache_dir, |version, dest| {
            download(version, dest, cancel)
        })
    }

    /// [`Self::ensure`] with the network fetch injected, so tests can fetch without one.
    fn ensure_with(
        version: &'static GameVersion,
        cache_dir: &Path,
        fetch: impl Fn(&GameVersion, &Path) -> Result<()>,
    ) -> Result<Self> {
        fs::create_dir_all(cache_dir)
            .with_context(|| format!("creating {}", cache_dir.display()))?;
        Self::open(version, cache_dir, |outer| {
            ensure_outer(version, outer, fetch).with_context(|| {
                format!(
                    "the official Minecraft {} server jar is not in {} (expected SHA-1 {}). \
                     Put a copy of it there as {} or allow network access. Starting the server \
                     again is safe: only a complete jar with that checksum is kept",
                    version.id,
                    cache_dir.display(),
                    version.server_sha1,
                    outer.display()
                )
            })
        })
    }

    /// Opens the cache without any network access: the right inner jar, or a verified outer
    /// jar to extract it from, must already be there.
    pub fn cached(version: &'static GameVersion, cache_dir: &Path) -> Result<Self> {
        Self::open(version, cache_dir, |outer| {
            ensure!(
                file_has_sha1(outer, version.server_sha1),
                "no verified Minecraft {} server jar in {}: expected SHA-1 {} at {}",
                version.id,
                cache_dir.display(),
                version.server_sha1,
                outer.display()
            );
            Ok(())
        })
    }

    /// Checks the inner jar and replaces it when it is missing or wrong, after `verify_outer`
    /// has made sure of the outer jar it comes from.
    fn open(
        version: &'static GameVersion,
        cache_dir: &Path,
        verify_outer: impl FnOnce(&Path) -> Result<()>,
    ) -> Result<Self> {
        let assets = Self {
            version,
            outer: cache_dir.join(format!("mojang_{}.jar", version.id)),
            inner: cache_dir.join(format!("mojang_{}.server.jar", version.id)),
        };
        // Only a regular file is opened: reading a pipe or a device might never end.
        let found = match fs::metadata(&assets.inner) {
            Ok(metadata) if !metadata.is_file() => "is not a regular file".to_owned(),
            Ok(_) => match sha1_file(&assets.inner) {
                Ok(sha1) if sha1 == version.inner_sha1 => return Ok(assets),
                Ok(sha1) => format!("has SHA-1 {sha1}"),
                Err(error) => format!("cannot be read ({error:#})"),
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => "is missing".to_owned(),
            Err(error) => format!("cannot be read ({error})"),
        };
        let present = fs::symlink_metadata(&assets.inner).is_ok();
        verify_outer(&assets.outer)
            .and_then(|()| assets.extract_inner())
            .with_context(|| {
                format!(
                    "the server jar {} {found}, expected SHA-1 {}, and it cannot be replaced",
                    assets.inner.display(),
                    version.inner_sha1
                )
            })?;
        if present {
            warn!(
                "Replaced {}: it {found}, expected SHA-1 {}",
                assets.inner.display(),
                version.inner_sha1
            );
        }
        Ok(assets)
    }

    /// The release these assets belong to.
    pub fn version(&self) -> &'static GameVersion {
        self.version
    }

    /// The downloaded bundler jar.
    pub fn outer_jar(&self) -> &Path {
        &self.outer
    }

    /// The real server jar (the data pack and assets).
    pub fn server_jar(&self) -> &Path {
        &self.inner
    }

    /// Extracts the nested server jar from the verified outer jar over the cached one, and
    /// accepts what is then in its place only by its own hash: another process may have
    /// replaced it first, or have disturbed this one's write.
    fn extract_inner(&self) -> Result<()> {
        let written = self.write_inner();
        if file_has_sha1(&self.inner, self.version.inner_sha1) {
            return Ok(());
        }
        written?;
        bail!(
            "{} does not have SHA-1 {} after it was written",
            self.inner.display(),
            self.version.inner_sha1
        )
    }

    /// Writes the nested server jar over the cached one. The entry is hashed while it is
    /// written to the temporary file, and only bytes with the pinned SHA-1 are renamed into
    /// place.
    fn write_inner(&self) -> Result<()> {
        let file = fs::File::open(&self.outer)
            .with_context(|| format!("opening {}", self.outer.display()))?;
        let mut archive = zip::ZipArchive::new(file)
            .with_context(|| format!("reading {}", self.outer.display()))?;
        let mut entry = archive.by_name(self.version.inner_jar).with_context(|| {
            format!(
                "{} is not in {}: not a Minecraft {} server jar?",
                self.version.inner_jar,
                self.outer.display(),
                self.version.id
            )
        })?;
        write_atomic_with(&self.inner, |file| {
            let actual = copy_hashing(&mut entry, file)?;
            ensure!(
                actual == self.version.inner_sha1,
                "{} in {} has SHA-1 {actual}, expected {}",
                self.version.inner_jar,
                self.outer.display(),
                self.version.inner_sha1
            );
            Ok(())
        })
    }

    /// The English translations of the client asset file (`assets/minecraft/lang/en_us.json`),
    /// every key with its text.
    pub fn translations(&self) -> Result<serde_json::Map<String, serde_json::Value>> {
        let bytes = self
            .entry(crate::lang::JAR_ENTRY)?
            .with_context(|| format!("{} is not in the server jar", crate::lang::JAR_ENTRY))?;
        let value: serde_json::Value =
            serde_json::from_slice(&bytes).context("parsing en_us.json")?;
        match value {
            serde_json::Value::Object(map) => Ok(map),
            _ => bail!("en_us.json is not a JSON object"),
        }
    }

    /// One entry of the inner server jar, or `None` when it does not exist.
    pub fn entry(&self, name: &str) -> Result<Option<Vec<u8>>> {
        let file = fs::File::open(&self.inner)
            .with_context(|| format!("opening {}", self.inner.display()))?;
        let mut archive = zip::ZipArchive::new(file)
            .with_context(|| format!("reading {}", self.inner.display()))?;
        match archive.by_name(name) {
            Ok(mut entry) => {
                let mut bytes =
                    Vec::with_capacity(usize::try_from(entry.size()).unwrap_or_default());
                entry.read_to_end(&mut bytes)?;
                Ok(Some(bytes))
            }
            Err(zip::result::ZipError::FileNotFound) => Ok(None),
            Err(error) => Err(error).with_context(|| format!("reading {name}")),
        }
    }
}

/// Whether `path` exists and hashes to `sha1` (lowercase hex).
fn file_has_sha1(path: &Path, sha1: &str) -> bool {
    path.is_file() && sha1_file(path).is_ok_and(|actual| actual == sha1)
}

/// Lowercase hex SHA-1 of a file.
pub fn sha1_file(path: &Path) -> Result<String> {
    let mut file = fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
    copy_hashing(&mut file, &mut std::io::sink())
}

/// Copies `from` into `to` through a small fixed buffer and returns the lowercase hex SHA-1
/// of the bytes.
fn copy_hashing(from: &mut impl Read, to: &mut impl Write) -> Result<String> {
    let mut hasher = Sha1::new();
    let mut buffer = vec![0u8; 1 << 16];
    loop {
        let read = from.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        to.write_all(&buffer[..read])?;
    }
    Ok(hex_of(&hasher.finalize()))
}

/// Lowercase hex of a digest.
fn hex_of(digest: &[u8]) -> String {
    let mut hex = String::with_capacity(40);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

/// Serialises fetches of the official jar inside one process: a second caller waits for the
/// first download and then finds the verified jar instead of downloading it again. Fetches are
/// rare (once per release and process), so one lock for all of them is enough; separate
/// processes stay coordinated by the atomic rename in [`write_atomic`].
static FETCH_LOCK: Mutex<()> = Mutex::new(());

/// Makes sure `outer` holds a verified jar, fetching it with `fetch` when it does not.
fn ensure_outer(
    version: &GameVersion,
    outer: &Path,
    fetch: impl Fn(&GameVersion, &Path) -> Result<()>,
) -> Result<()> {
    if file_has_sha1(outer, version.server_sha1) {
        return Ok(());
    }
    let _guard = FETCH_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // Another thread may have fetched it while this one waited for the lock.
    if !file_has_sha1(outer, version.server_sha1) {
        fetch(version, outer)?;
    }
    Ok(())
}

/// Where a download goes and how: tests serve the manifest themselves, shorten the limits
/// and take no proxy from the environment.
struct Source<'a> {
    manifest_url: &'a str,
    limits: Limits,
    proxy: Option<ureq::Proxy>,
}

/// Downloads and verifies the server jar into `dest`.
fn download(version: &GameVersion, dest: &Path, cancel: &AtomicBool) -> Result<()> {
    let official = Source {
        manifest_url: MANIFEST_URL,
        limits: LIMITS,
        proxy: ureq::Proxy::try_from_env(),
    };
    download_from(version, dest, official, cancel)
}

/// [`download`] from `source`. Whatever fails once `cancel` is set counts as cancelled.
fn download_from(
    version: &GameVersion,
    dest: &Path,
    source: Source<'_>,
    cancel: &AtomicBool,
) -> Result<()> {
    fetch_from(version, dest, source, cancel).map_err(|error| {
        if cancel.load(Ordering::SeqCst) {
            Cancelled.into()
        } else {
            error
        }
    })
}

/// The requests of one download.
fn fetch_from(
    version: &GameVersion,
    dest: &Path,
    source: Source<'_>,
    cancel: &AtomicBool,
) -> Result<()> {
    let limits = source.limits;
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .proxy(source.proxy)
        .timeout_resolve(Some(limits.connect))
        .timeout_connect(Some(limits.connect))
        .timeout_send_request(Some(limits.response))
        .timeout_recv_response(Some(limits.response))
        .timeout_per_read(Some(limits.stall))
        .timeout_per_write(Some(limits.stall))
        .http_status_as_error(false)
        .build()
        .into();
    check_cancelled(cancel)?;
    let manifest: serde_json::Value =
        serde_json::from_slice(&get_json(&agent, source.manifest_url, limits.metadata)?)
            .context("parsing the Mojang version manifest")?;
    let entry = manifest["versions"]
        .as_array()
        .context("the Mojang manifest has no versions")?
        .iter()
        .find(|entry| entry["id"] == version.id)
        .with_context(|| format!("Minecraft {} is not in the Mojang manifest", version.id))?;
    let meta_url = entry["url"].as_str().context("version metadata url")?;
    check_cancelled(cancel)?;
    let meta: serde_json::Value =
        serde_json::from_slice(&get_json(&agent, meta_url, limits.metadata)?)
            .context("parsing the Mojang version metadata")?;
    let server = &meta["downloads"]["server"];
    let url = server["url"]
        .as_str()
        .with_context(|| format!("Minecraft {} has no server download", version.id))?;
    let sha1 = server["sha1"].as_str().context("server download sha1")?;
    ensure!(
        sha1 == version.server_sha1,
        "Mojang's server jar for Minecraft {} has SHA-1 {sha1}, but plank-mojang pins {}; \
         update GAME_VERSIONS",
        version.id,
        version.server_sha1
    );
    check_cancelled(cancel)?;
    info!(
        "Downloading the official Minecraft {} server jar from {url} into {}",
        version.id,
        dest.display()
    );
    let bytes = get_jar(&agent, url, cancel)?;
    let actual = sha1_hex(&bytes);
    ensure!(
        actual == sha1,
        "downloaded server jar checksum mismatch: expected {sha1}, got {actual}"
    );
    match write_atomic(dest, &bytes) {
        Ok(()) => Ok(()),
        // Another process downloaded it at the same time and won the rename.
        Err(error) if file_has_sha1(dest, sha1) => {
            tracing::debug!("another process cached {} first: {error:#}", dest.display());
            Ok(())
        }
        Err(error) => Err(error),
    }
}

/// The response to a GET, its status checked. `total` bounds the whole request, its body
/// included.
fn request(
    agent: &ureq::Agent,
    url: &str,
    total: Option<Duration>,
) -> Result<ureq::http::Response<ureq::Body>> {
    let response = agent
        .get(url)
        .config()
        .timeout_global(total)
        .build()
        .call()
        .with_context(|| format!("requesting {url}"))?;
    let status = response.status().as_u16();
    ensure!(status == 200, "requesting {url} returned HTTP {status}");
    Ok(response)
}

/// One of the small JSON documents, within `total`.
fn get_json(agent: &ureq::Agent, url: &str, total: Duration) -> Result<Vec<u8>> {
    request(agent, url, Some(total))?
        .body_mut()
        .with_config()
        .limit(16 * 1024 * 1024)
        .read_to_vec()
        .with_context(|| format!("reading the response from {url}"))
}

/// The jar: as long as it keeps coming, with a line now and then about how far it is.
fn get_jar(agent: &ureq::Agent, url: &str, cancel: &AtomicBool) -> Result<Vec<u8>> {
    let mut response = request(agent, url, None)?;
    let mut progress = Progress::new(response.body().content_length());
    let mut reader = response
        .body_mut()
        .with_config()
        .limit(MAX_DOWNLOAD_BYTES)
        .reader();
    let started = Instant::now();
    let mut bytes = Vec::new();
    let mut buffer = vec![0u8; 1 << 16];
    loop {
        check_cancelled(cancel)?;
        let read = reader
            .read(&mut buffer)
            .with_context(|| format!("reading the response from {url}"))?;
        if read == 0 {
            return Ok(bytes);
        }
        bytes.extend_from_slice(&buffer[..read]);
        if let Some(line) = progress.line(started.elapsed(), bytes.len() as u64) {
            info!("{line}");
        }
    }
}

/// When the jar download reports, and what it says.
struct Progress {
    /// The length the server named.
    total: Option<u64>,
    /// The time since the start at which the next line is due.
    due: Duration,
}

impl Progress {
    fn new(total: Option<u64>) -> Self {
        Self {
            total,
            due: PROGRESS_EVERY,
        }
    }

    /// The line to log, if one is due `elapsed` after the start with `received` bytes: none
    /// for a download that ends within [`PROGRESS_EVERY`].
    fn line(&mut self, elapsed: Duration, received: u64) -> Option<String> {
        const MB: u64 = 1_000_000;
        if elapsed < self.due {
            return None;
        }
        self.due = elapsed + PROGRESS_EVERY;
        let of = self
            .total
            .map_or_else(String::new, |total| format!(" of {}", total / MB));
        Some(format!(
            "Downloading the server jar: {}{of} MB",
            received / MB
        ))
    }
}

/// Lowercase hex SHA-1 of `bytes`.
pub(crate) fn sha1_hex(bytes: &[u8]) -> String {
    hex_of(&Sha1::digest(bytes))
}

/// Distinguishes the temporary files of concurrent [`write_atomic`] calls in one process.
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// A new name for the temporary file of one write: the process id and the time keep
/// processes apart (two containers sharing the folder may have the same id), the counter the
/// calls of one process. It keeps the `.tmp` ending, so a leftover temporary is still
/// recognisable as one.
fn temporary_path(path: &Path) -> PathBuf {
    let call = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    path.with_extension(format!("{}.{nanos:x}.{call}.tmp", std::process::id()))
}

/// How many names [`create_temporary`] tries before it gives up.
const TEMP_ATTEMPTS: usize = 16;

/// Creates a file that did not exist yet, asking `name` for another path while the one it
/// gave is taken. A file another writer holds is never opened.
fn create_temporary(mut name: impl FnMut() -> PathBuf) -> Result<(PathBuf, fs::File)> {
    let mut attempt = 1;
    loop {
        let temp = name();
        match fs::File::options().write(true).create_new(true).open(&temp) {
            Ok(file) => return Ok((temp, file)),
            Err(error)
                if error.kind() == std::io::ErrorKind::AlreadyExists && attempt < TEMP_ATTEMPTS =>
            {
                attempt += 1;
            }
            Err(error) => {
                return Err(error).with_context(|| format!("creating {}", temp.display()));
            }
        }
    }
}

/// Writes `bytes` to `path` with [`write_atomic_with`]. Plank's other derived files in the
/// cache folder are written the same way.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    write_atomic_with(path, |file| Ok(file.write_all(bytes)?))
}

/// Writes what `fill` produces to `path` through a temporary file in the same folder, so a
/// partial file never takes its place; when `fill` fails nothing is replaced. Concurrent
/// writers each create their own temporary file and the last rename wins. A caller that
/// must know what is in place afterwards checks the file itself.
pub(crate) fn write_atomic_with(
    path: &Path,
    fill: impl FnOnce(&mut fs::File) -> Result<()>,
) -> Result<()> {
    let (temp, mut file) = create_temporary(|| temporary_path(path))?;
    let written = fill(&mut file).and_then(|()| Ok(file.sync_all()?));
    drop(file);
    if let Err(error) = written {
        let _ = fs::remove_file(&temp);
        return Err(error);
    }
    if fs::rename(&temp, path).is_err() {
        // Windows cannot rename over an existing file; another process may have written it.
        // The target only goes when there is still something to put in its place.
        if temp.exists() {
            let _ = fs::remove_file(path);
        }
        if let Err(error) = fs::rename(&temp, path) {
            let _ = fs::remove_file(&temp);
            return Err(error)
                .with_context(|| format!("moving {} to {}", temp.display(), path.display()));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::version::GAME_VERSIONS;
    use std::sync::Arc;

    #[test]
    fn hashes_match_the_known_test_vectors() {
        assert_eq!(sha1_hex(b"abc"), "a9993e364706816aba3e25717850c26c9cd0d89d");
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("abc");
        fs::write(&path, b"abc").unwrap();
        assert_eq!(sha1_file(&path).unwrap(), sha1_hex(b"abc"));
        assert!(file_has_sha1(&path, &sha1_hex(b"abc")));
        assert!(!file_has_sha1(
            &path,
            "0000000000000000000000000000000000000000"
        ));
        assert!(!file_has_sha1(
            &dir.path().join("missing"),
            &sha1_hex(b"abc")
        ));
    }

    #[test]
    fn atomic_writes_replace_and_leave_no_temporary() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file.bin");
        write_atomic(&path, b"one").unwrap();
        write_atomic(&path, b"two").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"two");
        assert!(fs::read_dir(dir.path()).unwrap().all(|entry| {
            !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .ends_with(".tmp")
        }));
    }

    /// Concurrent calls in one process never share a temporary file, so one cannot read or
    /// rename the half-written file of the other.
    #[test]
    fn atomic_writes_use_a_fresh_temporary_each_time() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file.bin");
        let first = temporary_path(&path);
        let second = temporary_path(&path);
        assert_ne!(first, second);
        for temp in [&first, &second] {
            assert_eq!(temp.parent(), path.parent());
            assert!(temp.to_string_lossy().ends_with(".tmp"), "{temp:?}");
        }
    }

    /// Two threads of one process fetching the same jar at once: the second one waits for the
    /// first fetch instead of starting its own. The fetch is injected, so no network is needed.
    #[test]
    fn two_threads_fetch_one_jar_once() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::mpsc;
        use std::thread;
        use std::time::Duration;

        let dir = tempfile::tempdir().unwrap();
        let outer = dir.path().join("mojang_test.jar");
        // The fetched bytes are `abc`, so the pinned checksum is its SHA-1.
        let version = GameVersion {
            id: "test",
            server_sha1: "a9993e364706816aba3e25717850c26c9cd0d89d",
            inner_sha1: "a9993e364706816aba3e25717850c26c9cd0d89d",
            inner_jar: "inner.jar",
        };
        let fetches = AtomicUsize::new(0);
        let (entered_tx, entered_rx) = mpsc::channel();

        thread::scope(|scope| {
            let first = scope.spawn(|| {
                ensure_outer(&version, &outer, |_, dest| {
                    fetches.fetch_add(1, Ordering::SeqCst);
                    entered_tx.send(()).unwrap();
                    // Hold the fetch open so the second thread surely starts while it runs
                    // when nothing serialises them.
                    thread::sleep(Duration::from_millis(500));
                    write_atomic(dest, b"abc")
                })
            });
            entered_rx
                .recv_timeout(Duration::from_secs(10))
                .expect("the first fetch starts");
            let second = scope.spawn(|| {
                ensure_outer(&version, &outer, |_, _| {
                    fetches.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                })
            });
            first.join().unwrap().unwrap();
            second.join().unwrap().unwrap();
        });
        assert_eq!(
            fetches.load(Ordering::SeqCst),
            1,
            "the second caller waits for the first fetch instead of fetching again"
        );
    }

    const INNER_NAME: &str = "META-INF/versions/test/server-test.jar";

    /// An invented release in its own cache folder: the outer jar is a small zip whose one
    /// entry is the "server jar", and both pins are computed from these bytes.
    struct Fixture {
        dir: tempfile::TempDir,
        version: &'static GameVersion,
        inner: Vec<u8>,
        outer: Vec<u8>,
    }

    impl Fixture {
        fn new() -> Self {
            // Longer than the hashing buffer, so it is read in several pieces.
            let inner: Vec<u8> = (0..=250u8).cycle().take(200_000).collect();
            let outer = zip_of(INNER_NAME, &inner);
            let version = Box::leak(Box::new(GameVersion {
                id: "test",
                server_sha1: sha1_hex(&outer).leak(),
                inner_sha1: sha1_hex(&inner).leak(),
                inner_jar: INNER_NAME,
            }));
            Self {
                dir: tempfile::tempdir().unwrap(),
                version,
                inner,
                outer,
            }
        }

        fn outer_path(&self) -> PathBuf {
            self.dir.path().join("mojang_test.jar")
        }

        fn inner_path(&self) -> PathBuf {
            self.dir.path().join("mojang_test.server.jar")
        }

        /// The start of a host without network.
        fn ensure_offline(&self) -> Result<Assets> {
            Assets::ensure_with(self.version, self.dir.path(), |_, _| bail!("no network"))
        }

        fn leftovers(&self) -> Vec<String> {
            fs::read_dir(self.dir.path())
                .unwrap()
                .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                .filter(|name| Path::new(name).extension().is_some_and(|ext| ext == "tmp"))
                .collect()
        }
    }

    fn zip_of(name: &str, bytes: &[u8]) -> Vec<u8> {
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        writer.start_file(name, options).unwrap();
        writer.write_all(bytes).unwrap();
        writer.finish().unwrap().into_inner()
    }

    /// A wrong inner jar beside a good outer one is replaced, by both ways of opening.
    fn assert_replaced(wrong: impl Fn(&[u8]) -> Vec<u8>) {
        let fixture = Fixture::new();
        fs::write(fixture.outer_path(), &fixture.outer).unwrap();
        for offline in [true, false] {
            fs::write(fixture.inner_path(), wrong(&fixture.inner)).unwrap();
            let assets = if offline {
                fixture.ensure_offline()
            } else {
                Assets::cached(fixture.version, fixture.dir.path())
            }
            .unwrap();
            assert!(fs::read(assets.server_jar()).unwrap() == fixture.inner);
            assert_eq!(fixture.leftovers(), Vec::<String>::new());
        }
    }

    #[test]
    fn an_edited_inner_jar_of_the_same_size_is_replaced() {
        assert_replaced(|right| {
            let mut edited = right.to_vec();
            edited[100_000] ^= 1;
            edited
        });
    }

    #[test]
    fn a_cut_inner_jar_is_replaced() {
        assert_replaced(|right| right[..right.len() / 2].to_vec());
    }

    #[test]
    fn a_foreign_file_in_the_place_of_the_inner_jar_is_replaced() {
        assert_replaced(|_| b"a server jar of some other day".to_vec());
    }

    #[test]
    fn a_wrong_outer_jar_is_fetched_again_to_replace_a_wrong_inner_jar() {
        let fixture = Fixture::new();
        fs::write(fixture.outer_path(), b"not the official jar").unwrap();
        fs::write(fixture.inner_path(), b"old").unwrap();
        Assets::ensure_with(fixture.version, fixture.dir.path(), |_, dest| {
            write_atomic(dest, &fixture.outer)
        })
        .unwrap();
        assert!(fs::read(fixture.inner_path()).unwrap() == fixture.inner);
    }

    #[test]
    fn without_outer_jar_and_network_the_error_names_the_inner_jar_and_its_hash() {
        let fixture = Fixture::new();
        for (content, found) in [
            (None, "is missing".to_owned()),
            (Some(b"old"), format!("has SHA-1 {}", sha1_hex(b"old"))),
        ] {
            if let Some(content) = content {
                fs::write(fixture.inner_path(), content).unwrap();
            }
            for error in [
                fixture.ensure_offline().unwrap_err(),
                Assets::cached(fixture.version, fixture.dir.path()).unwrap_err(),
            ] {
                let message = format!("{error:#}");
                let inner = fixture.inner_path().display().to_string();
                assert!(message.contains(&inner), "{message}");
                assert!(message.contains(&found), "{message}");
                assert!(message.contains(fixture.version.inner_sha1), "{message}");
            }
        }
    }

    #[test]
    fn a_right_inner_jar_is_not_rewritten_and_needs_no_outer_jar() {
        let fixture = Fixture::new();
        fs::write(fixture.inner_path(), &fixture.inner).unwrap();
        let then = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        fs::File::options()
            .write(true)
            .open(fixture.inner_path())
            .unwrap()
            .set_modified(then)
            .unwrap();
        for outer in [Some(&fixture.outer), None] {
            match outer {
                Some(bytes) => fs::write(fixture.outer_path(), bytes).unwrap(),
                None => fs::remove_file(fixture.outer_path()).unwrap(),
            }
            fixture.ensure_offline().unwrap();
            Assets::cached(fixture.version, fixture.dir.path()).unwrap();
            let modified = fs::metadata(fixture.inner_path()).unwrap().modified();
            assert_eq!(modified.unwrap(), then);
        }
    }

    #[test]
    fn an_extracted_jar_that_does_not_match_its_pin_is_refused_and_not_kept() {
        let mut fixture = Fixture::new();
        fixture.version = Box::leak(Box::new(GameVersion {
            inner_sha1: "0000000000000000000000000000000000000000",
            ..*fixture.version
        }));
        fs::write(fixture.outer_path(), &fixture.outer).unwrap();
        let message = format!("{:#}", fixture.ensure_offline().unwrap_err());
        assert!(message.contains(&sha1_hex(&fixture.inner)), "{message}");
        assert!(!fixture.inner_path().exists());
        assert_eq!(fixture.leftovers(), Vec::<String>::new());
    }

    /// Existing is not enough: what cannot be replaced stops the start.
    #[test]
    fn an_inner_jar_that_cannot_be_replaced_is_an_error() {
        let fixture = Fixture::new();
        fs::write(fixture.outer_path(), &fixture.outer).unwrap();
        fs::create_dir(fixture.inner_path()).unwrap();
        fs::write(fixture.inner_path().join("in the way"), b"x").unwrap();
        let message = format!("{:#}", fixture.ensure_offline().unwrap_err());
        let inner = fixture.inner_path().display().to_string();
        assert!(message.contains(&inner), "{message}");
        assert_eq!(fixture.leftovers(), Vec::<String>::new());
    }

    /// The inner pins against the jars inside the official ones.
    #[test]
    fn the_inner_pins_match_the_official_jars() {
        let cache = crate::testing::cache_dir();
        let dir = tempfile::tempdir().unwrap();
        let mut differences = Vec::new();
        for version in GAME_VERSIONS {
            let outer = cache.join(format!("mojang_{}.jar", version.id));
            crate::testing::with_lock(&cache, || {
                ensure_outer(version, &outer, |version, dest| {
                    download(version, dest, &AtomicBool::new(false))
                })
            })
            .unwrap()
            .unwrap();
            assert_eq!(sha1_file(&outer).unwrap(), version.server_sha1);
            let mut archive = zip::ZipArchive::new(fs::File::open(&outer).unwrap()).unwrap();
            let mut entry = archive.by_name(version.inner_jar).unwrap();
            let extracted = dir.path().join(version.id);
            let size = std::io::copy(&mut entry, &mut fs::File::create(&extracted).unwrap());
            let actual = sha1_file(&extracted).unwrap();
            if actual != version.inner_sha1 {
                differences.push(format!(
                    "{}: {actual} ({} bytes)",
                    version.id,
                    size.unwrap()
                ));
            }
        }
        assert!(differences.is_empty(), "{differences:?}");
    }

    #[cfg(unix)]
    #[test]
    fn an_endless_device_at_the_inner_path_is_replaced_not_read() {
        let fixture = Fixture::new();
        fs::write(fixture.outer_path(), &fixture.outer).unwrap();
        std::os::unix::fs::symlink("/dev/zero", fixture.inner_path()).unwrap();
        let (version, dir) = (fixture.version, fixture.dir.path().to_path_buf());
        let (done, finished) = std::sync::mpsc::channel();
        std::thread::spawn(move || done.send(Assets::cached(version, &dir).map(|_| ())));
        finished
            .recv_timeout(Duration::from_secs(30))
            .expect("the check ends")
            .unwrap();
        assert!(
            fs::symlink_metadata(fixture.inner_path())
                .unwrap()
                .is_file()
        );
        assert!(fs::read(fixture.inner_path()).unwrap() == fixture.inner);
    }

    /// The process memory is a regular file whose first byte cannot be read.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_error_keeps_why_the_inner_jar_cannot_be_read() {
        let fixture = Fixture::new();
        std::os::unix::fs::symlink("/proc/self/mem", fixture.inner_path()).unwrap();
        let message = format!("{:#}", fixture.ensure_offline().unwrap_err());
        assert!(message.contains("cannot be read"), "{message}");
        assert!(message.contains("os error"), "{message}");
    }

    /// Another server places the jar between this one's check and its extraction, which
    /// then fails: what is on disk counts, so only the right bytes are accepted.
    #[test]
    fn the_loser_of_a_race_accepts_only_the_right_file_of_the_winner() {
        for right in [true, false] {
            let fixture = Fixture::new();
            fs::write(fixture.inner_path(), b"old").unwrap();
            let opened = Assets::open(fixture.version, fixture.dir.path(), |outer| {
                let placed: &[u8] = if right { &fixture.inner } else { b"other" };
                fs::write(fixture.inner_path(), placed)?;
                fs::write(outer, b"half a jar")?;
                Ok(())
            });
            assert_eq!(opened.is_ok(), right, "{opened:?}");
        }
    }

    #[test]
    fn a_write_whose_temporary_is_gone_leaves_the_target() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file.bin");
        fs::write(&path, b"good").unwrap();
        let written = write_atomic_with(&path, |_| {
            for entry in fs::read_dir(dir.path())? {
                let found = entry?.path();
                if found != path {
                    fs::remove_file(found)?;
                }
            }
            Ok(())
        });
        assert!(written.is_err());
        assert_eq!(fs::read(&path).unwrap(), b"good");
    }

    /// A name another writer already holds is passed over, its file untouched.
    #[test]
    fn a_taken_temporary_name_is_not_opened() {
        let dir = tempfile::tempdir().unwrap();
        let taken = dir.path().join("taken.tmp");
        let free = dir.path().join("free.tmp");
        fs::write(&taken, b"another writer's").unwrap();
        let mut names = [taken.clone(), free.clone()].into_iter();
        let (temp, _file) = create_temporary(|| names.next().unwrap()).unwrap();
        assert_eq!(temp, free);
        assert_eq!(fs::read(&taken).unwrap(), b"another writer's");
        let error = create_temporary(|| taken.clone()).unwrap_err();
        assert!(format!("{error:#}").contains("taken.tmp"), "{error:#}");
    }

    /// What the local server does with the request for the jar.
    #[derive(Clone)]
    enum Jar {
        /// The body in pieces with a pause before each.
        Pieces(usize, Duration),
        /// The header, half the body, then nothing while the connection stays open.
        Stops,
        /// Nothing at all while the connection stays open.
        Silent,
        /// The header naming the whole length, half the body, then the end.
        CutOff,
        /// A complete body that is not the jar.
        Other,
        /// Half the body, then the flag is set and the body goes on byte by byte, a minute
        /// at most and never to its end.
        CancelledHalfway(Arc<AtomicBool>),
    }

    /// Serves the manifest, the version metadata and the jar of `fixture` over HTTP on this
    /// host and returns the manifest's address. The jar's address redirects once, so that
    /// every limit on it is also one after a redirect. `manifest_pause` is waited before
    /// each piece of the manifest; its about 64 bytes are sent in 16 pieces.
    fn serve(fixture: &Fixture, jar: Jar, manifest_pause: Duration) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let manifest = serde_json::json!({
            "versions": [{"id": fixture.version.id, "url": format!("{base}/meta")}]
        })
        .to_string()
        .into_bytes();
        let meta = serde_json::json!({
            "downloads": {"server": {
                "url": format!("{base}/moved"),
                "sha1": fixture.version.server_sha1,
            }}
        })
        .to_string()
        .into_bytes();
        let bytes = fixture.outer.clone();
        let address = format!("{base}/manifest");
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let (jar, bytes) = (jar.clone(), bytes.clone());
                let (manifest, meta, base) = (manifest.clone(), meta.clone(), base.clone());
                std::thread::spawn(move || {
                    let mut stream = stream.unwrap();
                    let path = requested_path(&mut stream);
                    // The client gives up in some tests, so writing may fail.
                    let _ = match path.as_str() {
                        "/manifest" => send(&mut stream, &manifest, 20, manifest_pause),
                        "/meta" => send(&mut stream, &meta, 1, Duration::ZERO),
                        "/moved" => stream.write_all(
                            format!(
                                "HTTP/1.1 302 Found\r\nLocation: {base}/jar\r\n\
                                 Content-Length: 0\r\nConnection: close\r\n\r\n"
                            )
                            .as_bytes(),
                        ),
                        _ => match jar {
                            Jar::Pieces(count, pause) => send(&mut stream, &bytes, count, pause),
                            Jar::Stops => header(&mut stream, bytes.len())
                                .and_then(|()| stream.write_all(&bytes[..bytes.len() / 2]))
                                .map(|()| hold(&mut stream)),
                            Jar::Silent => {
                                hold(&mut stream);
                                Ok(())
                            }
                            Jar::CutOff => header(&mut stream, bytes.len())
                                .and_then(|()| stream.write_all(&bytes[..bytes.len() / 2])),
                            Jar::Other => send(&mut stream, b"another file", 1, Duration::ZERO),
                            Jar::CancelledHalfway(cancel) => header(&mut stream, bytes.len())
                                .and_then(|()| stream.write_all(&bytes[..bytes.len() / 2]))
                                .and_then(|()| {
                                    cancel.store(true, Ordering::SeqCst);
                                    for byte in bytes[bytes.len() / 2..].iter().take(600) {
                                        std::thread::sleep(Duration::from_millis(100));
                                        stream.write_all(std::slice::from_ref(byte))?;
                                    }
                                    Ok(())
                                }),
                        },
                    };
                });
            }
        });
        address
    }

    /// Reads one request header and returns the path it asks for.
    fn requested_path(stream: &mut std::net::TcpStream) -> String {
        let mut request = Vec::new();
        let mut byte = [0u8; 1];
        while !request.ends_with(b"\r\n\r\n") && stream.read_exact(&mut byte).is_ok() {
            request.push(byte[0]);
        }
        String::from_utf8_lossy(&request)
            .split_whitespace()
            .nth(1)
            .unwrap_or_default()
            .to_owned()
    }

    fn header(stream: &mut std::net::TcpStream, length: usize) -> std::io::Result<()> {
        stream.write_all(
            format!("HTTP/1.1 200 OK\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n")
                .as_bytes(),
        )
    }

    fn send(
        stream: &mut std::net::TcpStream,
        body: &[u8],
        pieces: usize,
        pause: Duration,
    ) -> std::io::Result<()> {
        header(stream, body.len())?;
        for piece in body.chunks(body.len().div_ceil(pieces)) {
            std::thread::sleep(pause);
            stream.write_all(piece)?;
        }
        Ok(())
    }

    /// Keeps the connection open until the client closes it, a minute at most: a client
    /// without a limit then fails on the end of the connection instead of hanging.
    fn hold(stream: &mut std::net::TcpStream) {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(60)));
        let _ = stream.read(&mut [0u8; 1]);
    }

    /// Limits far above anything the local server needs; a test shortens the one it is about.
    const WIDE: Limits = Limits {
        connect: Duration::from_secs(20),
        response: Duration::from_secs(20),
        stall: Duration::from_secs(20),
        metadata: Duration::from_secs(20),
    };

    /// The first start of a server with an empty cache, against the local server.
    fn first_start(fixture: &Fixture, manifest: &str, limits: Limits) -> Result<Assets> {
        cancellable_first_start(fixture, manifest, limits, &AtomicBool::new(false))
    }

    fn cancellable_first_start(
        fixture: &Fixture,
        manifest: &str,
        limits: Limits,
        cancel: &AtomicBool,
    ) -> Result<Assets> {
        Assets::ensure_with(fixture.version, fixture.dir.path(), |version, dest| {
            let local = Source {
                manifest_url: manifest,
                limits,
                proxy: None,
            };
            download_from(version, dest, local, cancel)
        })
    }

    fn assert_nothing_cached(fixture: &Fixture) {
        assert_eq!(fs::read_dir(fixture.dir.path()).unwrap().count(), 0);
    }

    /// The body takes four seconds, with a fifth of a second between its pieces, and every
    /// limit a caller can set is half of that. A limit written into the download as a
    /// number would not be seen by a test of this length.
    #[test]
    fn a_download_that_keeps_coming_may_take_longer_than_any_limit() {
        let fixture = Fixture::new();
        let jar = Jar::Pieces(20, Duration::from_millis(200));
        let manifest = serve(&fixture, jar, Duration::ZERO);
        let limits = Limits {
            connect: Duration::from_secs(2),
            response: Duration::from_secs(2),
            stall: Duration::from_secs(2),
            metadata: Duration::from_secs(2),
        };
        first_start(&fixture, &manifest, limits).unwrap();
        assert!(fs::read(fixture.outer_path()).unwrap() == fixture.outer);
    }

    #[test]
    fn a_download_that_stops_fails_after_the_stall_limit() {
        let fixture = Fixture::new();
        let manifest = serve(&fixture, Jar::Stops, Duration::ZERO);
        let limits = Limits {
            stall: Duration::from_secs(2),
            ..WIDE
        };
        let message = format!(
            "{:#}",
            first_start(&fixture, &manifest, limits).unwrap_err()
        );
        assert!(message.contains("timeout: per read"), "{message}");
        assert_nothing_cached(&fixture);
    }

    #[test]
    fn a_server_that_never_answers_fails_after_the_response_limit() {
        let fixture = Fixture::new();
        let manifest = serve(&fixture, Jar::Silent, Duration::ZERO);
        let limits = Limits {
            response: Duration::from_secs(2),
            ..WIDE
        };
        let message = format!(
            "{:#}",
            first_start(&fixture, &manifest, limits).unwrap_err()
        );
        assert!(message.contains("timeout: receive response"), "{message}");
        assert_nothing_cached(&fixture);
    }

    /// The manifest comes in pieces that never stall, a little over three seconds in all.
    #[test]
    fn a_json_request_keeps_its_total_limit() {
        let fixture = Fixture::new();
        let jar = Jar::Pieces(1, Duration::ZERO);
        let manifest = serve(&fixture, jar, Duration::from_millis(200));
        let limits = Limits {
            metadata: Duration::from_secs(1),
            ..WIDE
        };
        let message = format!(
            "{:#}",
            first_start(&fixture, &manifest, limits).unwrap_err()
        );
        assert!(message.contains("timeout: global"), "{message}");
        assert_nothing_cached(&fixture);
    }

    /// The server goes on for a minute without completing the body, so a download that
    /// ignored the flag would return only then. A flag set before the start asks for
    /// nothing.
    #[test]
    fn a_cancelled_download_ends_as_cancelled_and_keeps_no_file() {
        let fixture = Fixture::new();
        let cancel = Arc::new(AtomicBool::new(false));
        let jar = Jar::CancelledHalfway(Arc::clone(&cancel));
        let manifest = serve(&fixture, jar, Duration::ZERO);
        for manifest in [manifest.as_str(), "http://127.0.0.1:1/unused"] {
            let started = Instant::now();
            let error = cancellable_first_start(&fixture, manifest, WIDE, &cancel).unwrap_err();
            assert!(started.elapsed() < Duration::from_secs(20));
            assert!(cancelled(&error), "{error:#}");
            assert_nothing_cached(&fixture);
        }
    }

    /// A cut or wrong download leaves no file, and the error tells the owner which jar it
    /// is, where it belongs and that starting again is safe.
    #[test]
    fn a_cut_or_wrong_download_is_refused_and_not_kept() {
        for (jar, why) in [
            (Jar::CutOff, "reading the response"),
            (Jar::Other, "checksum mismatch"),
        ] {
            let fixture = Fixture::new();
            let manifest = serve(&fixture, jar, Duration::ZERO);
            let message = format!("{:#}", first_start(&fixture, &manifest, WIDE).unwrap_err());
            assert!(message.contains(why), "{message}");
            assert!(message.contains("Minecraft test server jar"), "{message}");
            let outer = fixture.outer_path().display().to_string();
            assert!(message.contains(&outer), "{message}");
            assert!(message.contains("again is safe"), "{message}");
            assert_nothing_cached(&fixture);
        }
    }

    #[test]
    fn progress_is_logged_only_for_a_download_that_takes_a_while() {
        let mut progress = Progress::new(Some(64_500_000));
        assert_eq!(progress.line(Duration::from_millis(4_999), 9_000_000), None);
        assert_eq!(
            progress.line(Duration::from_secs(5), 10_200_000).unwrap(),
            "Downloading the server jar: 10 of 64 MB"
        );
        assert_eq!(progress.line(Duration::from_secs(9), 20_000_000), None);
        assert_eq!(
            progress.line(Duration::from_secs(12), 30_000_000).unwrap(),
            "Downloading the server jar: 30 of 64 MB"
        );
        assert_eq!(
            Progress::new(None)
                .line(Duration::from_secs(6), 3_000_000)
                .unwrap(),
            "Downloading the server jar: 3 MB"
        );
    }

    #[test]
    fn the_version_table_names_the_inner_jar() {
        for version in GAME_VERSIONS {
            assert!(
                version.inner_jar.starts_with("META-INF/versions/"),
                "{}",
                version.inner_jar
            );
        }
    }
}
