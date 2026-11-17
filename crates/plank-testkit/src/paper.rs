//! Throwaway Paper 26.3 servers in Docker (M3 design §7.4).
//!
//! Differential tests that let Paper simulate, save or reload a world never touch the
//! long-lived reference containers (`plank-paper-reference`, `plank-paper-terrain`): those are
//! only flushed and copied. Every other Paper process is a [`ThrowawayPaper`]: a fresh container
//! with its own anonymous volume, an ephemeral loopback port and RCON, removed (with its volume)
//! when the value is dropped, also on panics.
//!
//! The Paper runtime (server jar, `libraries/`, `cache/`, `versions/`, `config/`) is copied once
//! from the reference container into `target/plank-paper-cache/<paper-build>/` and then into each
//! throwaway, so throwaways start offline in about 40 s instead of downloading Paper. The image
//! runs it with `TYPE=CUSTOM`.

use std::fs;
use std::io::Write as _;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use plank_types::GameMode;

use crate::fixtures::{copy_tree_filtered, target_dir};
use crate::rcon::RconTarget;

/// The long-lived flat reference container (`docker/paper/compose.yml`, service `paper`). It is
/// only read: the runtime cache is copied out of it.
pub const REFERENCE_CONTAINER: &str = "plank-paper-reference";

/// The long-lived terrain reference container (`docker/paper/compose.yml`, service
/// `paper-terrain`, profile `terrain`). Only flushed and copied.
pub const TERRAIN_CONTAINER: &str = "plank-paper-terrain";

/// The image tag `docker/paper/compose.yml` uses unless `PAPER_IMAGE_TAG` overrides it.
const DEFAULT_IMAGE_TAG: &str = "java25";

/// Label put on every throwaway so leftovers of killed runs can be found
/// (`docker ps -a --filter label=plank.throwaway`).
const LABEL: &str = "plank.throwaway";

/// Seconds Paper gets to save and stop (`docker create --stop-timeout`, `docker stop -t`).
const STOP_TIMEOUT_SECS: u32 = 180;

/// How long a start may take before it fails (health checks every 2 s, 300 retries).
const HEALTHY_TIMEOUT: Duration = Duration::from_mins(10);

/// The line Paper logs at the end of a clean stop, once every level was saved and the region
/// I/O queue was flushed (Moonrise, after `MoonriseRegionFileIO.flush`).
///
/// The M3 design names vanilla's `ThreadedAnvilChunkStorage: All dimensions are saved`, but
/// 26.3 no longer prints it (`MinecraftServer.saveAllChunks` lost the line) and Paper 26.3-251
/// does not either; this is the last save-related line Paper 26.3-251 writes before exiting.
pub const CLEAN_STOP_LINE: &str = "All RegionFile I/O tasks to complete";

/// The line that starts each server run in `latest.log`.
const START_LINE: &str = "Starting minecraft server";

/// The RCON password of every throwaway (`RCON_PASSWORD`). The RCON port is only published on
/// the loopback interface, so a fixed password is enough.
pub const THROWAWAY_RCON_PASSWORD: &str = "plank-throwaway";

/// Runtime files and folders copied from the reference container besides the server jar.
const RUNTIME_DIRS: [&str; 4] = ["libraries", "cache", "versions", "config"];

/// The system property that points Paper's authlib at a discovery document (M5 spike A). The
/// value is the full discovery URL, for example
/// `http://host.docker.internal:18080/minecraft/client`.
pub const DISCOVERY_HOST_PROPERTY: &str = "minecraft.api.discovery.host";

/// The host name a throwaway uses to reach services on the Docker host; pair it with
/// [`PaperProps::with_add_host`]`(DOCKER_HOST, "host-gateway")` so it also resolves on Linux.
pub const DOCKER_HOST: &str = "host.docker.internal";

/// Paper's Velocity modern forwarding settings (`paper-global.yml`, `proxies.velocity`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaperVelocity {
    /// `proxies.velocity.online-mode`.
    pub online_mode: bool,
    /// `proxies.velocity.secret` (test-only secrets; never a real one).
    pub secret: String,
}

/// `server.properties` settings of a throwaway. The defaults of every other property are the
/// image's (`itzg/minecraft-server`).
///
/// The M5 builders ([`PaperProps::with_env`], [`PaperProps::with_jvm_prop`],
/// [`PaperProps::with_add_host`], [`PaperProps::with_velocity`], [`PaperProps::with_bungee`])
/// are opt-in: without them the container environment, the `docker create` arguments and the
/// copied configuration files are exactly the M3/M4 ones.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaperProps {
    /// `view-distance`.
    pub view_distance: u8,
    /// `simulation-distance`.
    pub simulation_distance: u8,
    /// `level-type`, for example `minecraft:flat` or `minecraft:normal`.
    pub level_type: String,
    /// `level-seed`.
    pub seed: i64,
    /// `gamemode`.
    pub game_mode: GameMode,
    /// Further `server.properties` entries (passed as `CUSTOM_SERVER_PROPERTIES`), for example
    /// `("region-file-compression", "lz4")`.
    pub extra: Vec<(String, String)>,
    /// Container environment overrides and additions (`-e KEY=VALUE`), applied after the
    /// defaults: an existing key is replaced in place, a new key is appended.
    pub env: Vec<(String, String)>,
    /// Extra JVM system properties, appended to `JVM_DD_OPTS` as `key:value`. The image turns
    /// the first colon of each entry into `=`, so only that form survives a value with colons,
    /// such as a URL (M5 spike finding).
    pub jvm_props: Vec<(String, String)>,
    /// `--add-host HOST:TARGET` entries for `docker create`.
    pub add_hosts: Vec<(String, String)>,
    /// Velocity modern forwarding, patched into `paper-global.yml` before the first boot.
    pub velocity: Option<PaperVelocity>,
    /// `BungeeCord` forwarding with this `proxies.bungee-cord.online-mode`; also writes a
    /// `spigot.yml` with `settings.bungeecord: true` before the first boot.
    pub bungee: Option<bool>,
}

