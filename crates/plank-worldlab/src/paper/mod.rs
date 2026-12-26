//! Throwaway Paper 26.3 containers (itzg image) and `worldlab paper-gen`.
//!
//! Every container is created with `docker create` and started with `docker start` (never
//! compose): name `plank-worldlab-<n>` (smallest free `n`), label [`LABEL`]`=1` plus the owner
//! labels [`LABEL_PID`] (this process), [`LABEL_STARTED`] and, with `keep_container`,
//! [`LABEL_KEEP`]; a fresh anonymous volume for `/data`; and free host ports `>= 25600` for the
//! game (25565) and RCON (25575), published on `127.0.0.1` only (the offline game and the RCON
//! console are not reachable from the network). Between the two, the Paper runtime and the
//! Chunky plugin are copied in (one tar stream, see [`runtime`]), so the container starts
//! without network access. The container is tracked by the id `docker create` prints, so a
//! name reused by another run is never touched, and removed with `docker rm -f -v` (container
//! and anonymous volume) unless `keep_container` is set. The long-lived containers in
//! [`PROTECTED`] are never touched, whatever their labels.
//!
//! Leftovers: a running container is registered with [`crate::interrupt`] (removed on Ctrl+C);
//! every [`PaperContainer::start`] first removes labelled containers whose owner process is
//! gone (unless kept); [`cleanup`] removes the rest, skipping containers whose owner is still
//! running unless forced; and the server stops itself after two hours without players (itzg
//! autostop), so an orphan does not keep a JVM running forever.
//!
//! See `DESIGN.md` of the world lab for the environment variables and the procedure. Notes
//! from real runs (Paper 26.3 builds 252 and 256, itzg `java25`):
//!
//! * from the runtime cache a container is ready about 15 s after `docker create` (the image's
//!   init about 5 s, Paper's boot about 9 s); downloading Paper, Chunky and the image's default
//!   configuration took about 50 s (`TYPE=PAPER`, still used without a cache);
//! * readiness is Paper's `Done (...)! For help` line, read from `docker logs --follow` as it
//!   is written ([`DoneWatch`]), then the game port and an RCON login; the container has no
//!   health check;
//! * the overworld lives in `/data/world/dimensions/minecraft/overworld/region`;
//! * the first RCON `version` only answers `Checking version, please wait...` (and asks
//!   Paper's update service); the version line is taken from the startup log
//!   (`This server is running Paper version ...`), RCON only when the log lacks it;
//! * `save-all flush` answers `Saving the game (this may take a moment!)Saved the game`.
//!
//! A [`PaperContainer`] removes its container when dropped (best effort), so errors and panics
//! do not leak containers.
//!
//! **Owner: WP-A.** Private fields and child modules are yours; the public API is shared.

pub mod pregen;
pub mod runtime;

/// The synchronous Source RCON client, shared with the test kit (it lives in
/// [`plank_testkit::rcon`] so differential tests can drive Paper and Plank with it too).
pub mod rcon {
    pub use plank_testkit::rcon::*;
}

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail, ensure};
use plank_anvil::RegionCompression;
use plank_testkit::paper::{DoneEvent, DoneWatch, TarPlan};
use plank_types::ChunkPos;

use crate::anvil::{self, RegionFile};
use crate::model::ChunkCoord;
use crate::paper::rcon::Rcon;
use crate::paper::runtime::{SERVER_UID, Source};
use crate::report::PaperRunInfo;
use crate::settings::{PaperGenOptions, PaperOptions, PregenStrategy, WorldSpec};

/// Docker label carried by every world lab container.
pub const LABEL: &str = "plank.worldlab";
/// Label with the id of the process that created the container.
pub const LABEL_PID: &str = "plank.worldlab.pid";
/// Label with the creation time (Unix seconds).
pub const LABEL_STARTED: &str = "plank.worldlab.started";
/// Label of a container kept on purpose (`--keep-container`): never reaped automatically.
pub const LABEL_KEEP: &str = "plank.worldlab.keep";
/// Seconds without players after which an orphaned server stops itself (itzg autostop; far
/// longer than any run, which always has a player or an RCON-driven pregeneration well
/// below it).
const AUTOSTOP_SECONDS: u32 = 7200;
/// Container name prefix.
pub const NAME_PREFIX: &str = "plank-worldlab-";
/// Containers the world lab must never stop or remove.
pub const PROTECTED: [&str; 2] = ["plank-paper-reference", "plank-paper-terrain"];
/// First host port tried.
pub const FIRST_HOST_PORT: u16 = 25_600;
/// Metadata file written next to the copied world by `paper-gen`.
pub const META_FILE: &str = "worldlab-paper.json";

/// Game port inside the container.
const GAME_PORT: u16 = 25_565;
/// RCON port inside the container.
const RCON_PORT: u16 = 25_575;
/// The server directory inside the container.
const DATA_DIR: &str = "/data";
/// How often `wait_ready` retries the game port and RCON after Paper's `Done` line, and how
/// often `stop` polls the container.
const POLL: Duration = Duration::from_millis(250);
/// How long the game port and RCON may take to answer after Paper's `Done` line.
const PORTS_TIMEOUT: Duration = Duration::from_secs(30);
/// Connect timeout of one readiness RCON login (a port without a listener behind it must not
/// stall the wait).
const RCON_PROBE_TIMEOUT: Duration = Duration::from_secs(10);
/// How often a waiting start prints that it is still waiting.
const PROGRESS_EVERY: Duration = Duration::from_secs(30);
/// RCON connect and read timeout (`save-all flush` of a large square takes a while).
const RCON_TIMEOUT: Duration = Duration::from_secs(120);
/// How long `stop` waits for the server to exit before `docker stop`.
const STOP_TIMEOUT: Duration = Duration::from_secs(120);
/// Log lines included in startup errors.
const LOG_TAIL: usize = 60;
/// Container creation attempts (a parallel run may take the chosen name or ports first).
const START_ATTEMPTS: usize = 5;
/// Prefix of Paper's version line (startup log and `version` reply).
const VERSION_MARKER: &str = "This server is running ";

/// A running throwaway Paper container.
#[derive(Debug)]
pub struct PaperContainer {
    name: String,
    /// The id `docker create` printed: every docker command uses it, never the name.
    id: String,
    game_port: u16,
    rcon_port: u16,
    rcon_password: String,
    options: PaperOptions,
    /// The world it was created for (reported by [`PaperContainer::info`]).
    world: WorldSpec,
    /// Whether the Chunky plugin was requested.
    with_chunky: bool,
    /// Where the server came from (`cache` or `download`, see [`runtime`]).
    source: &'static str,
    /// The Paper build when known before start-up (from the runtime cache).
    build: Option<String>,
    /// The RCON connection, opened lazily and reopened once when broken.
    rcon: Mutex<Option<Rcon>>,
    /// Cached `paper_version`.
    version: Mutex<Option<String>>,
    /// Set once the container is gone (or deliberately kept), so `Drop` does nothing.
    removed: bool,
}

/// Why a container did not become ready.
enum ReadyError {
    /// The container exited or died during startup; carries the log tail.
    Exited(String),
    /// Anything else (timeout, docker failure).
    Failed(anyhow::Error),
}

