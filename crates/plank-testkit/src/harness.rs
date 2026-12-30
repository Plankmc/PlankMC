//! Starting the servers under test.
//!
//! Plank always runs on a real Anvil world in a temporary folder ([`TempWorld`]), so every
//! in-process test exercises the same storage as production. [`start_plank`] gives a fresh,
//! empty world with the reference settings; [`start_plank_in`] runs any world (for example a
//! copy of a golden fixture) with any settings, and [`PlankUnderTest::shutdown`] hands the
//! world back after a clean stop so tests can inspect what was written or start again on it.

use std::io::Write as _;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use plank_anvil::RegionCompression;
use plank_app::ServerSettings;
use plank_config::PlankConfig;
use plank_net::{DEFAULT_LOGIN_TIMEOUT, NetSettings};
use plank_server::{LaunchConfig, RunningServer, WorldConfig, launch};
use plank_types::GameMode;
use tempfile::TempDir;

use crate::fixtures;

/// Address of the Paper reference server started by `docker/paper/compose.yml`.
pub const PAPER_ADDR: &str = "127.0.0.1:25566";

/// The seed of the Paper reference worlds.
pub const REFERENCE_SEED: i64 = 1_234_567_890;

/// The settings the Paper reference container uses, applied to Plank. The whitelist is
/// off, as in the container (its image disables it unless asked).
pub fn reference_settings() -> ServerSettings {
    ServerSettings {
        online_mode: false,
        enforce_secure_profile: false,
        game_mode: GameMode::Survival,
        seed: REFERENCE_SEED,
        white_list: false,
        ..ServerSettings::default()
    }
}

/// The world configuration matching the Paper reference world, for a world in `dir`: level
/// name `world`, flat, no structures, deflate, and no pregeneration (chunks are generated as players need
/// them, which keeps startup fast). The seed is part of [`reference_settings`].
///
/// The nether and the end are off, as in every Paper throwaway (`PaperProps::dimensions`, D1):
/// only the overworld is loaded. [`with_dimensions`] turns both on, for the suites whose
/// Paper side runs with `PaperProps::with_dimensions`.
pub fn reference_world(dir: &Path) -> WorldConfig {
    WorldConfig {
        level_name: "world".to_owned(),
        level_type: "minecraft:flat".to_owned(),
        // The Paper side runs with `generate-structures=false` (see `PaperProps`).
        generate_structures: false,
        compression: RegionCompression::Zlib,
        io_threads: 2,
        pregen_radius: 0,
        pregen_threads: 1,
        // `allow-nether=false` and `settings.allow-end: false` on the Paper side.
        allow_nether: false,
        allow_end: false,
        ..WorldConfig::new(dir.to_path_buf())
    }
}

/// `config` with the nether and the end loaded (`allow-nether`, `allow-end`), like a Paper
/// throwaway started with `PaperProps::with_dimensions`.
#[must_use]
pub fn with_dimensions(config: WorldConfig) -> WorldConfig {
    WorldConfig {
        allow_nether: true,
        allow_end: true,
        ..config
    }
}

/// A world folder inside a temporary directory, deleted (with everything in it) on drop.
///
/// The temporary directory is the server folder; the world is its `world` subfolder for
/// [`TempWorld::empty`] or the fixture's name for [`TempWorld::from_fixture`].
#[derive(Debug)]
pub struct TempWorld {
    /// Removes the folder (and the world in it) when dropped.
    dir: TempDir,
    path: PathBuf,
}

/// Writes `eula.txt` with `eula=true` in a server folder: Plank refuses to start without
/// the agreement, exactly like the official server, so every test server folder accepts it.
pub fn accept_eula(server_dir: &Path) -> Result<()> {
    std::fs::write(server_dir.join("eula.txt"), "eula=true\n")
        .with_context(|| format!("writing eula.txt in {}", server_dir.display()))
}