impl PaperProps {
    /// The flat reference settings (seed 1234567890, survival) at the given view distance; the
    /// simulation distance equals it.
    pub fn flat(view_distance: u8) -> Self {
        Self {
            view_distance,
            simulation_distance: view_distance,
            level_type: "minecraft:flat".to_owned(),
            seed: 1_234_567_890,
            game_mode: GameMode::Survival,
            extra: Vec::new(),
            env: Vec::new(),
            jvm_props: Vec::new(),
            add_hosts: Vec::new(),
            velocity: None,
            bungee: None,
        }
    }

    /// The terrain reference settings (normal generation, seed 1234567890) at the given view
    /// distance.
    pub fn normal(view_distance: u8) -> Self {
        Self {
            level_type: "minecraft:normal".to_owned(),
            ..Self::flat(view_distance)
        }
    }

    /// Adds a `server.properties` entry.
    #[must_use]
    pub fn with(mut self, key: &str, value: &str) -> Self {
        self.extra.push((key.to_owned(), value.to_owned()));
        self
    }

    /// Sets a container environment variable, replacing a default with the same key (for
    /// example `ONLINE_MODE=TRUE`).
    #[must_use]
    pub fn with_env(mut self, key: &str, value: &str) -> Self {
        self.env.push((key.to_owned(), value.to_owned()));
        self
    }

    /// Adds a JVM system property (`-Dkey=value`, passed through `JVM_DD_OPTS` as `key:value`).
    /// Neither part may contain whitespace and the key may not contain a colon;
    /// [`ThrowawayPaper::start`] fails otherwise.
    #[must_use]
    pub fn with_jvm_prop(mut self, key: &str, value: &str) -> Self {
        self.jvm_props.push((key.to_owned(), value.to_owned()));
        self
    }

    /// Adds `--add-host host:target` (for example `host.docker.internal:host-gateway`).
    #[must_use]
    pub fn with_add_host(mut self, host: &str, target: &str) -> Self {
        self.add_hosts.push((host.to_owned(), target.to_owned()));
        self
    }

    /// Enables Velocity modern forwarding with `secret` and `proxies.velocity.online-mode`.
    #[must_use]
    pub fn with_velocity(mut self, secret: &str, online_mode: bool) -> Self {
        self.velocity = Some(PaperVelocity {
            online_mode,
            secret: secret.to_owned(),
        });
        self
    }

    /// Enables `BungeeCord` forwarding (`spigot.yml`) with `proxies.bungee-cord.online-mode`.
    #[must_use]
    pub fn with_bungee(mut self, online_mode: bool) -> Self {
        self.bungee = Some(online_mode);
        self
    }

    /// Points Paper's authlib at a fake discovery document on the Docker host:
    /// [`DISCOVERY_HOST_PROPERTY`] goes into `JVM_DD_OPTS` and [`DOCKER_HOST`] resolves to the
    /// host gateway (deterministic on Docker Desktop, required on Linux).
    #[must_use]
    pub fn with_discovery(self, discovery_url: &str) -> Self {
        self.with_jvm_prop(DISCOVERY_HOST_PROPERTY, discovery_url)
            .with_add_host(DOCKER_HOST, "host-gateway")
    }

    /// The `docker create` arguments these settings add before the image (`--add-host`).
    fn create_args(&self) -> Vec<String> {
        self.add_hosts
            .iter()
            .flat_map(|(host, target)| ["--add-host".to_owned(), format!("{host}:{target}")])
            .collect()
    }

    /// `JVM_DD_OPTS`: the default entry, then each extra property as `key:value`.
    fn jvm_dd_opts(&self) -> Result<String> {
        let mut opts = "paper.disableMigrationDelay=true".to_owned();
        for (key, value) in &self.jvm_props {
            if key.is_empty()
                || key.contains(':')
                || key.chars().any(char::is_whitespace)
                || value.chars().any(char::is_whitespace)
            {
                bail!("JVM property {key:?}={value:?} cannot be passed through JVM_DD_OPTS");
            }
            opts.push(' ');
            opts.push_str(key);
            opts.push(':');
            opts.push_str(value);
        }
        Ok(opts)
    }