impl From<ReadyError> for anyhow::Error {
    fn from(error: ReadyError) -> Self {
        match error {
            ReadyError::Exited(tail) => {
                anyhow!("the Paper container exited during startup; last log lines:\n{tail}")
            }
            ReadyError::Failed(e) => e,
        }
    }
}

impl PaperContainer {
    /// Creates a container for `world`, copies the Paper runtime into it (unless it downloads
    /// Paper, see [`runtime`]) and starts it; returns once `docker start` succeeded (see
    /// [`PaperContainer::wait_ready`]). `with_chunky` adds the Chunky plugin.
    pub fn start(world: &WorldSpec, options: &PaperOptions, with_chunky: bool) -> Result<Self> {
        let password = format!(
            "worldlab-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.subsec_nanos())
        );
        reap_orphans();
        let source = Source::choose(options, with_chunky);
        let plan = source.plan()?;
        let mut skip_names = BTreeSet::new();
        let mut skip_ports = BTreeSet::new();
        let mut last_error = None;
        for _ in 0..START_ATTEMPTS {
            let existing: BTreeSet<String> = docker_ok(["ps", "-a", "--format", "{{.Names}}"])?
                .lines()
                .map(|l| l.trim().to_owned())
                .collect();
            let name = pick_name(&existing, &skip_names);
            let mut taken = published_ports(&docker_ok(["ps", "--format", "{{.Ports}}"])?);
            taken.extend(&skip_ports);
            let [game_port, rcon_port] = pick_ports(&taken)?;
            let args = create_args(
                &name,
                game_port,
                rcon_port,
                &password,
                world,
                options,
                with_chunky,
                &source,
            );
            let output = docker_raw(&args)?;
            if !output.status.success() {
                let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
                if stderr.contains("is already in use") && stderr.contains("container name") {
                    // Someone else's container took the name in between: never remove it.
                    skip_names.insert(name);
                    last_error = Some(stderr);
                    continue;
                }
                bail!("`docker create` for {name} failed: {stderr}");
            }
            let id = container_id(&String::from_utf8_lossy(&output.stdout))
                .unwrap_or_else(|| name.clone());
            if !options.keep_container {
                crate::interrupt::register_container(&id, &name);
            }
            let output = match copy_and_start(&id, plan.as_ref()) {
                Ok(output) if output.status.success() => {
                    println!(
                        "[paper] started {name} (game 127.0.0.1:{game_port}, rcon {rcon_port}, {}, Paper from the {})",
                        options.image,
                        if plan.is_some() {
                            "runtime cache"
                        } else {
                            "network"
                        }
                    );
                    return Ok(Self {
                        name,
                        id,
                        game_port,
                        rcon_port,
                        rcon_password: password,
                        options: options.clone(),
                        world: world.clone(),
                        with_chunky,
                        source: source.label(),
                        build: source.build().map(str::to_owned),
                        rcon: Mutex::new(None),
                        version: Mutex::new(None),
                        removed: false,
                    });
                }
                Ok(output) => output,
                Err(e) => {
                    crate::interrupt::unregister_container(&id);
                    remove_owned(&id).ok();
                    return Err(e.context(format!("starting {name}")));
                }
            };
            // The container exists but did not start: remove it and maybe try other ports.
            crate::interrupt::unregister_container(&id);
            remove_owned(&id).ok();
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
            if !is_port_conflict(&stderr) {
                bail!("`docker start` for {name} failed: {stderr}");
            }
            skip_ports.extend([game_port, rcon_port]);
            last_error = Some(stderr);
        }
        bail!(
            "could not start a Paper container after {START_ATTEMPTS} attempts: {}",
            last_error.unwrap_or_default()
        )
    }

    /// Waits until Paper logged `Done (...)! For help` and the game and RCON ports answer;
    /// fails early with the log tail if the container exits.
    pub fn wait_ready(&self) -> Result<()> {
        self.wait_ready_detailed().map_err(anyhow::Error::from)
    }

    fn wait_ready_detailed(&self) -> Result<(), ReadyError> {
        let started = Instant::now();
        let timeout = self.options.startup_timeout;
        let not_ready = |problem: &str| {
            let tail = self.log_tail(LOG_TAIL).unwrap_or_else(|e| format!("{e:#}"));
            ReadyError::Failed(anyhow!(
                "{} not ready after {:.0} s ({problem}); last log lines:\n{tail}",
                self.name,
                started.elapsed().as_secs_f64()
            ))
        };
        let mut watch = DoneWatch::follow(&self.id).map_err(ReadyError::Failed)?;
        let mut refollows = 0;
        loop {
            let left = timeout.saturating_sub(started.elapsed());
            match watch.next(left.min(PROGRESS_EVERY)) {
                DoneEvent::Done => break,
                DoneEvent::Stopped => {
                    let (status, _) = self.state().map_err(ReadyError::Failed)?;
                    if status == "exited" || status == "dead" {
                        let tail = self.log_tail(LOG_TAIL).unwrap_or_else(|e| format!("{e:#}"));
                        return Err(ReadyError::Exited(tail));
                    }
                    // `docker logs` ended although the container runs: follow it again.
                    if status == "running" && refollows < 3 {
                        refollows += 1;
                        watch = DoneWatch::follow(&self.id).map_err(ReadyError::Failed)?;
                        continue;
                    }
                    return Err(not_ready(&format!("the log ended, status {status}")));
                }
                DoneEvent::Pending if started.elapsed() >= timeout => {
                    return Err(not_ready("no `Done` line"));
                }
                DoneEvent::Pending => println!(
                    "[paper] waiting for {} ({:.0} s, no `Done` line yet)",
                    self.name,
                    started.elapsed().as_secs_f64()
                ),
            }
        }
        drop(watch);
        let ports_deadline = Instant::now() + PORTS_TIMEOUT;
        loop {
            let problem =
                if TcpStream::connect_timeout(&self.game_addr(), Duration::from_secs(2)).is_err() {
                    "game port closed".to_owned()
                } else {
                    match Rcon::connect(self.rcon_addr(), &self.rcon_password, RCON_PROBE_TIMEOUT) {
                        Ok(mut rcon) => {
                            rcon.set_timeout(RCON_TIMEOUT).map_err(ReadyError::Failed)?;
                            *lock(&self.rcon) = Some(rcon);
                            println!(
                                "[paper] {} ready after {:.1} s",
                                self.name,
                                started.elapsed().as_secs_f64()
                            );
                            return Ok(());
                        }
                        Err(e) => format!("RCON: {e:#}"),
                    }
                };
            if Instant::now() >= ports_deadline {
                return Err(not_ready(&problem));
            }
            thread::sleep(POLL);
        }
    }

    /// [`PaperContainer::start`] + [`PaperContainer::wait_ready`], removing the container if
    /// it never becomes ready.
    pub fn start_ready(
        world: &WorldSpec,
        options: &PaperOptions,
        with_chunky: bool,
    ) -> Result<Self> {
        let container = Self::start(world, options, with_chunky)?;
        container.wait_ready()?;
        Ok(container)
    }

    /// Container name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Host address of the game port (`127.0.0.1:<port>`).
    pub fn game_addr(&self) -> SocketAddr {
        SocketAddr::from(([127, 0, 0, 1], self.game_port))
    }

    /// Host address of the RCON port.
    pub fn rcon_addr(&self) -> SocketAddr {
        SocketAddr::from(([127, 0, 0, 1], self.rcon_port))
    }