impl TempWorld {
    /// An empty world folder: a server started on it creates a new world (R55).
    pub fn empty() -> Result<Self> {
        let dir = tempfile::tempdir().context("creating a temporary world folder")?;
        let path = dir.path().join("world");
        std::fs::create_dir(&path).with_context(|| format!("creating {}", path.display()))?;
        accept_eula(dir.path())?;
        Ok(Self { dir, path })
    }

    /// A private copy of the golden fixture world `tests/fixtures/26.3/worlds/<name>`
    /// (`flat` or `terrain`). Tests never open fixtures in place.
    pub fn from_fixture(name: &str) -> Result<Self> {
        let source = fixtures::path(&format!("worlds/{name}"));
        if !source.is_dir() {
            bail!("fixture world {} does not exist", source.display());
        }
        let dir = tempfile::tempdir().context("creating a temporary world folder")?;
        let path = dir.path().join(name);
        fixtures::copy_tree(&source, &path)?;
        accept_eula(dir.path())?;
        Ok(Self { dir, path })
    }

    /// A private copy of the world at `source` (the folder itself is the world).
    pub fn copy_from(source: &Path) -> Result<Self> {
        let dir = tempfile::tempdir().context("creating a temporary world folder")?;
        let name = source
            .file_name()
            .unwrap_or_else(|| std::ffi::OsStr::new("world"));
        let path = dir.path().join(name);
        fixtures::copy_tree(source, &path)?;
        accept_eula(dir.path())?;
        Ok(Self { dir, path })
    }

    /// The world folder.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The temporary server folder that holds the world folder.
    pub fn server_dir(&self) -> &Path {
        self.dir.path()
    }
}

/// An in-process Plank server running on a [`TempWorld`].
///
/// Dropping it stops the server first, then deletes the world (fields drop in declaration
/// order), so the folder is never removed under a running server. A dropped play packet fails
/// the test on drop or clean shutdown: it is a missing test hook or a wrong version mapping,
/// never a normal result.
pub struct PlankUnderTest {
    server: Option<RunningServer>,
    world: Option<TempWorld>,
}

#[allow(
    clippy::expect_used,
    reason = "both fields are present from construction until shutdown or drop takes them; an accessor call after that is a harness bug"
)]
impl PlankUnderTest {
    /// Sets `respawn_radius 0`, so a new player starts in the world spawn's column and not
    /// somewhere in the square around it, as the comparisons' movements and views need. The
    /// line is queued before any client that connects after this call. The harness does it
    /// for a new world; a world that has a `level.dat` keeps its stored rules (a world
    /// another server made, or a restart), and a suite that needs the centre there calls
    /// this itself.
    pub fn spawn_new_players_at_the_world_spawn(&self) {
        if let Some(server) = &self.server {
            server
                .server()
                .console_input()
                .submit("gamerule respawn_radius 0");
        }
    }

    fn server(&self) -> &RunningServer {
        self.server.as_ref().expect("the server is still running")
    }

    fn world(&self) -> &TempWorld {
        self.world.as_ref().expect("the world is still present")
    }

    /// The address the server listens on.
    pub fn local_addr(&self) -> SocketAddr {
        self.server().local_addr()
    }

    /// The world folder the server runs on.
    pub fn world_path(&self) -> &Path {
        self.world().path()
    }

    /// The server folder (it holds the world folder and the admin list files).
    pub fn server_dir(&self) -> &Path {
        self.world().server_dir()
    }

    /// The address of the remote console, when it was enabled ([`start_plank_launch`] with
    /// `rcon` set).
    pub fn rcon_addr(&self) -> Option<SocketAddr> {
        self.server().rcon_addr()
    }

    /// Clientbound play packets the version adapter dropped in this server.
    pub fn dropped_packets(&self) -> u64 {
        self.server().dropped_packets()
    }