    /// The environment of the container (`-e KEY=VALUE`), in a stable order.
    fn environment(&self, jar: &str) -> Result<Vec<(String, String)>> {
        let jvm_dd_opts = self.jvm_dd_opts()?;
        let mut env: Vec<(String, String)> = [
            ("EULA", "TRUE"),
            ("TYPE", "CUSTOM"),
            ("ONLINE_MODE", "FALSE"),
            ("ENFORCE_SECURE_PROFILE", "FALSE"),
            ("ENABLE_RCON", "TRUE"),
            ("RCON_PASSWORD", THROWAWAY_RCON_PASSWORD),
            ("ALLOW_NETHER", "FALSE"),
            ("MEMORY", "1500M"),
            ("TZ", "UTC"),
            ("JVM_DD_OPTS", jvm_dd_opts.as_str()),
            // `docker cp` creates root-owned files and the image only re-owns /data when /data
            // itself has the wrong owner, so a copied world would be read-only for the default
            // uid 1000 (Paper then fails to create `session.lock`). The server runs as root.
            ("UID", "0"),
            ("GID", "0"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
        env.push(("CUSTOM_SERVER".to_owned(), format!("/data/{jar}")));
        env.push(("VIEW_DISTANCE".to_owned(), self.view_distance.to_string()));
        env.push((
            "SIMULATION_DISTANCE".to_owned(),
            self.simulation_distance.to_string(),
        ));
        env.push(("LEVEL_TYPE".to_owned(), self.level_type.clone()));
        env.push(("SEED".to_owned(), self.seed.to_string()));
        env.push(("MODE".to_owned(), self.game_mode.name().to_owned()));
        if !self.extra.is_empty() {
            let lines: Vec<String> = self.extra.iter().map(|(k, v)| format!("{k}={v}")).collect();
            env.push(("CUSTOM_SERVER_PROPERTIES".to_owned(), lines.join("\n")));
        }
        for (key, value) in &self.env {
            if key.is_empty() || key.contains('=') {
                bail!("invalid container environment key {key:?}");
            }
            match env.iter_mut().find(|(k, _)| k == key) {
                Some(entry) => entry.1.clone_from(value),
                None => env.push((key.clone(), value.clone())),
            }
        }
        Ok(env)
    }

    /// `paper-global.yml` for this throwaway: the cached file with the Nether disabled and,
    /// when configured, the proxy sections patched. Each replaced block must occur exactly
    /// once, so a changed cached layout fails loudly instead of booting an unpatched server.
    fn paper_global(&self, cached: &str) -> Result<String> {
        if !cached.contains("enable-nether: true") && !cached.contains("enable-nether: false") {
            bail!("the cached paper-global.yml has no misc.enable-nether setting");
        }
        let mut global = cached.replace("enable-nether: true", "enable-nether: false");
        if let Some(velocity) = &self.velocity {
            if velocity.secret.is_empty() || velocity.secret.contains(['\'', '\n', '\r']) {
                bail!("the Velocity test secret must be non-empty and fit a quoted YAML scalar");
            }
            global = replace_once(
                &global,
                VELOCITY_DEFAULT_YML,
                &format!(
                    "  velocity:\n    enabled: true\n    online-mode: {}\n    secret: '{}'\n",
                    velocity.online_mode, velocity.secret
                ),
            )
            .context("patching proxies.velocity in paper-global.yml")?;
        }
        if let Some(online_mode) = self.bungee {
            global = replace_once(
                &global,
                BUNGEE_DEFAULT_YML,
                &format!("  bungee-cord:\n    online-mode: {online_mode}\n"),
            )
            .context("patching proxies.bungee-cord in paper-global.yml")?;
        }
        Ok(global)
    }

    /// The `spigot.yml` to copy before the first boot, if any (Spigot fills in every other
    /// default when it loads the file).
    fn spigot_yml(&self) -> Option<&'static str> {
        self.bungee.map(|_| SPIGOT_BUNGEE_YML)
    }
}

/// The default `proxies.velocity` block of Paper 26.3's `paper-global.yml`.
const VELOCITY_DEFAULT_YML: &str =
    "  velocity:\n    enabled: false\n    online-mode: true\n    secret: ''\n";

/// The default `proxies.bungee-cord` block of Paper 26.3's `paper-global.yml`.
const BUNGEE_DEFAULT_YML: &str = "  bungee-cord:\n    online-mode: true\n";

/// `spigot.yml` with `BungeeCord` forwarding on.
const SPIGOT_BUNGEE_YML: &str = "settings:\n  bungeecord: true\n";

/// Replaces the single occurrence of `from` in `text`, failing when it occurs zero or several
/// times.
fn replace_once(text: &str, from: &str, to: &str) -> Result<String> {
    match text.matches(from).count() {
        1 => Ok(text.replacen(from, to, 1)),
        n => bail!("expected exactly one {from:?}, found {n}"),
    }
}

/// Extra inputs of [`ThrowawayPaper::start_with`]: files put into `/data` before the first
/// start and further container environment variables.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ThrowawayExtras {
    /// Files written before the first start, as `(path relative to /data, contents)`, for example
    /// `("ops.json", ...)`. They are copied after the runtime and the world, so they win.
    pub files: Vec<(String, Vec<u8>)>,
    /// Further `-e KEY=VALUE` variables, for example `("CREATE_CONSOLE_IN_PIPE", "true")`
    /// (needed by [`ThrowawayPaper::console`]). A key that [`PaperProps`] also sets is passed
    /// twice; Docker keeps the last one, so these win.
    pub env: Vec<(String, String)>,
}

impl ThrowawayExtras {
    /// Adds a file written to `/data/<path>` before the first start.
    #[must_use]
    pub fn file(mut self, path: &str, contents: impl Into<Vec<u8>>) -> Self {
        self.files.push((path.to_owned(), contents.into()));
        self
    }

    /// Adds an environment variable.
    #[must_use]
    pub fn env(mut self, key: &str, value: &str) -> Self {
        self.env.push((key.to_owned(), value.to_owned()));
        self
    }
}

/// The `bukkit.yml` copied into every throwaway: no connection throttle (tests reconnect within
/// seconds) and no End, so `login.levels` holds only the overworld (D1; Bukkit fills in every
/// other default when it loads the file).
const BUKKIT_YML: &str = "settings:\n  allow-end: false\n  connection-throttle: -1\n";

/// A Paper server in a throwaway container. Dropping it runs `docker rm -f -v`, which also
/// removes its anonymous `/data` volume; before that, `latest.log` and `docker logs` are saved
/// under `target/plank-paper-logs/<container>/` (CI uploads them when a job fails).
#[derive(Debug)]
pub struct ThrowawayPaper {
    id: String,
    name: String,
    addr: SocketAddr,
    rcon_addr: SocketAddr,
    jar: String,
    frozen: bool,
    running: bool,
}

impl ThrowawayPaper {
    /// Creates and starts a throwaway on a copy of `world` (copied to `/data/world` without its
    /// `session.lock`; a missing or empty directory starts a new world) and waits until it is
    /// healthy (at most 10 minutes).
    pub fn start(world: &Path, props: &PaperProps) -> Result<Self> {
        Self::start_with(world, props, &ThrowawayExtras::default())
    }

