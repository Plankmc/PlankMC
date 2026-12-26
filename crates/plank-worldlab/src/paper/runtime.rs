//! Where a container's Paper server and Chunky plugin come from.
//!
//! A world lab container needs no network by default:
//!
//! * **Paper** comes from the test kit's runtime cache (`target/plank-paper-cache/<build>/`:
//!   the server jar with `libraries/`, `cache/` and `versions/`, copied once out of the
//!   reference container, see [`RuntimeCache`]) and runs with `TYPE=CUSTOM`. The cache already
//!   holds the patched server, so nothing is downloaded or patched at start-up. Its
//!   `config/` folder is not used: Paper writes its own default configuration, as it does under
//!   `TYPE=PAPER` (the image's downloaded defaults are the same files: `paper-global.yml`,
//!   `paper-world-defaults.yml`, `bukkit.yml` and `commands.yml` byte for byte, `spigot.yml`
//!   with the same keys in another order; checked with Paper 26.3-256).
//! * **Chunky** ([`CHUNKY_FILE`]) is downloaded once from Modrinth into
//!   `target/plank-worldlab-cache/`, checked against its pinned size and SHA-256 (the file
//!   `MODRINTH_PROJECTS=chunky` installed for Paper 26.3; Modrinth's own SHA-1 and SHA-512 of it
//!   were checked when it was pinned) and put into `plugins/`.
//!
//! Without a usable cache (no running reference container and no earlier cache), with a
//! `--paper-build` other than the cached build, or when Chunky cannot be fetched, the container
//! downloads Paper (and Chunky) itself as before (`TYPE=PAPER`, `MODRINTH_PROJECTS=chunky`).
//!
//! 26.4 comes from its own reference container: `runtime_cache` starts it with
//! `ensure_paper_26_4` when needed and copies its runtime with `RuntimeCache::ensure_from`.
//! 26.3 keeps the default reference (`RuntimeCache::ensure`), and the version and build
//! checks below still refuse any other runtime.
//!
//! **Owner: WP-A.**

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail, ensure};
use plank_testkit::fixtures::target_dir;
use plank_testkit::paper::{RuntimeCache, TarPlan};
use sha2::{Digest as _, Sha256};

use crate::settings::PaperOptions;

/// The pinned Chunky release (the newest for Paper 26.3 on Modrinth when it was pinned).
pub const CHUNKY_VERSION: &str = "1.5.66";
/// Its file name, also its name in `plugins/`.
pub const CHUNKY_FILE: &str = "Chunky-Paper-1.5.66.jar";
/// Where it is downloaded from (Modrinth project `chunky`, version id `RBuKjN4k`).
const CHUNKY_URL: &str =
    "https://cdn.modrinth.com/data/fALzjamp/versions/RBuKjN4k/Chunky-Paper-1.5.66.jar";
/// Its size in bytes.
const CHUNKY_SIZE: u64 = 396_960;
/// Its SHA-256.
const CHUNKY_SHA256: &str = "a2c7877eaacf52605f5d2b08000656fbc43f7bec1eaf6ef9e71b6b9103a9c14f";

/// The owner of the files copied into a container: the image's default `minecraft` user
/// (`UID`/`GID` 1000), which the server runs as.
pub(crate) const SERVER_UID: u32 = 1000;

/// Where a container's server comes from.
#[derive(Debug, Clone)]
pub enum Source {
    /// The runtime cache, copied in before the first start (`TYPE=CUSTOM`), with the cached
    /// Chunky jar when it was asked for.
    Cache {
        /// The runtime cache.
        cache: RuntimeCache,
        /// The Chunky jar to put into `plugins/`.
        chunky: Option<PathBuf>,
    },
    /// Downloaded by the image at start-up (`TYPE=PAPER`).
    Download,
}

impl Source {
    /// The source of a container: the runtime cache when it can serve `options` (and Chunky,
    /// if `with_chunky`), else a download. Why a download is used is printed.
    pub fn choose(options: &PaperOptions, with_chunky: bool) -> Self {
        Self::choose_with(
            options,
            with_chunky,
            runtime_cache(&options.version),
            chunky_jar,
        )
    }

    /// [`Source::choose`] with the runtime cache and the Chunky jar looked up by the caller,
    /// so the choice can be tested without Docker or a download.
    fn choose_with(
        options: &PaperOptions,
        with_chunky: bool,
        cache: Result<RuntimeCache>,
        chunky: impl FnOnce() -> Result<PathBuf>,
    ) -> Self {
        let cache = match cache {
            Ok(cache) => cache,
            Err(e) => {
                println!("[paper] no Paper runtime cache ({e:#}); the container downloads Paper");
                return Self::Download;
            }
        };
        if cache_version(&cache) != Some(options.version.as_str()) {
            println!(
                "[paper] the runtime cache holds {}, not Minecraft {}; the container downloads Paper",
                cache.jar, options.version
            );
            return Self::Download;
        }
        if let Some(build) = &options.paper_build
            && cache_build(&cache) != Some(build.as_str())
        {
            println!(
                "[paper] the runtime cache holds {}, not build {build}; the container downloads Paper",
                cache.jar
            );
            return Self::Download;
        }
        let chunky = if with_chunky {
            match chunky() {
                Ok(jar) => Some(jar),
                Err(e) => {
                    println!(
                        "[paper] Chunky {CHUNKY_VERSION} is not available ({e:#}); the container downloads Paper and Chunky"
                    );
                    return Self::Download;
                }
            }
        } else {
            None
        };
        Self::Cache { cache, chunky }
    }