    /// Stops the server cleanly (players saved, chunks and level written, lock released) and
    /// returns its world, for inspection or another start. A packet the version adapter could
    /// not translate fails the test here: a dropped packet is a missing test hook or a wrong
    /// version mapping, never a normal result.
    pub fn shutdown(mut self) -> TempWorld {
        let server = self.server.take().expect("the server is still running");
        let dropped = server.shutdown();
        assert_eq!(
            dropped, 0,
            "the server dropped {dropped} play packet(s) the version adapter could not translate"
        );
        self.world.take().expect("the world is still present")
    }
}

impl Drop for PlankUnderTest {
    fn drop(&mut self) {
        if let Some(server) = self.server.take() {
            let dropped = server.shutdown();
            if !std::thread::panicking() {
                assert_eq!(
                    dropped, 0,
                    "the server dropped {dropped} play packet(s) the version adapter could not translate"
                );
            }
        }
    }
}

/// The launch configuration [`start_plank_in`] uses: `config` with its folder replaced by
/// `world`'s, bound to an ephemeral port on 127.0.0.1, with the default `plank.toml` values.
/// For tests that call [`plank_server::launch_cancellable`] or expect [`launch`] to fail.
pub fn launch_config(
    world: &TempWorld,
    settings: ServerSettings,
    config: WorldConfig,
    compression_threshold: Option<usize>,
) -> Result<LaunchConfig> {
    launch_config_with(
        world,
        settings,
        config,
        compression_threshold,
        PlankConfig::default(),
    )
}

/// Like [`launch_config`], but with an explicit `plank.toml` configuration.
pub fn launch_config_with(
    world: &TempWorld,
    settings: ServerSettings,
    config: WorldConfig,
    compression_threshold: Option<usize>,
    plank: PlankConfig,
) -> Result<LaunchConfig> {
    Ok(LaunchConfig {
        settings,
        net: NetSettings {
            bind: "127.0.0.1:0".parse()?,
            compression_threshold,
            prevent_proxy_connections: false,
            accepts_transfers: false,
            proxy_protocol: plank.proxies.proxy_protocol,
            login_timeout: DEFAULT_LOGIN_TIMEOUT,
            // The reference servers run with the throttle off (`connection-throttle: -1`,
            // checked below), so the Plank side runs with it off too.
            connection_throttle: Duration::ZERO,
            max_connections: plank_net::DEFAULT_MAX_CONNECTIONS,
            max_connections_per_ip: plank_net::DEFAULT_MAX_CONNECTIONS_PER_IP,
            max_pending_connections: plank_net::DEFAULT_MAX_PENDING_CONNECTIONS,
            max_pending_connections_per_ip: plank_net::DEFAULT_MAX_PENDING_CONNECTIONS_PER_IP,
            game_version: plank.world.game_version,
            allowed_connection_ids: String::new(),
            log_ips: true,
            enable_status: true,
        },
        plank,
        world: WorldConfig {
            dir: world.path().to_path_buf(),
            ..config
        },
        server_dir: world.server_dir().to_path_buf(),
        world_container: None,
        level_name_from_cli: false,
        admin_dir: Some(world.server_dir().to_path_buf()),
        lists_left_out: Vec::new(),
        rcon: None,
        mojang_cache: Some(plank_mojang::testing::cache_dir()),
    })
}

/// Starts Plank in-process on `world` with `settings` and `config` (whose `dir` is replaced
/// by the world's folder), on an ephemeral port, with the default `plank.toml` values.
pub fn start_plank_in(
    world: TempWorld,
    settings: ServerSettings,
    config: WorldConfig,
    compression_threshold: Option<usize>,
) -> Result<PlankUnderTest> {
    start_plank_with(
        world,
        settings,
        config,
        compression_threshold,
        PlankConfig::default(),
    )
}