    /// Like [`ThrowawayPaper::start`], with extra files in `/data` (for example an `ops.json`
    /// with levels) and extra environment variables.
    pub fn start_with(world: &Path, props: &PaperProps, extras: &ThrowawayExtras) -> Result<Self> {
        let cache = RuntimeCache::ensure()?;
        let name = unique_name();
        let image = format!(
            "itzg/minecraft-server:{}",
            std::env::var("PAPER_IMAGE_TAG").unwrap_or_else(|_| DEFAULT_IMAGE_TAG.to_owned())
        );
        let mut args: Vec<String> = [
            "create",
            "--name",
            &name,
            "--label",
            &format!("{LABEL}=1"),
            "--label",
            &format!("{LABEL}.pid={}", std::process::id()),
            "--stop-timeout",
            &STOP_TIMEOUT_SECS.to_string(),
            "-p",
            "127.0.0.1::25565",
            "-p",
            "127.0.0.1::25575",
            "--health-cmd",
            "mc-health",
            "--health-interval",
            "2s",
            "--health-retries",
            "300",
        ]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
        // Validate and build everything before the container exists.
        let environment = props.environment(&cache.jar)?;
        let cached_global = fs::read_to_string(cache.dir.join("config/paper-global.yml"))
            .context("reading the cached paper-global.yml")?;
        let global = props.paper_global(&cached_global)?;
        args.extend(props.create_args());
        for (key, value) in environment.iter().chain(&extras.env) {
            args.push("-e".to_owned());
            args.push(format!("{key}={value}"));
        }
        args.push(image);
        let id = docker(&args)
            .context("creating the throwaway Paper container (is Docker running?)")?
            .trim()
            .to_owned();
        if id.is_empty() {
            bail!("docker create printed no container id");
        }
        // From here on, `Drop` removes the container whatever fails.
        let mut paper = Self {
            id,
            name,
            addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            jar: cache.jar.clone(),
            rcon_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            frozen: false,
            running: false,
        };
        paper.provision(&cache, world, &global, props.spigot_yml())?;
        if !extras.files.is_empty() {
            let staging = tempfile::tempdir()?;
            for (index, (path, contents)) in extras.files.iter().enumerate() {
                let local = staging.path().join(index.to_string());
                fs::write(&local, contents)?;
                docker_cp_in(&local, &paper.id, &format!("/data/{path}"))
                    .with_context(|| format!("copying {path} into the throwaway"))?;
            }
        }
        paper.boot()?;
        Ok(paper)
    }

    /// Copies the runtime, the world, `bukkit.yml`, the patched `paper-global.yml` and the
    /// optional `spigot.yml` into the created (not yet started) container.
    fn provision(
        &self,
        cache: &RuntimeCache,
        world: &Path,
        global: &str,
        spigot: Option<&str>,
    ) -> Result<()> {
        docker_cp_in(&cache.dir.join("."), &self.id, "/data")
            .context("copying the Paper runtime into the throwaway")?;
        let staging = tempfile::tempdir()?;
        if world.is_dir() && fs::read_dir(world)?.next().is_some() {
            let copy = staging.path().join("world");
            copy_tree_filtered(world, &copy, &|rel| rel != Path::new("session.lock"))?;
            docker_cp_in(&copy.join("."), &self.id, "/data/world")
                .context("copying the world into the throwaway")?;
        }
        let bukkit = staging.path().join("bukkit.yml");
        fs::write(&bukkit, BUKKIT_YML)?;
        docker_cp_in(&bukkit, &self.id, "/data/bukkit.yml")?;
        // Paper 26.3 reads the nether switch from `paper-global.yml` (`misc.enable-nether`); the
        // `allow-nether` property (`ALLOW_NETHER`) is only migrated into it from configs older
        // than version 31, and the cached config is already current. `PaperProps::paper_global`
        // disables it so `login.levels` holds only the overworld (D1), and patches the proxies.
        let patched = staging.path().join("paper-global.yml");
        fs::write(&patched, global)?;
        docker_cp_in(&patched, &self.id, "/data/config/paper-global.yml")?;
        if let Some(spigot) = spigot {
            let file = staging.path().join("spigot.yml");
            fs::write(&file, spigot)?;
            docker_cp_in(&file, &self.id, "/data/spigot.yml")?;
        }
        Ok(())
    }

    /// Starts the container, waits for `healthy` and reads the published port.
    fn boot(&mut self) -> Result<()> {
        docker(["start", self.id.as_str()])?;
        self.running = true;
        self.wait_healthy()?;
        self.addr = self.read_addr()?;
        self.rcon_addr = self.read_published("25575")?;
        Ok(())
    }

    /// The container id.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The Paper build this throwaway runs, from the runtime cache's jar name (for example
    /// `paper-26.3-252`). Differential tests print it so each run records what it compared
    /// against.
    pub fn build(&self) -> &str {
        self.jar.trim_end_matches(".jar")
    }

    /// The container name (`plank-throwaway-...`).
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The game address on the host (`127.0.0.1:<ephemeral port>`). The port is re-read with
    /// `docker port` after every start and restart, because Docker may publish a different
    /// ephemeral port each time.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// The RCON address on the host (`127.0.0.1:<ephemeral port>`, re-read after every start).
    pub fn rcon_addr(&self) -> SocketAddr {
        self.rcon_addr
    }

    /// The RCON address and password, for the native client ([`crate::rcon`]).
    pub fn rcon_target(&self) -> RconTarget {
        RconTarget::new(self.rcon_addr, THROWAWAY_RCON_PASSWORD)
    }

    /// Sends a line to the server console (`docker exec <id> mc-send-to-console <line>`), as if
    /// typed in the terminal. Needs `CREATE_CONSOLE_IN_PIPE=true` (see [`ThrowawayExtras`]).
    /// Nothing is returned: the console output only goes to the log.
    pub fn console(&self, line: &str) -> Result<()> {
        if !self.running {
            bail!("console `{line}`: throwaway {} is stopped", self.name);
        }
        docker(["exec", self.id.as_str(), "mc-send-to-console", line])
            .with_context(|| format!("console `{line}` in {}", self.name))
            .map(drop)
    }

    /// Copies a host file or directory into the container (`docker cp`), running or stopped.
    pub fn copy_in(&self, source: &Path, container_path: &str) -> Result<()> {
        docker_cp_in(source, &self.id, container_path)
    }