    /// Runs a console command over RCON and returns its reply.
    pub fn command(&self, command: &str) -> Result<String> {
        let mut rcon = lock(&self.rcon);
        let mut last_error = None;
        for _ in 0..2 {
            if rcon.is_none() {
                match Rcon::connect(self.rcon_addr(), &self.rcon_password, RCON_TIMEOUT) {
                    Ok(connection) => *rcon = Some(connection),
                    Err(e) => {
                        last_error = Some(e);
                        continue;
                    }
                }
            }
            let Some(connection) = rcon.as_mut() else {
                continue;
            };
            match connection.command(command) {
                Ok(reply) => return Ok(reply),
                Err(e) => {
                    // A broken connection: reopen it once.
                    *rcon = None;
                    last_error = Some(e);
                }
            }
        }
        Err(last_error
            .unwrap_or_else(|| anyhow!("no RCON connection"))
            .context(format!("RCON `{command}` on {}", self.name)))
    }

    /// `docker logs` (stdout and stderr) since the container started.
    pub fn logs(&self) -> Result<String> {
        let output = docker_raw(["logs", self.id.as_str()])?;
        ensure!(
            output.status.success(),
            "`docker logs {}` failed: {}",
            self.name,
            String::from_utf8_lossy(&output.stderr).trim()
        );
        let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
        text.push_str(&String::from_utf8_lossy(&output.stderr));
        Ok(text)
    }

    /// The last `lines` log lines.
    fn log_tail(&self, lines: usize) -> Result<String> {
        let output = docker_raw([
            "logs",
            "--tail",
            lines.to_string().as_str(),
            self.id.as_str(),
        ])?;
        let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
        text.push_str(&String::from_utf8_lossy(&output.stderr));
        Ok(text)
    }

    /// The server version line: from the startup log (`This server is running Paper version
    /// ...`), else from `version` over RCON (which also asks Paper's update service).
    pub fn paper_version(&self) -> Result<String> {
        if let Some(version) = lock(&self.version).clone() {
            return Ok(version);
        }
        let mut version = parse_version(&self.logs()?);
        // The first `version` only starts an asynchronous check; a later one answers.
        for attempt in 0..4 {
            if version.is_some() {
                break;
            }
            if attempt > 0 {
                thread::sleep(Duration::from_secs(1));
            }
            version = parse_version(&self.command("version")?);
        }
        let version = version.with_context(|| format!("no version line from {}", self.name))?;
        *lock(&self.version) = Some(version.clone());
        Ok(version)
    }

    /// `save-all flush`, waiting for it to complete.
    pub fn save_all(&self) -> Result<()> {
        let reply = self.command("save-all flush")?;
        ensure!(
            reply.contains("Saved the game"),
            "`save-all flush` on {} answered: {reply}",
            self.name
        );
        Ok(())
    }

    /// Copies a dimension's `region` directory out of the running container into `dest`
    /// (for polling); returns the copied directory.
    pub fn copy_region_dir(&self, dimension: &str, dest: &Path) -> Result<PathBuf> {
        let dest = std::path::absolute(dest)?;
        if dest.exists() {
            fs::remove_dir_all(&dest)
                .with_context(|| format!("removing the old copy {}", dest.display()))?;
        }
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut sources = vec![region_path_in_container(dimension)];
        if dimension == crate::settings::OVERWORLD {
            sources.push(format!("{DATA_DIR}/world/region"));
        }
        for source in &sources {
            let output = docker_raw([
                OsStr::new("cp"),
                OsStr::new(&format!("{}:{source}", self.id)),
                dest.as_os_str(),
            ])?;
            if output.status.success() {
                return Ok(dest);
            }
            let stderr = String::from_utf8_lossy(&output.stderr);
            if !is_missing_path(&stderr) {
                bail!(
                    "`docker cp {}:{source}` failed: {}",
                    self.name,
                    stderr.trim()
                );
            }
        }
        // Nothing saved yet: an empty directory.
        fs::create_dir_all(&dest)?;
        Ok(dest)
    }

    /// Saves and stops the server (RCON `stop`), waiting until the container exited.
    pub fn stop(&self) -> Result<()> {
        if self.state()?.0 == "running" {
            // The server closes the connection while stopping: the reply may be lost.
            self.command("stop").ok();
            *lock(&self.rcon) = None;
        }
        let started = Instant::now();
        loop {
            let (status, _) = self.state()?;
            if status == "exited" || status == "dead" {
                return Ok(());
            }
            if started.elapsed() >= STOP_TIMEOUT {
                println!(
                    "[paper] {} did not stop within {} s; docker stop",
                    self.name,
                    STOP_TIMEOUT.as_secs()
                );
                docker_ok(["stop", "-t", "60", self.id.as_str()])?;
                return Ok(());
            }
            thread::sleep(POLL);
        }
    }

    /// Copies `/data/world` to `dest/world` (works on a stopped container); returns that path.
    pub fn copy_world(&self, dest: &Path) -> Result<PathBuf> {
        let dest = std::path::absolute(dest)?;
        fs::create_dir_all(&dest)?;
        let world = dest.join("world");
        ensure!(
            !world.exists(),
            "{} already exists; use an empty output directory",
            world.display()
        );
        docker_ok([
            OsStr::new("cp"),
            OsStr::new(&format!("{}:{DATA_DIR}/world", self.id)),
            dest.as_os_str(),
        ])?;
        ensure!(
            world.is_dir(),
            "docker cp did not produce {}",
            world.display()
        );
        Ok(world)
    }

    /// Facts for the report (name, image, ports, version if known).
    pub fn info(&self) -> PaperRunInfo {
        let mut info = PaperRunInfo {
            container: self.name.clone(),
            image: self.options.image.clone(),
            paper_version: lock(&self.version).clone(),
            ..PaperRunInfo::default()
        };
        let world = &self.world;
        let details = [
            ("minecraft_version", self.options.version.clone()),
            (
                "paper_build",
                self.build
                    .clone()
                    .or_else(|| self.options.paper_build.clone())
                    .unwrap_or_else(|| "latest".to_owned()),
            ),
            ("paper_source", self.source.to_owned()),
            ("game_port", self.game_port.to_string()),
            ("rcon_port", self.rcon_port.to_string()),
            ("view_distance", self.options.view_distance.to_string()),
            ("memory", self.options.memory.clone()),
            ("level_type", world.level_type.server_property().to_owned()),
            ("seed", world.seed.to_string()),
            ("generate_structures", world.structures.to_string()),
            ("chunky", self.with_chunky.to_string()),
            ("kept", self.options.keep_container.to_string()),
        ];
        info.details = details
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v))
            .collect();
        if let Some(settings) = &world.generator_settings {
            info.details
                .insert("generator_settings".to_owned(), settings.clone());
        }
        info
    }

    /// Removes the container and its anonymous volume (unless `keep_container`).
    pub fn remove(mut self) -> Result<()> {
        self.removed = true;
        crate::interrupt::unregister_container(&self.id);
        if self.options.keep_container {
            println!(
                "[paper] keeping {} (game {}, rcon {} password {}); remove it with `worldlab paper-cleanup`",
                self.name,
                self.game_addr(),
                self.rcon_port,
                self.rcon_password
            );
            return Ok(());
        }
        remove_owned(&self.id)?;
        println!("[paper] removed {}", self.name);
        Ok(())
    }

    /// `(State.Status, State.Health.Status)`; health is empty without a health check.
    fn state(&self) -> Result<(String, String)> {
        let text = docker_ok([
            "inspect",
            "-f",
            "{{.State.Status}} {{if .State.Health}}{{.State.Health.Status}}{{end}}",
            self.id.as_str(),
        ])?;
        let mut parts = text.split_whitespace();
        Ok((
            parts.next().unwrap_or_default().to_owned(),
            parts.next().unwrap_or_default().to_owned(),
        ))
    }
}