/// Like [`start_plank_in`], but with an explicit `plank.toml` configuration.
pub fn start_plank_with(
    world: TempWorld,
    settings: ServerSettings,
    config: WorldConfig,
    compression_threshold: Option<usize>,
    plank: PlankConfig,
) -> Result<PlankUnderTest> {
    let launch_config = launch_config_with(&world, settings, config, compression_threshold, plank)?;
    start_plank_launch(world, launch_config)
}

/// Starts Plank in-process on `world` with a complete launch configuration, for example one
/// from [`launch_config_with`] with the remote console enabled. The configuration's world and
/// admin folders should be `world`'s.
pub fn start_plank_launch(world: TempWorld, config: LaunchConfig) -> Result<PlankUnderTest> {
    // Asked before the launch writes one.
    let new_world = !config.world.dir.join("level.dat").exists();
    let server = launch(config)?;
    let plank = PlankUnderTest {
        server: Some(server),
        world: Some(world),
    };
    if new_world {
        plank.spawn_new_players_at_the_world_spawn();
    }
    Ok(plank)
}

/// Starts Plank in-process on a fresh, empty world with the reference settings
/// ([`reference_settings`], [`reference_world`]) on an ephemeral port.
pub fn start_plank(compression_threshold: Option<usize>) -> Result<PlankUnderTest> {
    start_plank_for_version(compression_threshold, plank_data::GameVersion::default())
}

/// Starts Plank in-process on a fresh, empty world speaking `version`.
pub fn start_plank_for_version(
    compression_threshold: Option<usize>,
    version: plank_data::GameVersion,
) -> Result<PlankUnderTest> {
    let world = TempWorld::empty()?;
    let config = reference_world(world.path());
    let mut plank = PlankConfig::default();
    plank.world.game_version = version;
    start_plank_with(
        world,
        reference_settings(),
        config,
        compression_threshold,
        plank,
    )
}

/// The Paper release the 26.4 mode is compared with: the canonical release of the mode.
pub const PAPER_26_4_RELEASE: &str = "26.4.1";

/// The Paper build of the 26.4.1 reference (a BETA build; bump deliberately with the suites
/// re-run).
pub const PAPER_26_4_BUILD: &str = "88";

/// Address of the 26.4 Paper reference server. The 26.4.1 references have ports, container
/// names and volumes of their own: a 26.4 reference of an older tree on the same host stays
/// as it is (a 26.4.1 server would replace it and convert its world).
pub const PAPER_26_4_ADDR: &str = "127.0.0.1:25570";

/// Address of the online-mode 26.4 Paper reference server (key exchange).
pub const PAPER_26_4_ONLINE_ADDR: &str = "127.0.0.1:25571";

/// Container name of the 26.4 Paper reference server.
pub const PAPER_26_4_CONTAINER: &str = "plank-paper-26-4-1";

/// Container name of the online-mode 26.4 Paper reference server.
pub const PAPER_26_4_ONLINE_CONTAINER: &str = "plank-paper-26-4-1-online";

/// Starts (or reuses) the Paper reference container and waits until it is healthy.
pub fn ensure_paper() -> Result<SocketAddr> {
    ensure_paper_at(&[], PAPER_ADDR, crate::paper::REFERENCE_CONTAINER)
}

/// Starts (or reuses) a separate Paper 26.4.1 reference container, pinned to build 88.
///
/// It uses its own compose project, container, volume and port, so a 26.3 reference can keep
/// running beside it.
pub fn ensure_paper_26_4() -> Result<SocketAddr> {
    ensure_paper_at(
        &[
            ("PAPER_VERSION", PAPER_26_4_RELEASE),
            ("PAPER_BUILD", PAPER_26_4_BUILD),
            ("PAPER_HOST_PORT", "25570"),
            ("PAPER_CONTAINER_NAME", PAPER_26_4_CONTAINER),
            ("PAPER_COMPOSE_PROJECT", "plank-reference-26-4-1"),
            ("PAPER_DATA_VOLUME", "plank-reference-26-4-1_paper-data"),
        ],
        PAPER_26_4_ADDR,
        PAPER_26_4_CONTAINER,
    )
}