    /// The Paper build number this source runs, when known before start-up (`256`).
    pub fn build(&self) -> Option<&str> {
        match self {
            Self::Cache { cache, .. } => cache_build(cache),
            Self::Download => None,
        }
    }

    /// `cache` or `download`, for reports.
    pub fn label(&self) -> &'static str {
        match self {
            Self::Cache { .. } => "cache",
            Self::Download => "download",
        }
    }

    /// What goes into `/data` before the first start: the runtime without `config/`, and the
    /// Chunky jar in `plugins/`; nothing for a download.
    pub fn plan(&self) -> Result<Option<TarPlan>> {
        let Self::Cache { cache, chunky } = self else {
            return Ok(None);
        };
        let mut plan = TarPlan::new(SERVER_UID, SERVER_UID);
        plan.add_file(&cache.jar, &cache.dir.join(&cache.jar))?;
        for dir in ["libraries", "cache", "versions"] {
            plan.add_tree(&cache.dir.join(dir), dir, &|_| true)?;
        }
        if let Some(jar) = chunky {
            // Owned by the server user: Paper and Chunky write below `plugins/`.
            plan.add_dir("plugins");
            plan.add_file(&format!("plugins/{CHUNKY_FILE}"), jar)?;
        }
        Ok(Some(plan))
    }
}

/// The runtime cache of `version`: the 26.4 reference's for 26.4 (started first when needed),
/// the default reference's otherwise.
fn runtime_cache(version: &str) -> Result<RuntimeCache> {
    match reference_container(version) {
        Some(container) => {
            plank_testkit::harness::ensure_paper_26_4()
                .context("starting the Paper 26.4 reference container")?;
            RuntimeCache::ensure_from(container)
        }
        None => RuntimeCache::ensure(),
    }
}

/// The reference container a version's runtime comes from, when it is not the default one.
fn reference_container(version: &str) -> Option<&'static str> {
    crate::settings::is_26_4(version).then_some(plank_testkit::harness::PAPER_26_4_CONTAINER)
}

/// The build number of a cache's jar (`paper-26.3-256.jar` -> `256`).
fn cache_build(cache: &RuntimeCache) -> Option<&str> {
    cache.jar.strip_suffix(".jar")?.rsplit('-').next()
}

/// The Minecraft version of a cache's jar (`paper-26.3-256.jar` -> `26.3`).
fn cache_version(cache: &RuntimeCache) -> Option<&str> {
    let stem = cache.jar.strip_suffix(".jar")?;
    let (name, rest) = stem.split_once('-')?;
    if name != "paper" {
        return None;
    }
    rest.rsplit_once('-').map(|(version, _)| version)
}

/// The cached Chunky jar, downloaded (with `curl`) and checked first if needed.
pub fn chunky_jar() -> Result<PathBuf> {
    let dir = target_dir().join("plank-worldlab-cache");
    let path = dir.join(CHUNKY_FILE);
    if path.is_file() {
        verify(&path).with_context(|| {
            format!(
                "{} is damaged; delete it to download it again",
                path.display()
            )
        })?;
        return Ok(path);
    }
    fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let partial = dir.join(format!(".{CHUNKY_FILE}.{}.part", std::process::id()));
    let result = download(&partial).and_then(|()| verify(&partial));
    if let Err(e) = result {
        fs::remove_file(&partial).ok();
        return Err(e.context(format!("downloading {CHUNKY_URL}")));
    }
    // A concurrent run may have won the race: its file is the same.
    if fs::rename(&partial, &path).is_err() {
        fs::remove_file(&partial).ok();
        verify(&path)?;
    }
    println!("[paper] downloaded {CHUNKY_FILE} to {}", path.display());
    Ok(path)
}