impl Drop for PaperContainer {
    fn drop(&mut self) {
        if self.removed {
            return;
        }
        crate::interrupt::unregister_container(&self.id);
        if self.options.keep_container {
            println!("[paper] keeping {} (--keep-container)", self.name);
        } else if let Err(e) = remove_owned(&self.id) {
            eprintln!("[paper] could not remove {}: {e:#}", self.name);
        } else {
            println!("[paper] removed {}", self.name);
        }
    }
}

/// What `paper-gen` produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaperGenOutcome {
    /// The copied world (`<out>/world`).
    pub world_dir: PathBuf,
    /// Facts for the report (also written to `<out>/worldlab-paper.json`).
    pub info: PaperRunInfo,
}

/// The square Paper pregenerates for `world`: the compared square, plus one ring in a debug
/// world.
///
/// Moonrise lights a chunk from its own light sources and pulls light only from neighbours
/// that are already lit, so a chunk just outside the pregenerated square (generated far
/// enough for its neighbour's light step, never lit itself) sends none of its light into the
/// edge of the square. Plank's pregeneration lights the edge with its whole neighbourhood,
/// like the in-process generator (square plus one ring). The debug world is the one level
/// whose light is compared exactly and that has light sources (fire at x = 53..57 lights the
/// edge of a radius-2 square), so Paper lights one more ring there: light from two rings out
/// is at least 17 blocks away and cannot reach the square.
pub fn pregeneration_square(world: &WorldSpec) -> WorldSpec {
    let mut square = world.clone();
    if world.level_type == crate::settings::LevelType::Debug {
        square.radius = square.radius.saturating_add(1);
    }
    square
}

/// `worldlab paper-gen`: start, pregenerate, flush, stop, copy, remove.
pub fn paper_gen(options: &PaperGenOptions) -> Result<PaperGenOutcome> {
    let started = Instant::now();
    let world = &options.world;
    let out = std::path::absolute(&options.out)?;
    fs::create_dir_all(&out).with_context(|| format!("creating {}", out.display()))?;
    ensure!(
        !out.join("world").exists(),
        "{} already exists; use an empty output directory",
        out.join("world").display()
    );
    let mut strategy = options.pregen;
    if options.dimension != crate::settings::OVERWORLD {
        strategy = PregenStrategy::Forceload;
    }
    let with_chunky = strategy != PregenStrategy::Forceload;
    println!(
        "[paper-gen] {} {} seed {} radius {} around chunk {} ({} chunks), pregen {strategy:?}",
        options.dimension,
        world.level_type.server_property(),
        world.seed,
        world.radius,
        world.center,
        world.chunk_count()
    );
    let first = PaperContainer::start(world, &options.paper, with_chunky)?;
    let container = match first.wait_ready_detailed() {
        Ok(()) => first,
        Err(ReadyError::Exited(tail)) if strategy == PregenStrategy::Auto && with_chunky => {
            println!(
                "[paper-gen] {} exited during startup with Chunky; retrying without it. Log tail:\n{tail}",
                first.name()
            );
            first.remove()?;
            strategy = PregenStrategy::Forceload;
            PaperContainer::start_ready(world, &options.paper, false)?
        }
        Err(e) => return Err(e.into()),
    };
    let ready_seconds = started.elapsed().as_secs_f64();
    match container.paper_version() {
        Ok(version) => println!("[paper-gen] {version}"),
        Err(e) => println!("[paper-gen] version unknown: {e:#}"),
    }

    let scratch = out.join(".scratch");
    let square = pregeneration_square(world);
    let generated =
        pregen::pregenerate(&container, &square, &options.dimension, strategy, &scratch);
    fs::remove_dir_all(&scratch).ok();
    let pregen = generated?;
    println!(
        "[paper-gen] pregenerated with {} in {:.1} s: {} of {} chunks full",
        pregen.strategy, pregen.seconds, pregen.chunks_full, pregen.chunks_requested
    );
    if pregen.chunks_full < pregen.chunks_requested {
        println!(
            "[paper-gen] warning: {} chunks of the square are not full",
            pregen.chunks_requested - pregen.chunks_full
        );
    }
    container.save_all()?;
    container.stop()?;
    let world_dir = container.copy_world(&out)?;
    println!("[paper-gen] world copied to {}", world_dir.display());

    let mut info = container.info();
    info.pregen = Some(pregen.strategy.clone());
    info.chunks_requested = pregen.chunks_requested;
    info.chunks_full = pregen.chunks_full;
    info.world_dir = Some(world_dir.clone());
    info.details
        .insert("ready_seconds".to_owned(), format!("{ready_seconds:.1}"));
    info.details.insert(
        "pregen_seconds".to_owned(),
        format!("{:.1}", pregen.seconds),
    );
    info.details.insert(
        "total_seconds".to_owned(),
        format!("{:.1}", started.elapsed().as_secs_f64()),
    );
    let meta = serde_json::json!({ "spec": world, "paper": info });
    fs::write(out.join(META_FILE), serde_json::to_string_pretty(&meta)?)
        .with_context(|| format!("writing {}", out.join(META_FILE).display()))?;
    container.remove()?;
    Ok(PaperGenOutcome { world_dir, info })
}

/// Paper's own light for the blocks of the world in `world_dir`: a copy without any light is
/// given to a new server, which lights every chunk of `square` again with its ticks frozen, and
/// the saved result is copied to `<out>/world`. Loading a chunk still finishes what its
/// generation left to do (water flows one step, bubble columns form), so a few blocks can
/// differ from the first save: compare light with the blocks of the returned world.
///
/// Paper can save a freshly generated chunk with light that its next relight corrects, so a
/// comparison of light takes this world as Paper's side.
pub fn relight_by_paper(
    world_dir: &Path,
    square: &WorldSpec,
    dimension: &str,
    options: &PaperOptions,
    out: &Path,
) -> Result<PathBuf> {
    let out = std::path::absolute(out)?;
    let unlit = out.join("unlit");
    copy_dir(world_dir, &unlit)?;
    strip_region_light(&anvil::region_dir(&unlit, dimension))?;

    // The server makes its `world` directory first; the unlit world then replaces it.
    let container = PaperContainer::start_ready(square, options, false)?;
    container.stop()?;
    // As one archive owned by the server's user: files a plain `docker cp` writes belong to
    // root and the server could not save them.
    let mut plan = TarPlan::new(SERVER_UID, SERVER_UID);
    plan.add_tree(&unlit, "world", &|_| true)?;
    plan.copy_into(&container.id, DATA_DIR)
        .context("copying the unlit world into the container")?;
    let mut chunks = Vec::new();
    let radius = i32::try_from(square.radius).context("the square's radius")?;
    for x in square.center.x - radius..=square.center.x + radius {
        for z in square.center.z - radius..=square.center.z + radius {
            chunks.push(ChunkCoord::new(x, z));
        }
    }
    // Read back from the stopped server: a copy that did not take effect would leave the
    // first light to be compared again.
    let staged = container.copy_region_dir(dimension, &out.join("staged"))?;
    ensure_unlit(&staged, &chunks)?;
    ensure_same_files(&anvil::region_dir(&unlit, dimension), &staged)?;
    docker_ok(["start", container.id.as_str()])?;
    // The log still holds the first start's `Done` line: wait for the console to answer.
    let started = Instant::now();
    while let Err(e) = container.command("list") {
        ensure!(
            started.elapsed() < options.startup_timeout,
            "{} did not answer `list` after its restart: {e:#}",
            container.name
        );
        thread::sleep(POLL);
    }
    pregen::expect_reply(&container, "tick freeze", &["The game is frozen"])?;
    pregen::forceload_until_lit(&container, dimension, &chunks, &out.join(".scratch"))?;
    fs::remove_dir_all(out.join(".scratch")).ok();
    container.save_all()?;
    container.stop()?;
    let relit = container.copy_world(&out)?;
    container.remove()?;
    Ok(relit)
}