/// Starts (or reuses) a separate online-mode Paper 26.4 reference, for the key exchange.
///
/// Without Mojang's session service the login cannot finish, but the server's key request and
/// its verification of the client's integrity digest run before authentication.
pub fn ensure_paper_26_4_online() -> Result<SocketAddr> {
    ensure_paper_at(
        &[
            ("PAPER_VERSION", PAPER_26_4_RELEASE),
            ("PAPER_BUILD", PAPER_26_4_BUILD),
            ("PAPER_HOST_PORT", "25571"),
            ("PAPER_CONTAINER_NAME", PAPER_26_4_ONLINE_CONTAINER),
            ("PAPER_COMPOSE_PROJECT", "plank-reference-26-4-1-online"),
            (
                "PAPER_DATA_VOLUME",
                "plank-reference-26-4-1-online_paper-data",
            ),
            ("PAPER_ONLINE_MODE", "TRUE"),
        ],
        PAPER_26_4_ONLINE_ADDR,
        PAPER_26_4_ONLINE_CONTAINER,
    )
}

/// The properties of a throwaway Paper 26.4: flat with the reference seed and spawn protection
/// off, with its runtime copied from the 26.4 reference container (so [`ensure_paper_26_4`]
/// must have started it). A throwaway rather than the shared reference gives every test a
/// fresh world, so blocks and inventories it changes do not leak into other tests.
pub fn paper_26_4_props(view_distance: u8) -> crate::paper::PaperProps {
    crate::paper::PaperProps::flat(view_distance)
        .with("spawn-protection", "0")
        // As on the Plank side (`reference_world`): the flat chunk is compared block by block.
        .with("generate-structures", "false")
        .with_runtime_container(PAPER_26_4_CONTAINER)
}

/// Serializes the start of one shared reference container across threads and test processes:
/// several 26.4 suites may call [`ensure_paper_26_4`] at the same time, and two
/// `docker compose up` runs for one container name race (Docker refuses the second create).
struct ContainerLock(std::fs::File);

impl ContainerLock {
    fn acquire(container: &str) -> Result<Self> {
        let dir = fixtures::target_dir().join("plank-paper-cache");
        std::fs::create_dir_all(&dir)?;
        let path = dir.join(format!(".lock-{container}"));
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .with_context(|| format!("opening {}", path.display()))?;
        file.lock()
            .with_context(|| format!("locking {}", path.display()))?;
        Ok(Self(file))
    }
}

impl Drop for ContainerLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// Whether the reference accepts quick reconnects, from the file its version reads.
#[derive(Debug, PartialEq, Eq)]
enum Throttle {
    Off,
    /// `paper-global.yml` has the key with another value; this is the file with it off.
    Stale(String),
    /// The file has no such key and `bukkit.yml` does not switch the throttle off.
    InBukkit,
}

/// The [`Throttle`] of a server with these two files. Paper 26.4 reads only
/// `misc.connection-throttle` of `config/paper-global.yml`; 26.3 has no such key there and
/// reads `settings.connection-throttle` of `bukkit.yml`.
fn throttle(global: &str, bukkit: &str) -> Throttle {
    match crate::paper::without_connection_throttle(global) {
        Some(off) if off == global => Throttle::Off,
        Some(off) => Throttle::Stale(off),
        None if bukkit.contains("connection-throttle: -1") => Throttle::Off,
        None => Throttle::InBukkit,
    }
}