    /// Runs a console command through RCON (`docker exec <id> rcon-cli <cmd>`) and returns its
    /// output with colour codes removed.
    pub fn rcon(&self, cmd: &str) -> Result<String> {
        if !self.running {
            bail!("rcon `{cmd}`: throwaway {} is stopped", self.name);
        }
        let out = docker(["exec", self.id.as_str(), "rcon-cli", cmd])
            .with_context(|| format!("rcon `{cmd}` in {}", self.name))?;
        Ok(strip_colours(&out))
    }

    /// `save-all flush`: every dirty chunk and level file is written before it returns.
    pub fn save_all(&self) -> Result<()> {
        let out = self.rcon("save-all flush")?;
        if !out.contains("Saved the game") {
            bail!("save-all flush answered {out:?}");
        }
        Ok(())
    }

    /// `tick freeze`: random ticks, entity AI and block ticks stop, chunk loading continues.
    /// The freeze is not persisted, so [`ThrowawayPaper::restart`] issues it again.
    pub fn freeze(&mut self) -> Result<()> {
        let out = self.rcon("tick freeze")?;
        if !out.to_ascii_lowercase().contains("frozen") {
            bail!("tick freeze answered {out:?}");
        }
        self.frozen = true;
        Ok(())
    }

    /// Stops Paper cleanly (failing with "Paper did not stop cleanly" unless `latest.log`
    /// reports [`CLEAN_STOP_LINE`]), starts it again, waits for `healthy`, re-reads
    /// [`ThrowawayPaper::addr`] and re-issues `tick freeze` if the server was frozen.
    pub fn restart(&mut self) -> Result<()> {
        self.stop_cleanly()?;
        self.boot()?;
        if self.frozen {
            self.freeze()?;
        }
        Ok(())
    }

    /// `/data/logs/latest.log` from the last `Starting minecraft server` line (earlier runs of
    /// a restarted container are cut off). Works on a stopped container too. Log scans always
    /// use this, never `docker logs`, which also holds the image's init output.
    pub fn log(&self) -> Result<String> {
        let text = self.raw_log()?;
        Ok(current_run(&text).to_owned())
    }

    /// The whole `latest.log`.
    fn raw_log(&self) -> Result<String> {
        let dir = tempfile::tempdir()?;
        let dest = dir.path().join("latest.log");
        docker_cp_out(&self.id, "/data/logs/latest.log", &dest)?;
        Ok(String::from_utf8_lossy(&fs::read(&dest)?).into_owned())
    }

    /// Copies a path out of the container (running or stopped) to `dest`, which must not exist
    /// yet (`docker cp` semantics: a directory is copied as `dest` itself).
    pub fn copy_out(&self, container_path: &str, dest: &Path) -> Result<()> {
        if dest.exists() {
            bail!(
                "{} already exists; refusing to merge a copy into it",
                dest.display()
            );
        }
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        docker_cp_out(&self.id, container_path, dest)
    }

    /// The names of the volumes mounted in the container (its anonymous `/data` volume).
    pub fn volumes(&self) -> Result<Vec<String>> {
        let out = docker([
            "inspect",
            "--format",
            "{{range .Mounts}}{{.Name}} {{end}}",
            self.id.as_str(),
        ])?;
        Ok(out.split_whitespace().map(str::to_owned).collect())
    }

    /// Stops Paper cleanly and copies `/data/world` to `dest` (which must not exist), without
    /// `session.lock`. The container is removed afterwards.
    pub fn stop_and_copy_world(mut self, dest: &Path) -> Result<()> {
        self.stop_cleanly()?;
        self.copy_out("/data/world", dest)?;
        let lock = dest.join("session.lock");
        if lock.exists() {
            fs::remove_file(&lock).with_context(|| format!("removing {}", lock.display()))?;
        }
        Ok(())
    }

    /// `docker stop -t 180`, then requires [`CLEAN_STOP_LINE`] in the current run's log.
    fn stop_cleanly(&mut self) -> Result<()> {
        docker([
            "stop",
            "-t",
            &STOP_TIMEOUT_SECS.to_string(),
            self.id.as_str(),
        ])?;
        self.running = false;
        let log = self.log()?;
        if !log.contains(CLEAN_STOP_LINE) {
            bail!(
                "Paper did not stop cleanly ({} has no {CLEAN_STOP_LINE:?}); last lines:\n{}",
                self.name,
                tail(&log, 30)
            );
        }
        Ok(())
    }