/// Copies the files and directories of `from` to `to`.
fn copy_dir(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to).with_context(|| format!("creating {}", to.display()))?;
    for entry in fs::read_dir(from).with_context(|| format!("listing {}", from.display()))? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), &target)
                .with_context(|| format!("copying {}", entry.path().display()))?;
        }
    }
    Ok(())
}

/// Fails unless the region files in `dir` hold every chunk of `chunks` and no chunk in them
/// has a light version or light flag left.
fn ensure_unlit(dir: &Path, chunks: &[ChunkCoord]) -> Result<()> {
    let mut present = BTreeSet::new();
    for (_, path) in anvil::region_files(dir)? {
        let file = RegionFile::open(&path)?;
        for pos in file.chunks() {
            if let Some(root) = file.read_chunk(pos)? {
                ensure!(
                    !root.contains_key("starlight.light_version")
                        && !root.contains_key("isLightOn"),
                    "chunk {pos} of the world to be lit again still has light"
                );
                present.insert(pos);
            }
        }
    }
    let missing = chunks.iter().filter(|c| !present.contains(c)).count();
    ensure!(
        missing == 0,
        "{missing} of {} chunks are missing from the world to be lit again",
        chunks.len()
    );
    Ok(())
}

/// Fails unless every region file in `wanted` is in `found` with the same bytes.
fn ensure_same_files(wanted: &Path, found: &Path) -> Result<()> {
    for (_, path) in anvil::region_files(wanted)? {
        let name = path.file_name().context("a region file has no name")?;
        let read =
            |path: &Path| fs::read(path).with_context(|| format!("reading {}", path.display()));
        ensure!(
            read(&path)? == read(&found.join(name))?,
            "the server holds another {} than the one written for it",
            name.display()
        );
    }
    Ok(())
}

/// Rewrites every chunk of the region files in `dir` without its light and light flags.
fn strip_region_light(dir: &Path) -> Result<()> {
    for (_, path) in anvil::region_files(dir)? {
        let file = RegionFile::open(&path)?;
        let mut roots = Vec::new();
        for pos in file.chunks() {
            if let Some(mut root) = file.read_chunk(pos)? {
                crate::relight::strip_light(&mut root);
                roots.push((pos, root));
            }
        }
        drop(file);
        for (pos, root) in roots {
            plank_anvil::inspect::write_raw_chunk_nbt(
                dir,
                ChunkPos::new(pos.x, pos.z),
                RegionCompression::Zlib,
                &root,
            )?;
        }
    }
    Ok(())
}

/// `worldlab paper-cleanup`: removes every container labelled [`LABEL`] (never
/// [`PROTECTED`] ones) and returns their names. A container whose owner process
/// ([`LABEL_PID`]) is still running belongs to a live run and is skipped unless `force`;
/// containers without an owner label (older world lab versions) are removed.
pub fn cleanup(force: bool) -> Result<Vec<String>> {
    let mut removed = Vec::new();
    for container in labelled_containers()? {
        let name = container.name.as_str();
        if !is_removable(name) {
            println!("[paper] skipping {name} (not a world lab container name)");
            continue;
        }
        if !force
            && let Some(pid) = container.owner
            && crate::util::process_alive(pid) != Some(false)
        {
            println!("[paper] skipping {name}: in use by process {pid} (use --force)");
            continue;
        }
        remove_owned(&container.id)?;
        println!("[paper] removed {name}");
        removed.push(name.to_owned());
    }
    Ok(removed)
}

/// A container carrying [`LABEL`].
#[derive(Debug, Clone, PartialEq, Eq)]
struct Labelled {
    id: String,
    name: String,
    /// [`LABEL_PID`], if present.
    owner: Option<u32>,
    /// [`LABEL_KEEP`] is set.
    kept: bool,
}

/// Every container carrying [`LABEL`], running or not.
fn labelled_containers() -> Result<Vec<Labelled>> {
    let text = docker_ok([
        "ps",
        "-a",
        "--filter",
        format!("label={LABEL}").as_str(),
        "--format",
        "{{.ID}}|{{.Names}}|{{.Labels}}",
    ])?;
    Ok(text.lines().filter_map(parse_labelled).collect())
}

/// One `{{.ID}}|{{.Names}}|{{.Labels}}` line (labels as `k=v,k=v`).
fn parse_labelled(line: &str) -> Option<Labelled> {
    let mut parts = line.trim().splitn(3, '|');
    let id = parts.next()?.trim();
    let name = parts.next()?.trim();
    if id.is_empty() || name.is_empty() {
        return None;
    }
    let labels = parts.next().unwrap_or_default();
    let label = |key: &str| {
        labels
            .split(',')
            .find_map(|pair| pair.trim().strip_prefix(key)?.strip_prefix('='))
    };
    Some(Labelled {
        id: id.to_owned(),
        name: name.to_owned(),
        owner: label(LABEL_PID).and_then(|v| v.trim().parse().ok()),
        kept: label(LABEL_KEEP) == Some("true"),
    })
}

/// Removes labelled containers whose owner process is gone (a run that was killed), unless
/// they were kept on purpose. Best effort: problems are printed.
fn reap_orphans() {
    let containers = match labelled_containers() {
        Ok(containers) => containers,
        Err(e) => {
            eprintln!("[paper] could not list leftover containers: {e:#}");
            return;
        }
    };
    for container in containers {
        let Some(pid) = container.owner else {
            continue;
        };
        if container.kept
            || !is_removable(&container.name)
            || crate::util::process_alive(pid) != Some(false)
        {
            continue;
        }
        match remove_owned(&container.id) {
            Ok(()) => println!(
                "[paper] removed leftover {} (its process {pid} is gone)",
                container.name
            ),
            Err(e) => eprintln!(
                "[paper] could not remove leftover {}: {e:#}",
                container.name
            ),
        }
    }
}

/// Copies `plan` into the created container `id` (if any) and runs `docker start`.
fn copy_and_start(id: &str, plan: Option<&TarPlan>) -> Result<Output> {
    if let Some(plan) = plan {
        plan.copy_into(id, DATA_DIR)
            .context("copying the Paper runtime into the container")?;
    }
    docker_raw(["start", id])
}