/// Checks that the running reference `container` has its connection throttle off: several
/// tests share one reference and Paper's default 4 s throttle kicks quick reconnects. The
/// compose file copies docker/paper/config/bukkit.yml into the reference at every start, but
/// Paper 26.4 takes it over only when it first writes or upgrades `paper-global.yml`, so an
/// older volume can keep the default. Such a file is corrected in place and the container is
/// restarted once (`up` then waits until it is healthy again).
fn ensure_unthrottled(container: &str, up: impl Fn() -> Result<()>) -> Result<()> {
    let read = || -> Result<Throttle> {
        let file = |path: &str| {
            let script = format!("cat {path} 2>/dev/null || true");
            crate::paper::docker(["exec", container, "sh", "-c", &script])
                .with_context(|| format!("reading {path} of {container}"))
        };
        Ok(throttle(
            &file("/data/config/paper-global.yml")?,
            &file("/data/bukkit.yml")?,
        ))
    };
    let mut state = read()?;
    if let Throttle::Stale(off) = &state {
        println!("[paper] {container} throttles connections: correcting and restarting it");
        // Written through the existing file, so its owner stays the server's user.
        overwrite_in_container(container, "/data/config/paper-global.yml", off)?;
        // Long enough for the server to save its world before Docker kills it.
        crate::paper::docker(["restart", "-t", "120", container])
            .with_context(|| format!("restarting {container}"))?;
        up()?;
        state = read()?;
    }
    match state {
        Throttle::Off => Ok(()),
        Throttle::Stale(_) => bail!(
            "{container} still throttles connections: misc.connection-throttle of \
             /data/config/paper-global.yml is not -1 after a correction and a restart"
        ),
        Throttle::InBukkit => bail!(
            "{container} still throttles connections: no `connection-throttle: -1` in \
             /data/bukkit.yml, and /data/config/paper-global.yml has no such key"
        ),
    }
}

/// Replaces the contents of the file `path` (no quoting needed) of a running container.
fn overwrite_in_container(container: &str, path: &str, contents: &str) -> Result<()> {
    let mut child = Command::new("docker")
        .args(["exec", "-i", container, "sh", "-c", &format!("cat > {path}")])
        // As in `crate::paper::docker`: keeps `/data/...` as written under Git Bash.
        .env("MSYS_NO_PATHCONV", "1")
        .stdin(Stdio::piped())
        .spawn()
        .context("running docker (is Docker installed and on PATH?)")?;
    child
        .stdin
        .take()
        .context("docker exec has no standard input")?
        .write_all(contents.as_bytes())
        .with_context(|| format!("writing {path} of {container}"))?;
    let status = child.wait()?;
    if !status.success() {
        bail!("writing {path} of {container} failed with {status}");
    }
    Ok(())
}