    /// Polls the health status until `healthy`, failing early when the container exits.
    fn wait_healthy(&self) -> Result<()> {
        let deadline = Instant::now() + HEALTHY_TIMEOUT;
        loop {
            let state = docker([
                "inspect",
                "--format",
                "{{.State.Status}} {{if .State.Health}}{{.State.Health.Status}}{{end}}",
                self.id.as_str(),
            ])?;
            let mut words = state.split_whitespace();
            let status = words.next().unwrap_or_default();
            let health = words.next().unwrap_or_default();
            if health == "healthy" {
                return Ok(());
            }
            if status == "exited" || status == "dead" || health == "unhealthy" {
                bail!(
                    "throwaway {} did not become healthy ({status}, {health}); docker logs:\n{}",
                    self.name,
                    tail(&docker_logs(&self.id), 40)
                );
            }
            if Instant::now() > deadline {
                bail!(
                    "throwaway {} was not healthy after {} s; docker logs:\n{}",
                    self.name,
                    HEALTHY_TIMEOUT.as_secs(),
                    tail(&docker_logs(&self.id), 40)
                );
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    }

    /// Reads the published game port with `docker port <id> 25565`.
    fn read_addr(&self) -> Result<SocketAddr> {
        self.read_published("25565")
    }

    /// Reads the host address a container port is published on (`docker port <id> <port>`).
    fn read_published(&self, port: &str) -> Result<SocketAddr> {
        let out = docker(["port", self.id.as_str(), port])?;
        parse_port_line(&out)
            .with_context(|| format!("unexpected `docker port` output {out:?} for {}", self.name))
    }

    /// Saves `latest.log` and `docker logs` under `target/plank-paper-logs/<name>/`.
    fn save_logs(&self) {
        let dir = target_dir().join("plank-paper-logs").join(&self.name);
        if fs::create_dir_all(&dir).is_err() {
            return;
        }
        let _ = docker_cp_out(&self.id, "/data/logs/latest.log", &dir.join("latest.log"));
        if let Ok(mut file) = fs::File::create(dir.join("docker.log")) {
            let _ = file.write_all(docker_logs(&self.id).as_bytes());
        }
    }
}

impl Drop for ThrowawayPaper {
    fn drop(&mut self) {
        self.save_logs();
        if let Err(e) = docker(["rm", "-f", "-v", self.id.as_str()]) {
            eprintln!(
                "warning: could not remove throwaway Paper container {}: {e:#}",
                self.name
            );
        }
    }
}

/// The Paper runtime copied out of the reference container: `target/plank-paper-cache/<build>/`
/// holding the server jar plus `libraries/`, `cache/`, `versions/` and `config/`.
#[derive(Debug, Clone)]
pub struct RuntimeCache {
    /// The cache directory.
    pub dir: PathBuf,
    /// The server jar's file name, for example `paper-26.3-251.jar`.
    pub jar: String,
}

impl RuntimeCache {
    /// Returns the cache for the reference container's Paper build, creating it if needed.
    ///
    /// The copy is made in `target/plank-paper-cache/.tmp-<pid>-<rand>/` and renamed into
    /// place, so concurrent test processes never see a partial cache: if the rename fails
    /// because another process won the race, the temporary copy is deleted and the existing
    /// cache reused. When the reference container is not running, the newest complete cache is
    /// reused.
    pub fn ensure() -> Result<Self> {
        let root = target_dir().join("plank-paper-cache");
        fs::create_dir_all(&root)?;
        let Some(jar) = reference_jar()? else {
            return Self::newest(&root)?.with_context(|| {
                format!(
                    "{REFERENCE_CONTAINER} is not running and there is no Paper runtime cache in \
                     {}; start it with `docker compose -f docker/paper/compose.yml up -d --wait`",
                    root.display()
                )
            });
        };
        let build = jar.trim_end_matches(".jar").to_owned();
        let dir = root.join(&build);
        if dir.join(&jar).is_file() {
            return Ok(Self { dir, jar });
        }
        let tmp = root.join(format!(".tmp-{}-{}", std::process::id(), random_suffix()));
        let result = (|| -> Result<()> {
            fs::create_dir_all(&tmp)?;
            docker_cp_out(
                REFERENCE_CONTAINER,
                &format!("/data/{jar}"),
                &tmp.join(&jar),
            )?;
            for name in RUNTIME_DIRS {
                docker_cp_out(
                    REFERENCE_CONTAINER,
                    &format!("/data/{name}"),
                    &tmp.join(name),
                )?;
            }
            Ok(())
        })();
        if let Err(e) = result {
            let _ = fs::remove_dir_all(&tmp);
            return Err(e.context(format!(
                "copying the Paper runtime from {REFERENCE_CONTAINER}"
            )));
        }
        if fs::rename(&tmp, &dir).is_err() {
            let _ = fs::remove_dir_all(&tmp);
            if !dir.join(&jar).is_file() {
                bail!(
                    "could not move the Paper runtime cache into {}",
                    dir.display()
                );
            }
        }
        Ok(Self { dir, jar })
    }

    /// The newest complete cache under `root` (temporary copies are ignored).
    fn newest(root: &Path) -> Result<Option<Self>> {
        let mut best: Option<(SystemTime, Self)> = None;
        for entry in fs::read_dir(root)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || !entry.file_type()?.is_dir() {
                continue;
            }
            let jar = format!("{name}.jar");
            if !entry.path().join(&jar).is_file() {
                continue;
            }
            let modified = entry.metadata()?.modified()?;
            if best.as_ref().is_none_or(|(t, _)| modified > *t) {
                best = Some((
                    modified,
                    Self {
                        dir: entry.path(),
                        jar,
                    },
                ));
            }
        }
        Ok(best.map(|(_, cache)| cache))
    }

    /// A file inside the cache, for example the lz4-java jar under `libraries/`.
    pub fn file(&self, relative: &str) -> PathBuf {
        self.dir.join(relative)
    }
}

/// The server jar of the running reference container (`paper-<version>-<build>.jar`), or `None`
/// when that container is not running.
fn reference_jar() -> Result<Option<String>> {
    if !container_running(REFERENCE_CONTAINER) {
        return Ok(None);
    }
    let listing = docker(["exec", REFERENCE_CONTAINER, "ls", "/data"])?;
    let jar = listing
        .lines()
        .map(str::trim)
        .find(|name| {
            name.starts_with("paper-")
                && Path::new(name)
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("jar"))
        })
        .map(str::to_owned);
    match jar {
        Some(jar) => Ok(Some(jar)),
        None => bail!("{REFERENCE_CONTAINER} has no paper-*.jar in /data"),
    }
}

/// Whether a container with this name exists and is running.
pub fn container_running(name: &str) -> bool {
    docker(["inspect", "--format", "{{.State.Running}}", name]).is_ok_and(|s| s.trim() == "true")
}

/// Runs `rcon-cli` in a long-lived reference container. Only read-only commands belong here
/// (`save-all flush`, queries): those containers are never reconfigured by tests.
pub fn reference_rcon(container: &str, cmd: &str) -> Result<String> {
    let out = docker(["exec", container, "rcon-cli", cmd])
        .with_context(|| format!("rcon `{cmd}` in {container}"))?;
    Ok(strip_colours(&out))
}

/// Copies a path out of any container (`docker cp <container>:<path> <dest>`).
pub fn docker_cp_out(container: &str, path: &str, dest: &Path) -> Result<()> {
    let source = format!("{container}:{path}");
    let dest = dest.to_string_lossy().into_owned();
    docker(["cp", source.as_str(), dest.as_str()]).map(drop)
}