/// The container id printed by `docker create` (its last non-empty stdout line).
fn container_id(stdout: &str) -> Option<String> {
    let line = stdout.lines().map(str::trim).rfind(|l| !l.is_empty())?;
    (line.len() >= 12 && line.chars().all(|c| c.is_ascii_hexdigit())).then(|| line.to_owned())
}

/// `docker rm -f -v` of a container this process created, by id (a missing container is fine;
/// ids are never reused, so no name check is needed).
pub(crate) fn remove_owned(id: &str) -> Result<()> {
    let output = docker_raw(["rm", "-f", "-v", id])?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    if output.status.success() || stderr.contains("No such container") {
        return Ok(());
    }
    bail!("`docker rm -f -v {id}` failed: {}", stderr.trim())
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Runs `docker` and returns its output, whatever the exit status.
fn docker_raw<I, S>(args: I) -> Result<Output>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    Command::new("docker")
        .args(args)
        .output()
        .context("running docker (is Docker Desktop running and `docker` on PATH?)")
}

/// Runs `docker` and returns its stdout; a failure carries stderr.
fn docker_ok<I, S>(args: I) -> Result<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let args: Vec<S> = args.into_iter().collect();
    let output = docker_raw(&args)?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
    }
    let shown: Vec<String> = args
        .iter()
        .take(4)
        .map(|a| a.as_ref().to_string_lossy().into_owned())
        .collect();
    bail!(
        "`docker {}` failed ({}): {}",
        shown.join(" "),
        output.status,
        String::from_utf8_lossy(&output.stderr).trim()
    )
}

/// Whether the world lab may remove a container of this name.
fn is_removable(name: &str) -> bool {
    name.starts_with(NAME_PREFIX) && !PROTECTED.contains(&name)
}

/// The smallest `plank-worldlab-<n>` (`n >= 1`) in neither set.
fn pick_name(existing: &BTreeSet<String>, skip: &BTreeSet<String>) -> String {
    // One of the first `|existing| + |skip| + 1` names is free.
    (1..=existing.len() + skip.len() + 1)
        .map(|n| format!("{NAME_PREFIX}{n}"))
        .find(|name| !existing.contains(name) && !skip.contains(name))
        .unwrap_or_else(|| format!("{NAME_PREFIX}{}", std::process::id()))
}

/// Host ports published by running containers (`docker ps --format {{.Ports}}` lines such as
/// `0.0.0.0:25567->25565/tcp, :::25567->25565/tcp` or ranges `0.0.0.0:8000-8002->...`).
fn published_ports(text: &str) -> BTreeSet<u16> {
    let mut ports = BTreeSet::new();
    for mapping in text.split([',', '\n']) {
        let Some((host, _)) = mapping.trim().split_once("->") else {
            continue;
        };
        let Some(spec) = host.rsplit(':').next() else {
            continue;
        };
        match spec.split_once('-') {
            Some((low, high)) => {
                if let (Ok(low), Ok(high)) = (low.parse::<u16>(), high.parse::<u16>()) {
                    ports.extend(low..=high);
                }
            }
            None => {
                if let Ok(port) = spec.parse::<u16>() {
                    ports.insert(port);
                }
            }
        }
    }
    ports
}

/// Two free host ports `>= FIRST_HOST_PORT`, not in `taken` (Docker's own mappings) and
/// bindable on `127.0.0.1` right now (where they are published; probing a non-loopback address
/// could raise a firewall prompt).
///
/// Docker binds the ports only at `docker start`, after the runtime copy, so parallel processes
/// that all took the lowest free pair would collide on every attempt. The search therefore
/// starts at a spread offset (from the process id and the clock) and wraps around.
fn pick_ports(taken: &BTreeSet<u16>) -> Result<[u16; 2]> {
    let start = FIRST_HOST_PORT + port_spread();
    let mut found = Vec::with_capacity(2);
    for port in (start..=u16::MAX).chain(FIRST_HOST_PORT..start) {
        if taken.contains(&port) {
            continue;
        }
        let free = TcpListener::bind(("127.0.0.1", port)).is_ok();
        if free {
            found.push(port);
            if let [game, rcon] = found[..] {
                return Ok([game, rcon]);
            }
        }
    }
    bail!("no two free host ports >= {FIRST_HOST_PORT}")
}

/// An even offset below 4000, different between processes and calls.
fn port_spread() -> u16 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    let seed = std::process::id().wrapping_mul(2_654_435_761) ^ nanos;
    u16::try_from(seed % 2000).map_or(0, |n| n * 2)
}

/// Whether `docker start` failed because a host port was taken.
fn is_port_conflict(stderr: &str) -> bool {
    stderr.contains("port is already allocated")
        || stderr.contains("address already in use")
        || stderr.contains("Only one usage of each socket address")
        || (stderr.contains("Bind for") && stderr.contains("failed"))
}

/// Whether `docker cp` failed because the source path does not exist.
fn is_missing_path(stderr: &str) -> bool {
    stderr.contains("Could not find the file") || stderr.contains("No such container:path")
}

/// `/data/world/dimensions/<namespace>/<path>/region` of a dimension identifier.
fn region_path_in_container(dimension: &str) -> String {
    let (namespace, path) = dimension
        .split_once(':')
        .unwrap_or(("minecraft", dimension));
    format!("{DATA_DIR}/world/dimensions/{namespace}/{path}/region")
}

/// Paper's version line without the `This server is running ` prefix.
fn parse_version(text: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let (_, rest) = line.split_once(VERSION_MARKER)?;
        let rest = rest.trim();
        (!rest.is_empty()).then(|| rest.to_owned())
    })
}