fn ensure_paper_at(env: &[(&str, &str)], address: &str, container: &str) -> Result<SocketAddr> {
    let _lock = ContainerLock::acquire(container)?;
    let compose = fixtures::workspace_root()
        .join("docker")
        .join("paper")
        .join("compose.yml");
    let up = || -> Result<()> {
        let status = Command::new("docker")
            .envs(env.iter().copied())
            .args(["compose", "-f"])
            .arg(&compose)
            .args(["up", "-d", "--wait", "--wait-timeout", "600"])
            .status()
            .context("running docker compose (is Docker running?)")?;
        if !status.success() {
            bail!("docker compose up failed with {status}");
        }
        Ok(())
    };
    up()?;
    ensure_unthrottled(container, up)?;
    let addr: SocketAddr = address.parse()?;
    let deadline = Instant::now() + Duration::from_secs(120);
    while std::net::TcpStream::connect_timeout(&addr, Duration::from_secs(2)).is_err() {
        if Instant::now() > deadline {
            bail!("Paper did not open {addr}");
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    // Minecraft 26.x replaced the `spawn-animals`/`spawn-monsters`/`spawn-npcs` properties
    // with game rules, so the compose environment no longer stops mob spawning; monsters near
    // spawn kill test players and creepers crater the terrain the M2 tests compare. The rules
    // persist in the world, so setting them on every start is idempotent.
    for rule in [
        "gamerule spawn_monsters false",
        "gamerule spawn_mobs false",
        "gamerule mob_griefing false",
    ] {
        crate::paper::reference_rcon(container, rule)
            .with_context(|| format!("`{rule}` on the Paper reference"))?;
    }
    Ok(addr)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_worlds_are_empty_folders_removed_on_drop() {
        let world = TempWorld::empty().unwrap();
        let path = world.path().to_path_buf();
        assert!(path.is_dir());
        assert_eq!(std::fs::read_dir(&path).unwrap().count(), 0);
        assert_eq!(path.parent(), Some(world.server_dir()));
        drop(world);
        assert!(!path.exists());
    }

    #[test]
    fn fixture_worlds_are_private_copies() {
        let world = TempWorld::from_fixture("flat").unwrap();
        assert!(world.path().join("level.dat").is_file());
        assert_ne!(world.path(), fixtures::path("worlds/flat"));
        assert!(TempWorld::from_fixture("no_such_world").is_err());
    }

    #[test]
    fn the_container_lock_serializes_threads() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let name = format!("plank-lock-test-{}", std::process::id());
        let active = AtomicUsize::new(0);
        let peak = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    let _lock = ContainerLock::acquire(&name).unwrap();
                    let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                    peak.fetch_max(now, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(20));
                    active.fetch_sub(1, Ordering::SeqCst);
                });
            }
        });
        assert_eq!(
            peak.load(Ordering::SeqCst),
            1,
            "two threads held the container lock at once"
        );
    }

    #[test]
    fn the_throttle_is_read_from_the_file_the_version_uses() {
        let bukkit = "settings:\n  connection-throttle: -1\n";
        let stale = "misc:\n  connection-throttle: 4000\n";
        let off = "misc:\n  connection-throttle: -1\n";
        // 26.4: `bukkit.yml` does not count.
        assert_eq!(throttle(stale, bukkit), Throttle::Stale(off.to_owned()));
        assert_eq!(throttle(off, ""), Throttle::Off);
        // 26.3 has no such key.
        let without = "misc:\n  enable-nether: true\n";
        assert_eq!(throttle(without, bukkit), Throttle::Off);
        assert_eq!(throttle(without, ""), Throttle::InBukkit);
    }

    #[test]
    fn reference_world_config() {
        let config = reference_world(Path::new("w"));
        assert_eq!(config.dir, Path::new("w"));
        assert_eq!(config.level_name, "world");
        assert!(plank_server::is_flat_level_type(&config.level_type));
        assert_eq!(config.compression, RegionCompression::Zlib);
        assert_eq!(config.pregen_radius, 0);
        assert_eq!(reference_settings().seed, REFERENCE_SEED);
    }

    #[test]
    fn launch_config_uses_the_world_folder() {
        let world = TempWorld::empty().unwrap();
        let config = launch_config(
            &world,
            reference_settings(),
            reference_world(Path::new("elsewhere")),
            Some(256),
        )
        .unwrap();
        assert_eq!(config.world.dir, world.path());
        assert_eq!(config.net.compression_threshold, Some(256));
        assert_eq!(config.net.bind.port(), 0);
    }

    #[test]
    fn launch_config_with_carries_plank_and_net_settings() {
        let world = TempWorld::empty().unwrap();
        let plank = PlankConfig {
            auth: plank_config::AuthConfig {
                discovery_url: Some("https://example.invalid/discovery".to_owned()),
            },
            ..PlankConfig::default()
        };
        let config = launch_config_with(
            &world,
            reference_settings(),
            reference_world(Path::new("elsewhere")),
            Some(128),
            plank.clone(),
        )
        .unwrap();
        assert_eq!(config.plank, plank);
        assert_eq!(config.net.login_timeout, DEFAULT_LOGIN_TIMEOUT);
        assert_eq!(config.net.login_timeout, Duration::from_secs(30));
        assert!(!config.net.prevent_proxy_connections);
        assert!(!config.net.accepts_transfers);
        assert_eq!(config.world.dir, world.path());
        assert_eq!(config.net.compression_threshold, Some(128));
    }
}
