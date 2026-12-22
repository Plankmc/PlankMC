//! The runtime copy of Mojang's official server jar.
//!
//! Plank may not redistribute Mojang's creative content, so the English translations and the
//! structure templates are read from the official server jar at runtime, like Paper does. The
//! jar is cached next to the server (`cache/mojang_<version>.jar`), downloaded once from
//! Mojang's launcher manifest and verified against the SHA-1 pinned for the release in
//! [`crate::version`]. A host without network can run when a verified jar is already in the
//! cache (the operator copies it there); otherwise startup fails with the expected checksum and
//! the path it belongs at.
//!
//! The downloaded file is the *bundler* jar: the real server jar, which holds the data pack and
//! the assets, is nested at `META-INF/versions/<version>/server-<version>.jar`. It is extracted
//! once next to the outer jar; everything else reads entries from it with a zip reader (no
//! Java).

use std::fs;
use std::io::{Read, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use sha1::{Digest, Sha1};
use tracing::info;

use crate::version::GameVersion;

/// The Mojang launcher version manifest (metadata, not game content).
const MANIFEST_URL: &str = "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json";

/// Largest response body accepted: the server jar is about 60 MB.
const MAX_DOWNLOAD_BYTES: u64 = 256 * 1024 * 1024;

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
    /// Makes sure the official server jar for `version` is present and verified in `cache_dir`,
    /// downloading it when needed, and returns the assets.
    ///
    /// A jar already in the cache with the pinned SHA-1 is used without any network access.
    pub fn ensure(version: &'static GameVersion, cache_dir: &Path) -> Result<Self> {
        Self::ensure_with(version, cache_dir, download)
    }

    /// [`Self::ensure`] with the network fetch injected, so tests can fetch without one.
    fn ensure_with(
        version: &'static GameVersion,
        cache_dir: &Path,
        fetch: impl Fn(&GameVersion, &Path) -> Result<()>,
    ) -> Result<Self> {
        fs::create_dir_all(cache_dir)
            .with_context(|| format!("creating {}", cache_dir.display()))?;
        let outer = cache_dir.join(format!("mojang_{}.jar", version.id));
        ensure_outer(version, &outer, fetch).with_context(|| {
            format!(
                "the official Minecraft {} server jar is not in {} (expected SHA-1 {}). \
                 Put a copy of it there as {} or allow network access",
                version.id,
                cache_dir.display(),
                version.server_sha1,
                outer.display()
            )
        })?;
        let assets = Self {
            version,
            outer,
            inner: cache_dir.join(format!("mojang_{}.server.jar", version.id)),
        };
        assets.ensure_inner()?;
        Ok(assets)
    }

    /// Opens the cache without any network access: the verified jar must already be there.
    pub fn cached(version: &'static GameVersion, cache_dir: &Path) -> Result<Self> {
        let outer = cache_dir.join(format!("mojang_{}.jar", version.id));
        ensure!(
            file_has_sha1(&outer, version.server_sha1),
            "no verified Minecraft {} server jar in {}: expected SHA-1 {} at {}",
            version.id,
            cache_dir.display(),
            version.server_sha1,
            outer.display()
        );
        let assets = Self {
            version,
            outer,
            inner: cache_dir.join(format!("mojang_{}.server.jar", version.id)),
        };
        assets.ensure_inner()?;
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

    /// Extracts the nested server jar when it is not cached yet.
    fn ensure_inner(&self) -> Result<()> {
        if self.inner.exists() {
            return Ok(());
        }
        let bytes = {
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
            let mut bytes = Vec::with_capacity(usize::try_from(entry.size()).unwrap_or_default());
            entry.read_to_end(&mut bytes)?;
            bytes
        };
        write_atomic(&self.inner, &bytes).or_else(|error| {
            // Another process may have extracted it first; a rename is atomic, so an existing
            // file is complete.
            if self.inner.exists() {
                Ok(())
            } else {
                Err(error)
            }
        })?;
        Ok(())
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
    let mut hasher = Sha1::new();
    let mut buffer = vec![0u8; 1 << 16];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    let mut hex = String::with_capacity(40);
    for byte in hasher.finalize() {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    Ok(hex)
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

/// Downloads and verifies the server jar into `dest`.
fn download(version: &GameVersion, dest: &Path) -> Result<()> {
    let agent = ureq::Agent::config_builder()
        .timeout_per_call(Some(Duration::from_secs(30)))
        .timeout_per_read(Some(Duration::from_secs(30)))
        .timeout_global(Some(Duration::from_secs(600)))
        .http_status_as_error(false)
        .build()
        .into();
    let manifest: serde_json::Value =
        serde_json::from_slice(&get(&agent, MANIFEST_URL, 16 * 1024 * 1024)?)
            .context("parsing the Mojang version manifest")?;
    let entry = manifest["versions"]
        .as_array()
        .context("the Mojang manifest has no versions")?
        .iter()
        .find(|entry| entry["id"] == version.id)
        .with_context(|| format!("Minecraft {} is not in the Mojang manifest", version.id))?;
    let meta_url = entry["url"].as_str().context("version metadata url")?;
    let meta: serde_json::Value = serde_json::from_slice(&get(&agent, meta_url, 16 * 1024 * 1024)?)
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
    info!(
        "Downloading the official Minecraft {} server jar from {url} into {}",
        version.id,
        dest.display()
    );
    let bytes = get(&agent, url, MAX_DOWNLOAD_BYTES)?;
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

/// A GET with a bounded body.
fn get(agent: &ureq::Agent, url: &str, limit: u64) -> Result<Vec<u8>> {
    let mut response = agent
        .get(url)
        .call()
        .with_context(|| format!("requesting {url}"))?;
    let status = response.status().as_u16();
    ensure!(status == 200, "requesting {url} returned HTTP {status}");
    let body = response
        .body_mut()
        .with_config()
        .limit(limit)
        .read_to_vec()
        .with_context(|| format!("reading the response from {url}"))?;
    Ok(body)
}

/// Lowercase hex SHA-1 of `bytes`.
fn sha1_hex(bytes: &[u8]) -> String {
    let mut hex = String::with_capacity(40);
    for byte in Sha1::digest(bytes) {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

/// Distinguishes the temporary files of concurrent [`write_atomic`] calls in one process.
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// The temporary file one [`write_atomic`] call writes before renaming it into place: the
/// process id keeps processes apart, the counter the calls of one process. It keeps the
/// `.tmp` ending, so a leftover temporary is still recognisable as one.
fn temporary_path(path: &Path) -> PathBuf {
    let call = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    path.with_extension(format!("{}.{call}.tmp", std::process::id()))
}

/// Writes `bytes` to `path` through a temporary file in the same folder, so a partial
/// download never looks like a verified jar. Concurrent writers each use their own temporary
/// file; the last rename wins and all of them leave complete content. Plank's other derived
/// files in the cache folder are written the same way.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let temp = temporary_path(path);
    let mut file =
        fs::File::create(&temp).with_context(|| format!("creating {}", temp.display()))?;
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    if let Err(error) = written {
        // A full disk must not leave one more temporary behind at every start.
        let _ = fs::remove_file(&temp);
        return Err(error).with_context(|| format!("writing {}", temp.display()));
    }
    if fs::rename(&temp, path).is_err() {
        // Windows cannot rename over an existing file; another process may have written it.
        let _ = fs::remove_file(path);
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