/// The `docker create` arguments of a container whose server comes from `source`.
#[allow(
    clippy::too_many_arguments,
    reason = "every part of the container's settings"
)]
fn create_args(
    name: &str,
    game_port: u16,
    rcon_port: u16,
    password: &str,
    world: &WorldSpec,
    options: &PaperOptions,
    with_chunky: bool,
    source: &Source,
) -> Vec<String> {
    let flag = |b: bool| if b { "TRUE" } else { "FALSE" };
    let started = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let mut args: Vec<String> = [
        "create",
        "--name",
        name,
        "--label",
        format!("{LABEL}=1").as_str(),
        "--label",
        format!("{LABEL_PID}={}", std::process::id()).as_str(),
        "--label",
        format!("{LABEL_STARTED}={started}").as_str(),
        // Loopback only: the offline game port and RCON stay off the network.
        "-p",
        format!("127.0.0.1:{game_port}:{GAME_PORT}").as_str(),
        "-p",
        format!("127.0.0.1:{rcon_port}:{RCON_PORT}").as_str(),
        // A fresh anonymous volume, removed by `docker rm -v`.
        "-v",
        DATA_DIR,
        // Readiness is Paper's `Done` line (`DoneWatch`), not the image's health check.
        "--no-healthcheck",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    if options.keep_container {
        // Right after `create --name NAME`.
        args.splice(3..3, ["--label".to_owned(), format!("{LABEL_KEEP}=true")]);
    }
    let distance = options.view_distance.to_string();
    let mut env: Vec<(&str, String)> = vec![("EULA", "TRUE".to_owned())];
    match source {
        // The copied runtime (`runtime::Source::plan`); the image downloads nothing.
        Source::Cache { cache, .. } => env.extend([
            ("TYPE", "CUSTOM".to_owned()),
            ("CUSTOM_SERVER", format!("{DATA_DIR}/{}", cache.jar)),
            ("VERSION", options.version.clone()),
        ]),
        Source::Download => {
            env.extend([
                ("TYPE", "PAPER".to_owned()),
                ("VERSION", options.version.clone()),
            ]);
            if let Some(build) = &options.paper_build {
                env.push(("PAPER_BUILD", build.clone()));
            }
        }
    }
    env.extend([
        ("MEMORY", options.memory.clone()),
        ("ONLINE_MODE", "FALSE".to_owned()),
        ("ENFORCE_SECURE_PROFILE", "FALSE".to_owned()),
        ("MOTD", "A Minecraft Server".to_owned()),
        ("LEVEL_TYPE", world.level_type.server_property().to_owned()),
        ("SEED", world.seed.to_string()),
    ]);
    if let Some(settings) = &world.generator_settings {
        env.push(("GENERATOR_SETTINGS", settings.clone()));
    }
    // The capture client hovers above noise terrain; without this Paper kicks it for flying.
    if world.level_type.is_noise() {
        env.push(("ALLOW_FLIGHT", "TRUE".to_owned()));
    }
    env.extend([
        ("GENERATE_STRUCTURES", flag(world.structures).to_owned()),
        ("SPAWN_ANIMALS", "FALSE".to_owned()),
        ("SPAWN_MONSTERS", "FALSE".to_owned()),
        ("SPAWN_NPCS", "FALSE".to_owned()),
        ("SPAWN_PROTECTION", "0".to_owned()),
        ("VIEW_DISTANCE", distance.clone()),
        ("SIMULATION_DISTANCE", distance),
        ("MAX_PLAYERS", "20".to_owned()),
        ("ENABLE_RCON", "TRUE".to_owned()),
        ("RCON_PORT", RCON_PORT.to_string()),
        ("RCON_PASSWORD", password.to_owned()),
        ("ENABLE_AUTOPAUSE", "FALSE".to_owned()),
        // An orphaned container (its run was killed) stops its server after two hours
        // without players instead of running forever.
        ("ENABLE_AUTOSTOP", "TRUE".to_owned()),
        ("AUTOSTOP_TIMEOUT_INIT", AUTOSTOP_SECONDS.to_string()),
        ("AUTOSTOP_TIMEOUT_EST", AUTOSTOP_SECONDS.to_string()),
        ("TZ", "UTC".to_owned()),
    ]);
    // With the runtime cache the Chunky jar is copied into `plugins/` instead.
    if with_chunky && matches!(source, Source::Download) {
        env.push(("MODRINTH_PROJECTS", "chunky".to_owned()));
    }
    env.push((
        "CUSTOM_SERVER_PROPERTIES",
        "network-compression-threshold=256\nregion-file-compression=deflate".to_owned(),
    ));
    for (key, value) in env {
        args.push("-e".to_owned());
        args.push(format!("{key}={value}"));
    }
    args.push(options.image.clone());
    args
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ChunkCoord;
    use crate::settings::LevelType;

    fn spec() -> WorldSpec {
        WorldSpec {
            version: "26.3".to_owned(),
            level_type: LevelType::Flat,
            seed: -42,
            generator_settings: None,
            structures: false,
            center: ChunkCoord::new(0, 0),
            radius: 8,
        }
    }

    #[test]
    fn a_debug_world_pregenerates_one_more_ring() {
        let flat = spec();
        assert_eq!(pregeneration_square(&flat), flat);
        let mut normal = spec();
        normal.level_type = LevelType::Normal;
        assert_eq!(pregeneration_square(&normal), normal);
        let mut debug = spec();
        debug.level_type = LevelType::Debug;
        let square = pregeneration_square(&debug);
        assert_eq!(square.radius, 9);
        assert_eq!(square.center, debug.center);
    }

    /// The value of `-e KEY=...`, if present.
    fn env<'a>(args: &'a [String], key: &str) -> Option<&'a str> {
        args.windows(2).find_map(|pair| {
            (pair[0] == "-e")
                .then(|| pair[1].strip_prefix(key)?.strip_prefix('='))
                .flatten()
        })
    }

    fn cached() -> Source {
        Source::Cache {
            cache: plank_testkit::paper::RuntimeCache {
                dir: PathBuf::from("cache"),
                jar: "paper-26.3-256.jar".to_owned(),
            },
            chunky: Some(PathBuf::from("Chunky.jar")),
        }
    }

    #[test]
    fn create_arguments() {
        let options = PaperOptions::default();
        let args = create_args(
            "plank-worldlab-3",
            25_600,
            25_601,
            "pw",
            &spec(),
            &options,
            true,
            &Source::Download,
        );
        assert_eq!(&args[..3], ["create", "--name", "plank-worldlab-3"]);
        assert!(args.iter().any(|a| a == "--no-healthcheck"));
        assert!(
            args.windows(2)
                .any(|p| p == ["--label", "plank.worldlab=1"])
        );
        let pid_label = format!("plank.worldlab.pid={}", std::process::id());
        assert!(
            args.windows(2)
                .any(|p| p[0] == "--label" && p[1] == pid_label)
        );
        assert!(
            args.windows(2)
                .any(|p| p[0] == "--label" && p[1].starts_with("plank.worldlab.started="))
        );
        assert!(!args.iter().any(|a| a.starts_with("plank.worldlab.keep")));
        // Published on the loopback interface only.
        assert!(
            args.windows(2)
                .any(|p| p == ["-p", "127.0.0.1:25600:25565"])
        );
        assert!(
            args.windows(2)
                .any(|p| p == ["-p", "127.0.0.1:25601:25575"])
        );
        assert!(
            !args
                .iter()
                .any(|a| a == "25600:25565" || a.starts_with("0.0.0.0"))
        );
        assert!(args.windows(2).any(|p| p == ["-v", "/data"]));
        assert_eq!(env(&args, "ENABLE_AUTOSTOP"), Some("TRUE"));
        assert_eq!(env(&args, "AUTOSTOP_TIMEOUT_INIT"), Some("7200"));
        assert_eq!(
            args.last().map(String::as_str),
            Some(options.image.as_str())
        );
        assert_eq!(env(&args, "TYPE"), Some("PAPER"));
        assert_eq!(env(&args, "VERSION"), Some("26.3"));
        assert_eq!(env(&args, "LEVEL_TYPE"), Some("minecraft:flat"));
        assert_eq!(env(&args, "SEED"), Some("-42"));
        assert_eq!(env(&args, "GENERATE_STRUCTURES"), Some("FALSE"));
        assert_eq!(env(&args, "VIEW_DISTANCE"), Some("6"));
        assert_eq!(env(&args, "SIMULATION_DISTANCE"), Some("6"));
        assert_eq!(env(&args, "RCON_PASSWORD"), Some("pw"));
        assert_eq!(env(&args, "MOTD"), Some("A Minecraft Server"));
        assert_eq!(env(&args, "MODRINTH_PROJECTS"), Some("chunky"));
        assert_eq!(
            env(&args, "CUSTOM_SERVER_PROPERTIES"),
            Some("network-compression-threshold=256\nregion-file-compression=deflate")
        );
        assert_eq!(env(&args, "PAPER_BUILD"), None);
        assert_eq!(env(&args, "GENERATOR_SETTINGS"), None);
        assert_eq!(env(&args, "CUSTOM_SERVER"), None);

        let mut world = spec();
        world.level_type = LevelType::Normal;
        world.structures = true;
        world.generator_settings = Some(r#"{"layers":[]}"#.to_owned());
        let options = PaperOptions {
            paper_build: Some("252".to_owned()),
            view_distance: 10,
            keep_container: true,
            ..PaperOptions::default()
        };
        let args = create_args("n", 1, 2, "pw", &world, &options, false, &Source::Download);
        assert_eq!(
            &args[..5],
            [
                "create",
                "--name",
                "n",
                "--label",
                "plank.worldlab.keep=true"
            ]
        );
        assert_eq!(env(&args, "LEVEL_TYPE"), Some("minecraft:normal"));
        assert_eq!(env(&args, "GENERATE_STRUCTURES"), Some("TRUE"));
        assert_eq!(env(&args, "GENERATOR_SETTINGS"), Some(r#"{"layers":[]}"#));
        assert_eq!(env(&args, "PAPER_BUILD"), Some("252"));
        assert_eq!(env(&args, "VIEW_DISTANCE"), Some("10"));
        assert_eq!(env(&args, "MODRINTH_PROJECTS"), None);
    }

    /// From the runtime cache: the same settings, `TYPE=CUSTOM`, Chunky copied in.
    #[test]
    fn create_arguments_from_the_runtime_cache() {
        let options = PaperOptions::default();
        let args = create_args(
            "plank-worldlab-3",
            25_600,
            25_601,
            "pw",
            &spec(),
            &options,
            true,
            &Source::Download,
        );
        let from_cache = create_args(
            "plank-worldlab-3",
            25_600,
            25_601,
            "pw",
            &spec(),
            &options,
            true,
            &cached(),
        );
        assert_eq!(env(&from_cache, "TYPE"), Some("CUSTOM"));
        assert_eq!(
            env(&from_cache, "CUSTOM_SERVER"),
            Some("/data/paper-26.3-256.jar")
        );
        assert_eq!(env(&from_cache, "VERSION"), Some("26.3"));
        assert_eq!(env(&from_cache, "MODRINTH_PROJECTS"), None);
        let differing: Vec<&String> = args
            .iter()
            .filter(|a| !from_cache.contains(a))
            .filter(|a| !a.starts_with("plank.worldlab.started="))
            .collect();
        assert_eq!(differing, ["TYPE=PAPER", "MODRINTH_PROJECTS=chunky"]);
    }

    #[test]
    fn names() {
        let set = |names: &[&str]| names.iter().map(|&n| n.to_owned()).collect::<BTreeSet<_>>();
        assert_eq!(pick_name(&set(&[]), &set(&[])), "plank-worldlab-1");
        assert_eq!(
            pick_name(
                &set(&[
                    "plank-worldlab-1",
                    "plank-worldlab-3",
                    "plank-paper-reference"
                ]),
                &set(&["plank-worldlab-2"])
            ),
            "plank-worldlab-4"
        );
        assert!(is_removable("plank-worldlab-12"));
        assert!(!is_removable("plank-paper-reference"));
        assert!(!is_removable("plank-paper-terrain"));
        assert!(!is_removable("pterodactyl-panel-dev-db"));
    }

    #[test]
    fn published_port_parsing() {
        let text = "0.0.0.0:25567->25565/tcp, :::25567->25565/tcp\n\
                    0.0.0.0:25600->25565/tcp, [::]:25601->25575/tcp\n\
                    25565/tcp\n\
                    127.0.0.1:8000-8002->8000-8002/tcp\n";
        let ports: Vec<u16> = published_ports(text).into_iter().collect();
        assert_eq!(ports, [8000, 8001, 8002, 25_567, 25_600, 25_601]);
        assert!(published_ports("").is_empty());
    }

    #[test]
    fn free_ports_skip_taken_and_bound_ones() {
        let taken: BTreeSet<u16> = [FIRST_HOST_PORT, FIRST_HOST_PORT + 1].into_iter().collect();
        let [game, rcon] = pick_ports(&taken).unwrap();
        assert!(game > FIRST_HOST_PORT + 1 && rcon > game);
        // A port bound by someone else is skipped.
        let busy = TcpListener::bind(("127.0.0.1", game)).ok();
        if busy.is_some() {
            let [again, _] = pick_ports(&taken).unwrap();
            assert_ne!(again, game);
        }
    }

    #[test]
    fn labelled_lines_and_ids() {
        let line = "3f2a9c1b7d4e|plank-worldlab-2|org.opencontainers.image.title=x,plank.worldlab=1,\
                    plank.worldlab.pid=4242,plank.worldlab.started=1794690813";
        assert_eq!(
            parse_labelled(line),
            Some(Labelled {
                id: "3f2a9c1b7d4e".to_owned(),
                name: "plank-worldlab-2".to_owned(),
                owner: Some(4242),
                kept: false,
            })
        );
        let kept = parse_labelled("abc|plank-worldlab-3|plank.worldlab=1,plank.worldlab.keep=true")
            .unwrap();
        assert_eq!((kept.owner, kept.kept), (None, true));
        assert_eq!(parse_labelled("|x|"), None);
        assert_eq!(parse_labelled(""), None);

        let id = "f".repeat(64);
        assert_eq!(container_id(&format!("{id}\n")), Some(id.clone()));
        assert_eq!(
            container_id(&format!("Unable to find image locally\n{id}\r\n\n")),
            Some(id)
        );
        assert_eq!(container_id("not an id"), None);
        assert_eq!(container_id(""), None);
    }

    #[test]
    fn stderr_classification() {
        assert!(is_port_conflict(
            "docker: Error response from daemon: driver failed programming external connectivity \
             on endpoint plank-worldlab-1: Bind for 0.0.0.0:25600 failed: port is already allocated."
        ));
        assert!(!is_port_conflict(
            "Conflict. The container name is already in use"
        ));
        assert!(is_missing_path(
            "Error response from daemon: Could not find the file /data/world/region in container x"
        ));
        assert!(!is_missing_path("permission denied"));
    }

    #[test]
    fn dimension_paths() {
        assert_eq!(
            region_path_in_container("minecraft:overworld"),
            "/data/world/dimensions/minecraft/overworld/region"
        );
        assert_eq!(
            region_path_in_container("the_nether"),
            "/data/world/dimensions/minecraft/the_nether/region"
        );
        assert_eq!(
            region_path_in_container("plank:test/deep"),
            "/data/world/dimensions/plank/test/deep/region"
        );
    }

    #[test]
    fn version_lines() {
        let log = "[23:12:13 INFO]: Starting minecraft server version 26.3\n\
                   [23:12:14 INFO]: This server is running Paper version 26.3-252-main@5184e9c \
                   (2026-11-14T21:25:02Z) (Implementing API version 26.3.build.252-stable)\n";
        assert_eq!(
            parse_version(log).as_deref(),
            Some(
                "Paper version 26.3-252-main@5184e9c (2026-11-14T21:25:02Z) \
                 (Implementing API version 26.3.build.252-stable)"
            )
        );
        assert_eq!(parse_version("Checking version, please wait..."), None);
    }
}