/// Copies a host path into a container (`docker cp <src> <container>:<path>`).
fn docker_cp_in(source: &Path, container: &str, path: &str) -> Result<()> {
    let source = source.to_string_lossy().into_owned();
    let dest = format!("{container}:{path}");
    docker(["cp", source.as_str(), dest.as_str()]).map(drop)
}

/// `docker logs` of a container (stdout and stderr), or the error text.
fn docker_logs(id: &str) -> String {
    match docker_raw(["logs", id]) {
        Ok(out) => {
            let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
            text.push_str(&String::from_utf8_lossy(&out.stderr));
            text
        }
        Err(e) => format!("(docker logs failed: {e:#})"),
    }
}

/// Runs `docker <args>` and returns its standard output, failing with its standard error.
pub fn docker<I, S>(args: I) -> Result<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<std::ffi::OsStr>,
{
    let args: Vec<S> = args.into_iter().collect();
    let shown: Vec<String> = args
        .iter()
        .map(|a| a.as_ref().to_string_lossy().into_owned())
        .collect();
    let out = docker_raw(&args)?;
    if !out.status.success() {
        bail!(
            "`docker {}` failed with {}: {}",
            shown.join(" "),
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn docker_raw<I, S>(args: I) -> Result<Output>
where
    I: IntoIterator<Item = S>,
    S: AsRef<std::ffi::OsStr>,
{
    Command::new("docker")
        .args(args)
        // Git Bash on Windows rewrites arguments that look like POSIX paths (`/data/...`).
        .env("MSYS_NO_PATHCONV", "1")
        .output()
        .context("running docker (is Docker installed and on PATH?)")
}

/// A container name that no other run (or test process) uses.
fn unique_name() -> String {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    format!(
        "plank-throwaway-{}-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed),
        random_suffix()
    )
}

/// Eight hex digits that differ between processes and calls (no RNG dependency needed).
fn random_suffix() -> String {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    let mixed = nanos
        ^ std::process::id().rotate_left(16)
        ^ COUNTER
            .fetch_add(1, Ordering::Relaxed)
            .wrapping_mul(0x9E37_79B9);
    format!("{mixed:08x}")
}

/// Parses `docker port` output (`127.0.0.1:49153`, one line per published address).
fn parse_port_line(text: &str) -> Option<SocketAddr> {
    text.lines()
        .filter_map(|line| line.trim().parse::<SocketAddr>().ok())
        .find(SocketAddr::is_ipv4)
}

/// The part of a `latest.log` that belongs to the last server run.
fn current_run(text: &str) -> &str {
    match text.rfind(START_LINE) {
        Some(index) => {
            let line_start = text[..index].rfind('\n').map_or(0, |i| i + 1);
            &text[line_start..]
        }
        None => text,
    }
}

/// Removes ANSI escape sequences and Minecraft `§` formatting codes from RCON output.
fn strip_colours(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => {
                if chars.peek() == Some(&'[') {
                    chars.next();
                    for c in chars.by_ref() {
                        if c.is_ascii_alphabetic() {
                            break;
                        }
                    }
                }
            }
            '§' => {
                chars.next();
            }
            _ => out.push(c),
        }
    }
    out.trim().to_owned()
}

/// The last `lines` lines of `text`.
fn tail(text: &str, lines: usize) -> String {
    let all: Vec<&str> = text.lines().collect();
    all[all.len().saturating_sub(lines)..].join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn environment_has_the_specified_settings() {
        let props = PaperProps::flat(10).with("region-file-compression", "lz4");
        let env = props.environment("paper-26.3-251.jar").unwrap();
        let get = |key: &str| env.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str());
        assert_eq!(get("TYPE"), Some("CUSTOM"));
        assert_eq!(get("CUSTOM_SERVER"), Some("/data/paper-26.3-251.jar"));
        assert_eq!(get("LEVEL_TYPE"), Some("minecraft:flat"));
        assert_eq!(get("SEED"), Some("1234567890"));
        assert_eq!(get("MODE"), Some("survival"));
        assert_eq!(get("VIEW_DISTANCE"), Some("10"));
        assert_eq!(get("SIMULATION_DISTANCE"), Some("10"));
        assert_eq!(get("ALLOW_NETHER"), Some("FALSE"));
        assert_eq!(get("MEMORY"), Some("1500M"));
        assert_eq!(get("JVM_DD_OPTS"), Some("paper.disableMigrationDelay=true"));
        assert_eq!(get("RCON_PASSWORD"), Some(THROWAWAY_RCON_PASSWORD));
        assert_eq!(
            get("CUSTOM_SERVER_PROPERTIES"),
            Some("region-file-compression=lz4")
        );
        assert_eq!(
            PaperProps::flat(6).environment("x.jar").unwrap().len() + 1,
            env.len(),
            "CUSTOM_SERVER_PROPERTIES only when extras exist"
        );
        assert_eq!(PaperProps::normal(6).level_type, "minecraft:normal");
    }

    /// The exact pre-M5 environment, `docker create` extras and copied files: the M5 builders
    /// are opt-in and must not change any existing suite's container.
    #[test]
    fn defaults_are_unchanged_by_the_m5_builders() {
        let props = PaperProps::flat(4);
        let env: Vec<String> = props
            .environment("paper-26.3-252.jar")
            .unwrap()
            .into_iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect();
        assert_eq!(
            env,
            [
                "EULA=TRUE",
                "TYPE=CUSTOM",
                "ONLINE_MODE=FALSE",
                "ENFORCE_SECURE_PROFILE=FALSE",
                "ENABLE_RCON=TRUE",
                "RCON_PASSWORD=plank-throwaway",
                "ALLOW_NETHER=FALSE",
                "MEMORY=1500M",
                "TZ=UTC",
                "JVM_DD_OPTS=paper.disableMigrationDelay=true",
                "UID=0",
                "GID=0",
                "CUSTOM_SERVER=/data/paper-26.3-252.jar",
                "VIEW_DISTANCE=4",
                "SIMULATION_DISTANCE=4",
                "LEVEL_TYPE=minecraft:flat",
                "SEED=1234567890",
                "MODE=survival",
            ]
        );
        assert!(props.create_args().is_empty());
        assert_eq!(props.spigot_yml(), None);
        let cached = format!(
            "misc:\n  enable-nether: true\nproxies:\n{BUNGEE_DEFAULT_YML}{VELOCITY_DEFAULT_YML}"
        );
        assert_eq!(
            props.paper_global(&cached).unwrap(),
            cached.replace("enable-nether: true", "enable-nether: false")
        );
    }

    #[test]
    fn env_overrides_replace_in_place_and_additions_append() {
        let props = PaperProps::flat(4)
            .with_env("ONLINE_MODE", "TRUE")
            .with_env("ENFORCE_SECURE_PROFILE", "TRUE")
            .with_env("EXTRA_FLAG", "1");
        let base = PaperProps::flat(4).environment("x.jar").unwrap();
        let env = props.environment("x.jar").unwrap();
        assert_eq!(env.len(), base.len() + 1);
        assert_eq!(env[2], ("ONLINE_MODE".to_owned(), "TRUE".to_owned()));
        assert_eq!(
            env[3],
            ("ENFORCE_SECURE_PROFILE".to_owned(), "TRUE".to_owned())
        );
        assert_eq!(
            env.last().unwrap(),
            &("EXTRA_FLAG".to_owned(), "1".to_owned())
        );
        assert!(
            PaperProps::flat(4)
                .with_env("BAD=KEY", "x")
                .environment("x.jar")
                .is_err()
        );
    }

    #[test]
    fn jvm_props_use_colon_separators() {
        let url = "http://host.docker.internal:18080/minecraft/client";
        let props = PaperProps::flat(4).with_discovery(url);
        let env = props.environment("x.jar").unwrap();
        let opts = &env.iter().find(|(k, _)| k == "JVM_DD_OPTS").unwrap().1;
        // The spike's exact value: the image maps only the first colon of an entry to `=`.
        assert_eq!(
            opts,
            "paper.disableMigrationDelay=true \
             minecraft.api.discovery.host:http://host.docker.internal:18080/minecraft/client"
        );
        assert_eq!(
            props.create_args(),
            ["--add-host", "host.docker.internal:host-gateway"]
        );
        for (key, value) in [("a:b", "1"), ("a b", "1"), ("a", "1 2"), ("", "1")] {
            assert!(
                PaperProps::flat(4)
                    .with_jvm_prop(key, value)
                    .environment("x.jar")
                    .is_err(),
                "{key:?}={value:?} must be rejected"
            );
        }
    }

    #[test]
    fn proxies_patch_paper_global_and_spigot() {
        let cached = format!(
            "misc:\n  enable-nether: true\nproxies:\n{BUNGEE_DEFAULT_YML}  proxy-protocol: false\n\
             {VELOCITY_DEFAULT_YML}scoreboards:\n"
        );
        let velocity = PaperProps::flat(4).with_velocity("s3cret", false);
        let global = velocity.paper_global(&cached).unwrap();
        assert!(global.contains(
            "  velocity:\n    enabled: true\n    online-mode: false\n    secret: 's3cret'\n"
        ));
        assert!(global.contains(BUNGEE_DEFAULT_YML));
        assert!(global.contains("enable-nether: false"));
        assert_eq!(velocity.spigot_yml(), None);

        let bungee = PaperProps::flat(4).with_bungee(false);
        let global = bungee.paper_global(&cached).unwrap();
        assert!(global.contains("  bungee-cord:\n    online-mode: false\n"));
        assert!(global.contains(VELOCITY_DEFAULT_YML));
        assert_eq!(bungee.spigot_yml(), Some("settings:\n  bungeecord: true\n"));
        assert_eq!(
            PaperProps::flat(4)
                .with_bungee(true)
                .paper_global(&cached)
                .unwrap(),
            cached.replace("enable-nether: true", "enable-nether: false")
        );

        // A changed layout or an unquotable secret fails instead of booting unpatched.
        assert!(
            velocity
                .paper_global("misc:\n  enable-nether: true\n")
                .is_err()
        );
        assert!(
            PaperProps::flat(4)
                .with_velocity("it's", true)
                .paper_global(&cached)
                .is_err()
        );
        assert!(
            PaperProps::flat(4)
                .with_velocity("", true)
                .paper_global(&cached)
                .is_err()
        );
        let twice = format!("{cached}{VELOCITY_DEFAULT_YML}");
        assert!(velocity.paper_global(&twice).is_err());
        assert!(PaperProps::flat(4).paper_global("no nether").is_err());
    }

    #[test]
    fn port_lines() {
        assert_eq!(
            parse_port_line("127.0.0.1:49153\n"),
            Some(SocketAddr::from(([127, 0, 0, 1], 49153)))
        );
        assert_eq!(
            parse_port_line("[::1]:5000\n127.0.0.1:6000\n"),
            Some(SocketAddr::from(([127, 0, 0, 1], 6000)))
        );
        assert_eq!(parse_port_line("Error: no public port"), None);
    }

    #[test]
    fn current_run_starts_at_the_last_start_line() {
        let log = "[10:00:00] [Server thread/INFO]: Starting minecraft server version 26.3\n\
                   a\n[10:00:05] [Server thread/INFO]: All RegionFile I/O tasks to complete\n\
                   [10:01:00] [Server thread/INFO]: Starting minecraft server version 26.3\nb\n";
        let run = current_run(log);
        assert!(run.starts_with("[10:01:00]"));
        assert!(!run.contains(CLEAN_STOP_LINE));
        assert_eq!(current_run("no start"), "no start");
    }

    #[test]
    fn colours_are_stripped() {
        assert_eq!(
            strip_colours("\u{1b}[0;37mGame \u{a7}6frozen\u{1b}[0m\n"),
            "Game frozen"
        );
    }

    #[test]
    fn names_are_unique() {
        assert_ne!(unique_name(), unique_name());
        assert!(unique_name().starts_with("plank-throwaway-"));
    }
}