fn download(dest: &Path) -> Result<()> {
    let output = Command::new("curl")
        .args(["-fsSL", "--retry", "2", "--max-time", "120", "-o"])
        .arg(dest)
        .arg(CHUNKY_URL)
        .output()
        .context("running curl (is it installed and on PATH?)")?;
    ensure!(
        output.status.success(),
        "curl failed with {}: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(())
}

/// Checks the pinned size and SHA-256.
fn verify(path: &Path) -> Result<()> {
    let bytes = fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    ensure!(
        u64::try_from(bytes.len()) == Ok(CHUNKY_SIZE),
        "{} has {} bytes, expected {CHUNKY_SIZE}",
        path.display(),
        bytes.len()
    );
    let digest = hex(&Sha256::digest(&bytes));
    if digest != CHUNKY_SHA256 {
        bail!(
            "{} has SHA-256 {digest}, expected {CHUNKY_SHA256}",
            path.display()
        );
    }
    Ok(())
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use anyhow::anyhow;

    use super::*;

    fn cache(jar: &str) -> RuntimeCache {
        RuntimeCache {
            dir: PathBuf::from("/nonexistent"),
            jar: jar.to_owned(),
        }
    }

    #[test]
    fn version_26_4_comes_from_the_26_4_reference() {
        assert_eq!(
            reference_container("26.4"),
            Some(plank_testkit::harness::PAPER_26_4_CONTAINER)
        );
        assert_eq!(reference_container("26.3"), None);
        assert_eq!(reference_container("27.0"), None);
    }

    #[test]
    fn the_choice_never_takes_another_version_or_build() {
        let chosen = |options: &PaperOptions, cache: Result<RuntimeCache>| {
            Source::choose_with(options, false, cache, || Ok(PathBuf::from("chunky.jar")))
        };
        // The right version and build: the runtime is used.
        assert!(matches!(
            chosen(&PaperOptions::for_version("26.4"), Ok(cache("paper-26.4.1-88.jar"))),
            Source::Cache { cache, chunky: None } if cache.jar == "paper-26.4.1-88.jar"
        ));
        // Another version's runtime: a download, never the wrong runtime.
        assert!(matches!(
            chosen(
                &PaperOptions::for_version("26.4"),
                Ok(cache("paper-26.3-259.jar"))
            ),
            Source::Download
        ));
        assert!(matches!(
            chosen(
                &PaperOptions::for_version("26.3"),
                Ok(cache("paper-26.4.1-88.jar"))
            ),
            Source::Download
        ));
        // Another build of the same version: a download too.
        let other_build = PaperOptions {
            paper_build: Some("87".to_owned()),
            ..PaperOptions::for_version("26.4")
        };
        assert!(matches!(
            chosen(&other_build, Ok(cache("paper-26.4.1-88.jar"))),
            Source::Download
        ));
        // No runtime at all: a download.
        assert!(matches!(
            chosen(&PaperOptions::for_version("26.4"), Err(anyhow!("no cache"))),
            Source::Download
        ));
    }

    #[test]
    fn chunky_decides_between_cache_and_download() {
        let options = PaperOptions::for_version("26.4");
        assert!(matches!(
            Source::choose_with(&options, true, Ok(cache("paper-26.4.1-88.jar")), || Ok(
                PathBuf::from("chunky.jar")
            )),
            Source::Cache { chunky: Some(jar), .. } if jar.as_path() == Path::new("chunky.jar")
        ));
        assert!(matches!(
            Source::choose_with(&options, true, Ok(cache("paper-26.4.1-88.jar")), || Err(
                anyhow!("no chunky")
            )),
            Source::Download
        ));
    }

    #[test]
    fn cached_containers_get_the_runtime_without_config_and_chunky() {
        let dir = std::env::temp_dir().join(format!(
            "worldlab-runtime-plan-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.subsec_nanos())
        ));
        for sub in ["libraries/org/x", "cache", "versions/26.3", "config"] {
            fs::create_dir_all(dir.join(sub)).unwrap();
        }
        fs::write(dir.join("paper-26.3-256.jar"), b"jar").unwrap();
        fs::write(dir.join("libraries/org/x/x.jar"), b"x").unwrap();
        fs::write(dir.join("cache/mojang_26.3.jar"), b"m").unwrap();
        fs::write(dir.join("versions/26.3/paper-26.3.jar"), b"p").unwrap();
        fs::write(dir.join("config/paper-global.yml"), b"c").unwrap();
        fs::write(dir.join("chunky.jar"), b"chunky").unwrap();
        let source = Source::Cache {
            cache: RuntimeCache {
                dir: dir.clone(),
                jar: "paper-26.3-256.jar".to_owned(),
            },
            chunky: Some(dir.join("chunky.jar")),
        };
        let plan = source.plan().unwrap().unwrap();
        let names = plan.names();
        fs::remove_dir_all(&dir).ok();
        assert_eq!(
            names,
            [
                "paper-26.3-256.jar",
                "libraries/",
                "libraries/org/",
                "libraries/org/x/",
                "libraries/org/x/x.jar",
                "cache/",
                "cache/mojang_26.3.jar",
                "versions/",
                "versions/26.3/",
                "versions/26.3/paper-26.3.jar",
                "plugins/",
                "plugins/Chunky-Paper-1.5.66.jar",
            ]
        );
        assert!(Source::Download.plan().unwrap().is_none());
    }

    #[test]
    fn cache_builds() {
        let cache = RuntimeCache {
            dir: PathBuf::from("x"),
            jar: "paper-26.3-256.jar".to_owned(),
        };
        assert_eq!(cache_build(&cache), Some("256"));
        assert_eq!(
            Source::Cache {
                cache,
                chunky: None
            }
            .build(),
            Some("256")
        );
        assert_eq!(Source::Download.build(), None);
        assert_eq!(Source::Download.label(), "download");
    }
}
