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
//! throwaway, so throwaways start offline instead of downloading Paper. The image runs it with
//! `TYPE=CUSTOM`.
//!
//! A start, step by step (Linux test host, Paper 26.3-256):
//!
//! 1. `docker create` with [`PaperProps`]' environment (heap [`DEFAULT_MEMORY`], or
//!    [`MEMORY_ENV`] when set), no health check and the JDK AOT cache bind-mounted (Linux; see
//!    `aot_cache`);
//! 2. one `docker cp -` of a tar stream holding the runtime, the world, `bukkit.yml`, the patched
//!    `paper-global.yml` and every extra file ([`TarPlan`]; the AOT cache too where it cannot be
//!    mounted);
//! 3. `docker start`; the image writes `server.properties` and starts the JVM (about 5 s), Paper
//!    boots (about 5.5 s with the AOT cache, 9 s without);
//! 4. the start returns as soon as `docker logs --follow` shows Paper's `Done (...)! For help`
//!    line ([`DoneWatch`]), not on a health-check poll.
//!
//! The first start of each test process also removes throwaways that killed runs left behind
//! ([`remove_orphaned_throwaways`]).

use std::collections::HashMap;
use std::fs;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::Once;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use plank_types::{GameMode, UnsupportedSettings};

use crate::fixtures::target_dir;
use crate::rcon::{Rcon, RconTarget};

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

/// Label with the owning test process id (also the first number of the name).
const LABEL_PID: &str = "plank.throwaway.pid";

/// Label naming the machine boot and PID namespace the owning process id belongs to (Linux
/// only, see [`host_identity`]). The orphan check trusts the process id only when this matches
/// its own: a test process in another namespace (WSL, a CI container sharing the daemon) has
/// process ids this one cannot see.
const LABEL_HOST: &str = "plank.throwaway.host";

/// The name prefix of every throwaway (`plank-throwaway-<pid>-<n>-<suffix>`).
const NAME_PREFIX: &str = "plank-throwaway-";

/// The heap of a throwaway (`MEMORY`, also the initial heap) unless [`MEMORY_ENV`] or an explicit
/// `PaperProps::with_env("MEMORY", ...)` says otherwise. 768 MiB keep a throwaway near 1.1 GiB
/// resident (1500M: up to 1.9 GiB) and the differential suites run as fast as with more.
pub const DEFAULT_MEMORY: &str = "768M";

/// Environment variable of the test process that replaces [`DEFAULT_MEMORY`] for every throwaway
/// it starts, for example `PLANK_PAPER_MEMORY=1500M` (digits with an optional `K`, `M` or `G`).
pub const MEMORY_ENV: &str = "PLANK_PAPER_MEMORY";

/// Seconds Paper gets to save and stop (`docker create --stop-timeout`, `docker stop -t`).
const STOP_TIMEOUT_SECS: u32 = 180;

/// How long a start may take before it fails (Paper's `Done` line, see [`DoneWatch`]).
const START_TIMEOUT: Duration = Duration::from_mins(10);

/// RCON read timeout of [`ThrowawayPaper::rcon`] (`save-all flush` of a large world takes a
/// while); connecting gets [`RCON_CONNECT_TIMEOUT`].
const RCON_TIMEOUT: Duration = Duration::from_mins(2);

/// RCON connect and login timeout of [`ThrowawayPaper::rcon`].
const RCON_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// A throwaway that is not running and has not been for this long is an orphan, whoever owns
/// it: a live test only leaves its throwaway stopped (or created but not yet started) for a few
/// seconds while it provisions or restarts it.
const ORPHAN_IDLE: Duration = Duration::from_mins(30);

/// A running throwaway without a [`LABEL_HOST`] label (made by an older harness) whose owner
/// process id is gone is an orphan once it is this old (no test runs for two hours).
const LEGACY_ORPHAN_AGE: Duration = Duration::from_hours(2);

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

/// The host name tests use in a discovery URL; [`PaperProps::with_discovery`] rewrites it to
/// the host's loopback and runs the container on the host's network.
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
    /// Runs the container on the host's network (`--network host`): the only way a container
    /// reaches a service listening on the host when the Docker bridge cannot (some sandboxes
    /// drop container-to-host traffic). The server and RCON ports are then chosen by
    /// [`create`](ThrowawayPaper) and passed as `SERVER_PORT` and `RCON_PORT`.
    pub host_network: bool,
    /// Velocity modern forwarding, patched into `paper-global.yml` before the first boot.
    pub velocity: Option<PaperVelocity>,
    /// `BungeeCord` forwarding with this `proxies.bungee-cord.online-mode`; also writes a
    /// `spigot.yml` with `settings.bungeecord: true` before the first boot.
    pub bungee: Option<bool>,
    /// `proxies.proxy-protocol`: require a `HAProxy` PROXY protocol header before every
    /// connection and use the forwarded address.
    pub proxy_protocol: bool,
    /// The `unsupported-settings` keys set to true in `paper-global.yml`.
    pub unsupported: UnsupportedSettings,
    /// Keep the nether and the end enabled (`ALLOW_NETHER`, `misc.enable-nether`,
    /// `allow-end`), so `login.levels` lists all three. Off by default, so the other suites
    /// keep their startup time and a single level (D1).
    pub dimensions: bool,
    /// Run the vanilla server jar in this folder (and its jar's file name) instead of Paper:
    /// the benchmarks' third server. Nothing of Paper's (runtime cache, `paper-global.yml`,
    /// `bukkit.yml`, AOT cache) is used, and the throwaway skips Paper's clean-stop check.
    pub vanilla: Option<(PathBuf, String)>,
    /// The running container whose Paper runtime the throwaway copies when `vanilla` is not
    /// set. `None` is the 26.3 reference ([`REFERENCE_CONTAINER`]); a 26.4 throwaway names the
    /// 26.4 reference ([`PaperProps::with_runtime_container`]).
    pub runtime_container: Option<String>,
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
            host_network: false,
            velocity: None,
            bungee: None,
            proxy_protocol: false,
            unsupported: UnsupportedSettings::default(),
            dimensions: false,
            vanilla: None,
            runtime_container: None,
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

    /// Keeps the nether and the end enabled (see [`PaperProps::dimensions`]).
    #[must_use]
    pub fn with_dimensions(mut self) -> Self {
        self.dimensions = true;
        self
    }

    /// Runs the vanilla server jar `jar` found in the folder `dir` (the jar and, optionally, the
    /// `libraries/` and `versions/` its bundler unpacked) instead of Paper.
    #[must_use]
    pub fn with_vanilla(mut self, dir: &Path, jar: &str) -> Self {
        self.vanilla = Some((dir.to_owned(), jar.to_owned()));
        self
    }

    /// Copies the Paper runtime from `container` instead of the 26.3 reference, for a
    /// throwaway of another version. The container must be running when the throwaway starts
    /// (for 26.4, call `ensure_paper_26_4` first).
    #[must_use]
    pub fn with_runtime_container(mut self, container: &str) -> Self {
        self.runtime_container = Some(container.to_owned());
        self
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

    /// Turns on `proxies.proxy-protocol` in `paper-global.yml`.
    #[must_use]
    pub fn with_proxy_protocol(mut self) -> Self {
        self.proxy_protocol = true;
        self
    }

    /// Points Paper's authlib at a fake discovery document on the Docker host:
    /// [`DISCOVERY_HOST_PROPERTY`] goes into `JVM_DD_OPTS` and the container shares the host's
    /// network, so the fake is reached on the host's loopback. (`--add-host host-gateway` is
    /// not enough: some sandboxes drop container-to-host traffic on the Docker bridge.)
    #[must_use]
    pub fn with_discovery(self, discovery_url: &str) -> Self {
        let url = discovery_url.replace(DOCKER_HOST, "127.0.0.1");
        self.with_jvm_prop(DISCOVERY_HOST_PROPERTY, &url)
            .with_host_network()
    }

    /// Runs the container on the host's network (see [`PaperProps::host_network`]).
    #[must_use]
    pub fn with_host_network(mut self) -> Self {
        self.host_network = true;
        self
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

    /// The environment of the container (`-e KEY=VALUE`), in a stable order, with the heap of
    /// [`throwaway_memory`].
    fn environment(&self, jar: &str) -> Result<Vec<(String, String)>> {
        self.environment_with(jar, &throwaway_memory()?)
    }

    /// [`PaperProps::environment`] with `MEMORY` defaulting to `memory`.
    fn environment_with(&self, jar: &str, memory: &str) -> Result<Vec<(String, String)>> {
        let jvm_dd_opts = self.jvm_dd_opts()?;
        let mut env: Vec<(String, String)> = [
            ("EULA", "TRUE"),
            ("TYPE", "CUSTOM"),
            ("ONLINE_MODE", "FALSE"),
            ("ENFORCE_SECURE_PROFILE", "FALSE"),
            ("ENABLE_RCON", "TRUE"),
            ("RCON_PASSWORD", THROWAWAY_RCON_PASSWORD),
            (
                "ALLOW_NETHER",
                if self.dimensions { "TRUE" } else { "FALSE" },
            ),
            ("MEMORY", memory),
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
        if self.vanilla.is_some() {
            // Paper's `-Dpaper...` property means nothing to the vanilla server.
            env.retain(|(k, _)| k != "JVM_DD_OPTS");
        }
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

    /// `paper-global.yml` for this throwaway: the cached file with the Nether disabled, the
    /// login throttle off where the file has one ([`without_connection_throttle`]) and, when
    /// configured, the proxy sections patched. Each replaced block must occur exactly
    /// once, so a changed cached layout fails loudly instead of booting an unpatched server.
    fn paper_global(&self, cached: &str) -> Result<String> {
        if !cached.contains("enable-nether: true") && !cached.contains("enable-nether: false") {
            bail!("the cached paper-global.yml has no misc.enable-nether setting");
        }
        let mut global = if self.dimensions {
            cached.replace("enable-nether: false", "enable-nether: true")
        } else {
            cached.replace("enable-nether: true", "enable-nether: false")
        };
        if let Some(unthrottled) = without_connection_throttle(&global) {
            global = unthrottled;
        }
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
        if self.proxy_protocol {
            global = replace_once(
                &global,
                PROXY_PROTOCOL_DEFAULT_YML,
                "  proxy-protocol: true\n",
            )
            .context("patching proxies.proxy-protocol in paper-global.yml")?;
        }
        let unsupported = self.unsupported;
        for (key, on) in [
            (
                "allow-piston-duplication",
                unsupported.allow_piston_duplication,
            ),
            (
                "allow-unsafe-end-portal-teleportation",
                unsupported.allow_unsafe_end_portal_teleportation,
            ),
            ("allow-headless-pistons", unsupported.allow_headless_pistons),
            (
                "allow-permanent-block-break-exploits",
                unsupported.allow_permanent_block_break_exploits,
            ),
        ] {
            if on {
                global = replace_once(
                    &global,
                    &format!("  {key}: false\n"),
                    &format!("  {key}: true\n"),
                )
                .with_context(|| format!("patching unsupported-settings.{key}"))?;
            }
        }
        Ok(global)
    }

    /// The `spigot.yml` to copy before the first boot, if any (Spigot fills in every other
    /// default when it loads the file).
    fn spigot_yml(&self) -> Option<&'static str> {
        self.bungee.map(|_| SPIGOT_BUNGEE_YML)
    }
}

/// `paper-global.yml` with `misc.connection-throttle` set to -1 and every other byte kept, or
/// `None` when the file has no such key (26.3, which reads `bukkit.yml`). Paper 26.4 reads the
/// throttle only here; it takes over `bukkit.yml` only when it first writes or upgrades this
/// file.
pub(crate) fn without_connection_throttle(global: &str) -> Option<String> {
    let mut in_misc = false;
    let mut found = false;
    let patched = global
        .split_inclusive('\n')
        .map(|line| {
            let content = line.trim_end_matches(['\r', '\n']);
            if !content.starts_with([' ', '#']) && !content.is_empty() {
                in_misc = content == "misc:";
            } else if in_misc && content.starts_with("  connection-throttle:") {
                found = true;
                return format!("  connection-throttle: -1{}", &line[content.len()..]);
            }
            line.to_owned()
        })
        .collect();
    found.then_some(patched)
}

/// The default `proxies.velocity` block of Paper 26.3's `paper-global.yml`.
const VELOCITY_DEFAULT_YML: &str =
    "  velocity:\n    enabled: false\n    online-mode: true\n    secret: ''\n";

/// The default `proxies.bungee-cord` block of Paper 26.3's `paper-global.yml`.
const BUNGEE_DEFAULT_YML: &str = "  bungee-cord:\n    online-mode: true\n";

/// The default `proxies.proxy-protocol` line of Paper 26.3's `paper-global.yml`.
const PROXY_PROTOCOL_DEFAULT_YML: &str = "  proxy-protocol: false\n";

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

/// The default heap of this process' throwaways: [`MEMORY_ENV`] when set (and not empty), else
/// [`DEFAULT_MEMORY`].
pub fn throwaway_memory() -> Result<String> {
    memory_setting(std::env::var(MEMORY_ENV).ok().as_deref())
}

/// [`throwaway_memory`] for a given value of [`MEMORY_ENV`].
fn memory_setting(value: Option<&str>) -> Result<String> {
    match value.map(str::trim) {
        None | Some("") => Ok(DEFAULT_MEMORY.to_owned()),
        Some(value) => {
            let digits = value.trim_end_matches(['k', 'K', 'm', 'M', 'g', 'G']);
            if digits.is_empty()
                || value.len() - digits.len() > 1
                || !digits.bytes().all(|b| b.is_ascii_digit())
            {
                bail!("{MEMORY_ENV}={value:?} is not a heap size such as 768M or 2G");
            }
            Ok(value.to_owned())
        }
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

/// The `bukkit.yml` of a throwaway with [`PaperProps::dimensions`]: the End stays enabled.
const BUKKIT_YML_DIMENSIONS: &str = "settings:\n  allow-end: true\n  connection-throttle: -1\n";

/// A Paper server in a throwaway container. Dropping it runs `docker rm -f -v`, which also
/// removes its anonymous `/data` volume; before that, `latest.log` and `docker logs` are saved
/// under `target/plank-paper-logs/<container>/` (CI uploads them when a job fails).
#[derive(Debug)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent facts of one container: frozen, running, started before, vanilla"
)]
pub struct ThrowawayPaper {
    id: String,
    name: String,
    addr: SocketAddr,
    rcon_addr: SocketAddr,
    jar: String,
    frozen: bool,
    running: bool,
    /// The container was started at least once (its log may hold earlier `Done` lines).
    started_before: bool,
    /// A vanilla server ([`PaperProps::vanilla`]).
    vanilla: bool,
    /// The server and RCON addresses of a host-network container (nothing is published).
    host_ports: Option<(SocketAddr, SocketAddr)>,
    /// How long the last start took, from `docker start` to the `Done` line.
    last_boot: Duration,
}

impl ThrowawayPaper {
    /// Creates and starts a throwaway on a copy of `world` (copied to `/data/world` without its
    /// `session.lock`; a missing or empty directory starts a new world) and waits until Paper
    /// logged `Done` (at most 10 minutes).
    pub fn start(world: &Path, props: &PaperProps) -> Result<Self> {
        Self::start_with(world, props, &ThrowawayExtras::default())
    }

    /// Like [`ThrowawayPaper::start`], with extra files in `/data` (for example an `ops.json`
    /// with levels) and extra environment variables.
    pub fn start_with(world: &Path, props: &PaperProps, extras: &ThrowawayExtras) -> Result<Self> {
        static ORPHANS: Once = Once::new();
        ORPHANS.call_once(|| {
            remove_orphaned_throwaways();
        });
        let started = Instant::now();
        let cache = match &props.vanilla {
            Some((dir, jar)) => RuntimeCache::vanilla(dir, jar)?,
            None => RuntimeCache::ensure_from(
                props
                    .runtime_container
                    .as_deref()
                    .unwrap_or(REFERENCE_CONTAINER),
            )?,
        };
        let image = image();
        let aot = if props.vanilla.is_some() {
            None
        } else {
            aot_cache(&cache, &image)
        };
        let prepared = Instant::now();
        let (mut paper, copy) = Self::create(&cache, &image, aot.as_deref(), world, props, extras)?;
        let booting = Instant::now();
        paper.boot()?;
        println!(
            "[paper] {} ready after {:.1} s (runtime cache and AOT lookup {:.1} s, docker create \
             {:.1} s, copy {:.1} s, start until Done {:.1} s, AOT cache {})",
            paper.name,
            started.elapsed().as_secs_f64(),
            prepared.duration_since(started).as_secs_f64(),
            booting
                .duration_since(prepared)
                .saturating_sub(copy)
                .as_secs_f64(),
            copy.as_secs_f64(),
            booting.elapsed().as_secs_f64(),
            if aot.is_some() { "used" } else { "not used" }
        );
        Ok(paper)
    }

    /// Creates the container (not started) and copies everything into it; with `aot`, the JVM
    /// loads its classes from that AOT cache ([`aot_cache`]). Also returns how long the copy
    /// took.
    fn create(
        cache: &RuntimeCache,
        image: &str,
        aot: Option<&Path>,
        world: &Path,
        props: &PaperProps,
        extras: &ThrowawayExtras,
    ) -> Result<(Self, Duration)> {
        let name = unique_name();
        let mut args: Vec<String> = [
            "create",
            "--name",
            &name,
            "--label",
            &format!("{LABEL}=1"),
            "--label",
            &format!("{LABEL_PID}={}", std::process::id()),
            "--stop-timeout",
            &STOP_TIMEOUT_SECS.to_string(),
            // Readiness is Paper's `Done` line (`DoneWatch`); a health check would only run
            // `mc-health` in the container every few seconds for nothing.
            "--no-healthcheck",
        ]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
        // On the host's network there is nothing to publish: the server binds the host's
        // ports directly, so it gets two free ones.
        let host_ports = if props.host_network {
            args.push("--network".to_owned());
            args.push("host".to_owned());
            let (server, rcon) = free_port_pair()?;
            Some((
                SocketAddr::from(([127, 0, 0, 1], server)),
                SocketAddr::from(([127, 0, 0, 1], rcon)),
            ))
        } else {
            for mapping in ["127.0.0.1::25565", "127.0.0.1::25575"] {
                args.push("-p".to_owned());
                args.push(mapping.to_owned());
            }
            None
        };
        if let Some(host) = host_identity() {
            args.push("--label".to_owned());
            args.push(format!("{LABEL_HOST}={host}"));
        }
        // Validate and build everything before the container exists.
        let mut environment = props.environment(&cache.jar)?;
        if let Some((server, rcon)) = host_ports {
            environment.push(("SERVER_PORT".to_owned(), server.port().to_string()));
            environment.push(("RCON_PORT".to_owned(), rcon.port().to_string()));
        }
        let mut plan = if props.vanilla.is_some() {
            provision_vanilla_plan(cache, world, extras)?
        } else {
            let cached_global = fs::read_to_string(cache.dir.join("config/paper-global.yml"))
                .context("reading the cached paper-global.yml")?;
            let global = props.paper_global(&cached_global)?;
            provision_plan(cache, world, &global, props.spigot_yml(), extras)?
        };
        if props.dimensions && props.vanilla.is_none() {
            // After the plan's own `bukkit.yml` (a later entry replaces an earlier one), before
            // the extras, which still win.
            plan.add_bytes("bukkit.yml", BUKKIT_YML_DIMENSIONS);
        }
        if let Some(aot) = aot {
            let in_container = if let Some(mount) = aot_mount(aot) {
                args.push("--mount".to_owned());
                args.push(mount);
                AOT_MOUNT.to_owned()
            } else {
                plan.add_file(AOT_FILE, aot)?;
                format!("/data/{AOT_FILE}")
            };
            // Before the extras, so a test's own `JVM_XX_OPTS` would still win.
            environment.push((
                "JVM_XX_OPTS".to_owned(),
                format!("-XX:AOTCache={in_container}"),
            ));
        }
        args.extend(props.create_args());
        for (key, value) in environment.iter().chain(&extras.env) {
            args.push("-e".to_owned());
            args.push(format!("{key}={value}"));
        }
        args.push(image.to_owned());
        let id = docker(&args)
            .context("creating the throwaway Paper container (is Docker running?)")?
            .trim()
            .to_owned();
        if id.is_empty() {
            bail!("docker create printed no container id");
        }
        // From here on, `Drop` removes the container whatever fails.
        let paper = Self {
            id,
            name,
            addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            jar: cache.jar.clone(),
            rcon_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            frozen: false,
            running: false,
            started_before: false,
            vanilla: props.vanilla.is_some(),
            host_ports,
            last_boot: Duration::ZERO,
        };
        // Root-owned files (`TarPlan::new(0, 0)`): the server runs as root (`UID=0`, see
        // `PaperProps::environment`).
        let copying = Instant::now();
        plan.copy_into(&paper.id, "/data").context(
            "copying the Paper runtime, the world and the configuration into the throwaway",
        )?;
        Ok((paper, copying.elapsed()))
    }

    /// Starts the container, waits for Paper's `Done` line of this run and reads the published
    /// ports.
    fn boot(&mut self) -> Result<()> {
        // A restarted container's log still holds the earlier runs' `Done` lines.
        let seen = if self.started_before {
            done_lines(&docker_output_text(["logs", self.id.as_str()])?)
        } else {
            0
        };
        let started = Instant::now();
        docker(["start", self.id.as_str()])?;
        self.running = true;
        self.started_before = true;
        self.wait_done(seen)?;
        self.last_boot = started.elapsed();
        if let Some((addr, rcon)) = self.host_ports {
            self.addr = addr;
            self.rcon_addr = rcon;
            return Ok(());
        }
        let ports = docker(["port", self.id.as_str()])?;
        self.addr = published_port(&ports, 25565).with_context(|| {
            format!(
                "unexpected `docker port` output {ports:?} for {}",
                self.name
            )
        })?;
        self.rcon_addr = published_port(&ports, 25575).with_context(|| {
            format!(
                "unexpected `docker port` output {ports:?} for {}",
                self.name
            )
        })?;
        Ok(())
    }

    /// How long the last start took, from `docker start` to the `Done` line (the image's own
    /// start-up included).
    pub fn last_boot(&self) -> Duration {
        self.last_boot
    }

    /// Stops the server (saving the world) and starts it again on the same `/data`; returns
    /// how long the start took ([`ThrowawayPaper::last_boot`]).
    pub fn stop_and_boot(&mut self) -> Result<Duration> {
        self.stop_cleanly()?;
        self.boot()?;
        Ok(self.last_boot)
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

    /// Runs a console command through RCON and returns its output with colour codes removed and
    /// surrounding whitespace trimmed.
    ///
    /// Each call opens its own connection to the published RCON port with the native client
    /// ([`crate::rcon`], a few milliseconds), as `docker exec <id> rcon-cli <cmd>` did before
    /// (one connection per command, 60–90 ms); the reply text is the same.
    pub fn rcon(&self, cmd: &str) -> Result<String> {
        if !self.running {
            bail!("rcon `{cmd}`: throwaway {} is stopped", self.name);
        }
        let reply = (|| -> Result<String> {
            let mut rcon = Rcon::connect(
                self.rcon_addr,
                THROWAWAY_RCON_PASSWORD,
                RCON_CONNECT_TIMEOUT,
            )?;
            rcon.set_timeout(RCON_TIMEOUT)?;
            rcon.command(cmd)
        })()
        .with_context(|| format!("rcon `{cmd}` in {}", self.name))?;
        Ok(strip_colours(&reply))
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
        if self.vanilla {
            return Ok(());
        }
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

    /// Waits until the log holds more than `seen` `Done` lines (this run's), failing early when
    /// the container stops and after [`START_TIMEOUT`], with the end of `docker logs`.
    fn wait_done(&self, seen: usize) -> Result<()> {
        let deadline = Instant::now() + START_TIMEOUT;
        let mut watch = DoneWatch::follow(&self.id)?;
        let mut done = 0;
        let mut refollows = 0;
        loop {
            match watch.next(deadline.saturating_duration_since(Instant::now())) {
                DoneEvent::Done => {
                    done += 1;
                    if done > seen {
                        return Ok(());
                    }
                }
                DoneEvent::Stopped => {
                    let state = docker(["inspect", "--format", "{{.State.Status}}", &self.id])
                        .map_or_else(|e| format!("{e:#}"), |s| s.trim().to_owned());
                    // `docker logs` ended although the container runs: follow it again (from
                    // its first line, so the count starts over).
                    if state == "running" && refollows < 3 {
                        refollows += 1;
                        watch = DoneWatch::follow(&self.id)?;
                        done = 0;
                        continue;
                    }
                    bail!(
                        "throwaway {} stopped before Paper was ready ({state}); docker logs:\n{}",
                        self.name,
                        tail(&docker_logs(&self.id), 40)
                    );
                }
                DoneEvent::Pending if Instant::now() >= deadline => bail!(
                    "throwaway {} was not ready after {} s (no `Done` line); docker logs:\n{}",
                    self.name,
                    START_TIMEOUT.as_secs(),
                    tail(&docker_logs(&self.id), 40)
                ),
                DoneEvent::Pending => {}
            }
        }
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

/// The image every throwaway runs (`itzg/minecraft-server:<PAPER_IMAGE_TAG or java25>`).
fn image() -> String {
    format!(
        "itzg/minecraft-server:{}",
        std::env::var("PAPER_IMAGE_TAG").unwrap_or_else(|_| DEFAULT_IMAGE_TAG.to_owned())
    )
}

/// Environment variable of the test process that turns the AOT cache off
/// (`PLANK_PAPER_AOT=0`, also `false` or `off`).
pub const AOT_ENV: &str = "PLANK_PAPER_AOT";

/// Where a throwaway finds its AOT cache when it is copied in, relative to `/data`.
const AOT_FILE: &str = ".plank-aot/paper.aot";

/// Where a throwaway finds its AOT cache when it is bind-mounted (read-only).
const AOT_MOUNT: &str = "/plank-aot/paper.aot";

/// The `--mount` value that shares the AOT cache file read-only with a throwaway, when that is
/// possible: on Linux with a local daemon (`DOCKER_HOST` unset or a `unix://` socket), where
/// the file is shared without a copy (copying its 160 MB took 1–1.7 s per start on the test
/// host) and every throwaway maps the same pages. Docker Desktop shares host files through a
/// slower file system, and a remote daemon cannot see them: there the file is copied in.
fn aot_mount(aot: &Path) -> Option<String> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let local = match std::env::var("DOCKER_HOST") {
        Ok(host) => host.trim().is_empty() || host.trim().starts_with("unix://"),
        Err(_) => true,
    };
    let source = aot.to_str()?;
    (local && aot.is_absolute() && !source.contains([',', '"', '\n']))
        .then(|| format!("type=bind,source={source},target={AOT_MOUNT},readonly"))
}

/// A training run that stopped this long ago without finishing left its lock behind.
const AOT_LOCK_STALE: Duration = Duration::from_mins(20);

/// The JDK ahead-of-time cache of the throwaway JVM (JEP 483 and 514, JDK 25), made on first
/// use: Paper then finds its classes already loaded and linked and logs `Done` about 10.8 s
/// after `docker start` instead of 14.1 s (the image's init included; Linux test host, Paper
/// 26.3-256), and the throwaway's resident memory drops slightly (1.07 GiB against 1.10–1.15 GiB
/// at 768M). It changes how classes get into the JVM, not what runs. The file (about 160 MB) is
/// bind-mounted read-only where possible ([`aot_mount`]), else copied in with the runtime.
///
/// The cache file is `target/plank-paper-cache/aot/<build>/<jar size>-<jar mtime>-<image>.aot`:
/// keyed by the server jar (the runtime cache's, copied with its size and modification time,
/// which the JVM checks too) and the image id (its JDK), so a stale cache is never used. A
/// missing cache is made by one training throwaway (a new flat world booted to `Done` with
/// `-XX:AOTCacheOutput` and stopped; about 30 s, once per build and image); a concurrent test
/// process that finds the training running starts without the cache. The JVM itself refuses a
/// cache that does not match and then boots as without one. `PLANK_PAPER_AOT=0` turns it off.
fn aot_cache(cache: &RuntimeCache, image: &str) -> Option<PathBuf> {
    let setting = std::env::var(AOT_ENV).unwrap_or_default();
    if matches!(
        setting.trim().to_ascii_lowercase().as_str(),
        "0" | "false" | "off"
    ) {
        return None;
    }
    let image_id = docker(["image", "inspect", "--format", "{{.Id}}", image]).ok()?;
    let image_id: String = image_id
        .trim()
        .trim_start_matches("sha256:")
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(16)
        .collect();
    let jar = fs::metadata(cache.dir.join(&cache.jar)).ok()?;
    let build = cache.jar.trim_end_matches(".jar");
    let dir = target_dir()
        .join("plank-paper-cache")
        .join("aot")
        .join(build);
    let path = dir.join(format!("{}-{}-{image_id}.aot", jar.len(), mtime(&jar)));
    if path.is_file() {
        return Some(path);
    }
    fs::create_dir_all(&dir).ok()?;
    let lock = path.with_extension("lock");
    let stale = fs::metadata(&lock)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age > AOT_LOCK_STALE);
    if stale {
        fs::remove_file(&lock).ok();
    }
    // Another test process is training: start without the cache rather than wait.
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&lock)
        .ok()?;
    let started = Instant::now();
    let trained = train_aot(cache, image, &path);
    fs::remove_file(&lock).ok();
    match trained {
        Ok(size) => {
            println!(
                "[paper] made the JDK AOT cache {} ({} MB) in {:.1} s",
                path.display(),
                size / 1_000_000,
                started.elapsed().as_secs_f64()
            );
            Some(path)
        }
        Err(e) => {
            eprintln!("warning: no JDK AOT cache for the throwaways ({e:#}); starting without it");
            None
        }
    }
}

/// Boots a training throwaway with `-XX:AOTCacheOutput`, stops it (the JVM writes the cache
/// as it exits) and moves the cache to `path`; returns its size.
fn train_aot(cache: &RuntimeCache, image: &str, path: &Path) -> Result<u64> {
    let empty = tempfile::tempdir()?;
    let extras = ThrowawayExtras::default()
        .env("JVM_XX_OPTS", "-XX:AOTCacheOutput=/data/plank-training.aot");
    let (mut paper, _) = ThrowawayPaper::create(
        cache,
        image,
        None,
        empty.path(),
        &PaperProps::flat(2),
        &extras,
    )?;
    paper.boot()?;
    paper.stop_cleanly()?;
    let partial = path.with_extension(format!("{}.part", std::process::id()));
    fs::remove_file(&partial).ok();
    paper.copy_out("/data/plank-training.aot", &partial)?;
    drop(paper);
    let size = fs::metadata(&partial)?.len();
    if size < 1_000_000 {
        fs::remove_file(&partial).ok();
        bail!("the training run wrote an AOT cache of only {size} bytes");
    }
    fs::rename(&partial, path)
        .with_context(|| format!("moving the AOT cache to {}", path.display()))?;
    Ok(size)
}

/// Everything a new throwaway gets in `/data` before its first start, as one tar stream: the
/// runtime cache, the world (without its `session.lock`), `bukkit.yml`, the patched
/// `config/paper-global.yml`, the optional `spigot.yml` and the extra files, in that order. A
/// later entry replaces an earlier one with the same path, so the extra files win.
fn provision_plan(
    cache: &RuntimeCache,
    world: &Path,
    global: &str,
    spigot: Option<&str>,
    extras: &ThrowawayExtras,
) -> Result<TarPlan> {
    let mut plan = TarPlan::new(0, 0);
    plan.add_tree(&cache.dir, "", &|_| true)?;
    if world.is_dir() && fs::read_dir(world)?.next().is_some() {
        plan.add_tree(world, "world", &|rel| rel != Path::new("session.lock"))?;
    }
    plan.add_bytes("bukkit.yml", BUKKIT_YML);
    // Paper 26.3 reads the nether switch from `paper-global.yml` (`misc.enable-nether`); the
    // `allow-nether` property (`ALLOW_NETHER`) is only migrated into it from configs older
    // than version 31, and the cached config is already current. `PaperProps::paper_global`
    // disables it so `login.levels` holds only the overworld (D1), and patches the proxies.
    plan.add_bytes("config/paper-global.yml", global);
    if let Some(spigot) = spigot {
        plan.add_bytes("spigot.yml", spigot);
    }
    for (path, contents) in &extras.files {
        plan.add_bytes(path.trim_start_matches('/'), contents.clone());
    }
    Ok(plan)
}

/// [`provision_plan`] for a vanilla server: the unpacked runtime (the jar, `libraries/`,
/// `versions/`), the world and the extra files, and none of Paper's configuration.
fn provision_vanilla_plan(
    cache: &RuntimeCache,
    world: &Path,
    extras: &ThrowawayExtras,
) -> Result<TarPlan> {
    let mut plan = TarPlan::new(0, 0);
    plan.add_tree(&cache.dir, "", &|_| true)?;
    if world.is_dir() && fs::read_dir(world)?.next().is_some() {
        plan.add_tree(world, "world", &|rel| rel != Path::new("session.lock"))?;
        // Paper keeps the overworld's `world_gen_settings.dat` only under the dimension's own
        // folder; vanilla reads it from the world's root `data/minecraft/` and refuses a world
        // without it ("Overworld settings missing"). Give it the same file there.
        let own = world.join(VANILLA_SETTINGS_OWN);
        if own.is_file() && !world.join(VANILLA_SETTINGS_ROOT).exists() {
            plan.add_file(&format!("world/{VANILLA_SETTINGS_ROOT}"), &own)?;
        }
    }
    for (path, contents) in &extras.files {
        plan.add_bytes(path.trim_start_matches('/'), contents.clone());
    }
    Ok(plan)
}

/// The overworld's world generation settings inside a Paper 26.3 world folder.
const VANILLA_SETTINGS_OWN: &str =
    "dimensions/minecraft/overworld/data/minecraft/world_gen_settings.dat";

/// Where vanilla 26.3 reads the world generation settings from.
const VANILLA_SETTINGS_ROOT: &str = "data/minecraft/world_gen_settings.dat";

/// A tar archive (POSIX ustar, PAX headers for long paths) streamed into a container with one
/// `docker cp - <container>:<dir>`: one Docker round trip for a whole runtime, world and
/// configuration instead of one `docker cp` per file or folder, and no staging copy on disk.
///
/// Docker keeps the archive's owner, so entries carry the owner given to [`TarPlan::new`].
/// Files keep their permission bits and modification time.
#[derive(Debug, Clone)]
pub struct TarPlan {
    entries: Vec<TarEntry>,
    uid: u32,
    gid: u32,
}

#[derive(Debug, Clone)]
struct TarEntry {
    /// `/`-separated path inside the archive; directories end with `/`.
    name: String,
    body: TarBody,
    mode: u32,
    mtime: u64,
}

#[derive(Debug, Clone)]
enum TarBody {
    Dir,
    File { path: PathBuf, size: u64 },
    Bytes(Vec<u8>),
}

impl TarPlan {
    /// An empty archive whose entries belong to `uid:gid`.
    pub fn new(uid: u32, gid: u32) -> Self {
        Self {
            entries: Vec::new(),
            uid,
            gid,
        }
    }

    /// Adds the directory `source` as `prefix` (`""`: its contents go to the destination
    /// directory itself) with everything below it: directories always, files when
    /// `keep(path relative to source)` holds. Symbolic links are followed.
    pub fn add_tree(
        &mut self,
        source: &Path,
        prefix: &str,
        keep: &dyn Fn(&Path) -> bool,
    ) -> Result<()> {
        let prefix = prefix.trim_matches('/');
        if !prefix.is_empty() {
            let meta =
                fs::metadata(source).with_context(|| format!("reading {}", source.display()))?;
            self.push_dir(prefix, &meta);
        }
        self.walk(source, source, prefix, keep)
    }

    fn walk(
        &mut self,
        base: &Path,
        dir: &Path,
        prefix: &str,
        keep: &dyn Fn(&Path) -> bool,
    ) -> Result<()> {
        let mut entries = fs::read_dir(dir)
            .with_context(|| format!("listing {}", dir.display()))?
            .collect::<std::io::Result<Vec<_>>>()?;
        entries.sort_by_key(fs::DirEntry::file_name);
        for entry in entries {
            let path = entry.path();
            let relative = path.strip_prefix(base).unwrap_or(&path).to_path_buf();
            let mut name = prefix.to_owned();
            for part in relative.components() {
                if !name.is_empty() {
                    name.push('/');
                }
                name.push_str(&part.as_os_str().to_string_lossy());
            }
            let meta =
                fs::metadata(&path).with_context(|| format!("reading {}", path.display()))?;
            if meta.is_dir() {
                self.push_dir(&name, &meta);
                self.walk(base, &path, prefix, keep)?;
            } else if meta.is_file() && keep(&relative) {
                self.entries.push(TarEntry {
                    name,
                    body: TarBody::File {
                        path: path.clone(),
                        size: meta.len(),
                    },
                    mode: file_mode(&meta, 0o644),
                    mtime: mtime(&meta),
                });
            }
        }
        Ok(())
    }

    fn push_dir(&mut self, name: &str, meta: &fs::Metadata) {
        self.entries.push(TarEntry {
            name: format!("{}/", name.trim_end_matches('/')),
            body: TarBody::Dir,
            mode: file_mode(meta, 0o755),
            mtime: mtime(meta),
        });
    }

    /// Adds the directory `name` (mode 0755). Docker creates missing parent directories of an
    /// entry itself, but owned by root: add them when the owner matters.
    pub fn add_dir(&mut self, name: &str) {
        self.entries.push(TarEntry {
            name: format!("{}/", name.trim_matches('/')),
            body: TarBody::Dir,
            mode: 0o755,
            mtime: unix_now(),
        });
    }

    /// Adds the host file `source` as `name`.
    pub fn add_file(&mut self, name: &str, source: &Path) -> Result<()> {
        let meta = fs::metadata(source).with_context(|| format!("reading {}", source.display()))?;
        if !meta.is_file() {
            bail!("{} is not a file", source.display());
        }
        self.entries.push(TarEntry {
            name: name.trim_start_matches('/').to_owned(),
            body: TarBody::File {
                path: source.to_path_buf(),
                size: meta.len(),
            },
            mode: file_mode(&meta, 0o644),
            mtime: mtime(&meta),
        });
        Ok(())
    }

    /// Adds a file with these contents as `name` (mode 0644, modified now).
    pub fn add_bytes(&mut self, name: &str, contents: impl Into<Vec<u8>>) {
        self.entries.push(TarEntry {
            name: name.trim_start_matches('/').to_owned(),
            body: TarBody::Bytes(contents.into()),
            mode: 0o644,
            mtime: unix_now(),
        });
    }

    /// The paths in the archive, in order, without the entries a later one replaces.
    pub fn names(&self) -> Vec<&str> {
        self.effective().map(|e| e.name.as_str()).collect()
    }

    /// The entries that end up in the archive: the last one of each path.
    fn effective(&self) -> impl Iterator<Item = &TarEntry> {
        let mut last: HashMap<&str, usize> = HashMap::new();
        for (index, entry) in self.entries.iter().enumerate() {
            last.insert(entry.name.as_str(), index);
        }
        self.entries
            .iter()
            .enumerate()
            .filter(move |(index, entry)| last.get(entry.name.as_str()) == Some(index))
            .map(|(_, entry)| entry)
    }

    /// Writes the archive.
    pub fn write_to(&self, out: &mut dyn std::io::Write) -> Result<()> {
        for entry in self.effective() {
            match &entry.body {
                TarBody::Dir => {
                    self.write_header(out, &entry.name, b'5', entry.mode, 0, entry.mtime)?;
                }
                TarBody::Bytes(bytes) => {
                    self.write_header(
                        out,
                        &entry.name,
                        b'0',
                        entry.mode,
                        len64(bytes.len()),
                        entry.mtime,
                    )?;
                    out.write_all(bytes)?;
                    write_padding(out, len64(bytes.len()))?;
                }
                TarBody::File { path, size } => {
                    self.write_header(out, &entry.name, b'0', entry.mode, *size, entry.mtime)?;
                    let file = fs::File::open(path)
                        .with_context(|| format!("opening {}", path.display()))?;
                    let copied = std::io::copy(&mut file.take(*size), out)
                        .with_context(|| format!("streaming {}", path.display()))?;
                    if copied != *size {
                        bail!("{} shrank while it was copied", path.display());
                    }
                    write_padding(out, *size)?;
                }
            }
        }
        out.write_all(&[0; 1024])?;
        Ok(())
    }

    /// Streams the archive into `container` (created, running or stopped) below `dir` with
    /// `docker cp - <container>:<dir>`.
    pub fn copy_into(&self, container: &str, dir: &str) -> Result<()> {
        let mut child = Command::new("docker")
            .args(["cp", "-", &format!("{container}:{dir}")])
            // Git Bash on Windows rewrites arguments that look like POSIX paths (`/data/...`).
            .env("MSYS_NO_PATHCONV", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .context("running docker cp (is Docker installed and on PATH?)")?;
        let written = match child.stdin.take() {
            Some(stdin) => {
                let mut stdin = std::io::BufWriter::with_capacity(1 << 20, stdin);
                self.write_to(&mut stdin)
                    .and_then(|()| stdin.flush().map_err(anyhow::Error::from))
            }
            None => Err(anyhow::anyhow!("docker cp has no standard input")),
        };
        let output = child.wait_with_output().context("waiting for docker cp")?;
        if !output.status.success() {
            bail!(
                "`docker cp - {container}:{dir}` failed with {}: {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        written.with_context(|| format!("streaming the archive to {container}:{dir}"))
    }

    /// One header (with a PAX header before it when the path does not fit the ustar fields).
    fn write_header(
        &self,
        out: &mut dyn std::io::Write,
        name: &str,
        kind: u8,
        mode: u32,
        size: u64,
        mtime: u64,
    ) -> Result<()> {
        let (prefix, short) = if let Some(split) = split_ustar_name(name) {
            split
        } else {
            let record = pax_record("path", name);
            let pax_name = format!("PaxHeaders/{}", tail_bytes(name, 80));
            out.write_all(&ustar_header(
                "",
                &pax_name,
                b'x',
                0o644,
                len64(record.len()),
                mtime,
                self.uid,
                self.gid,
            )?)?;
            out.write_all(record.as_bytes())?;
            write_padding(out, len64(record.len()))?;
            ("", tail_bytes(name, 100))
        };
        out.write_all(&ustar_header(
            prefix, short, kind, mode, size, mtime, self.uid, self.gid,
        )?)?;
        Ok(())
    }
}

/// Splits a path into the ustar `prefix` (at most 155 bytes) and `name` (at most 100 bytes)
/// fields, or `None` when it cannot be split at a `/` that way.
fn split_ustar_name(name: &str) -> Option<(&str, &str)> {
    if name.len() <= 100 {
        return Some(("", name));
    }
    // A directory's trailing `/` belongs to the name part.
    let search = name.strip_suffix('/').unwrap_or(name);
    search
        .char_indices()
        .filter(|&(i, c)| c == '/' && i <= 155 && name.len() - i - 1 <= 100 && i > 0)
        .map(|(i, _)| (&name[..i], &name[i + 1..]))
        .next()
}

/// The last at most `max` bytes of `text`, cut at a character boundary.
fn tail_bytes(text: &str, max: usize) -> &str {
    let mut start = text.len().saturating_sub(max);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    &text[start..]
}

/// One PAX extended header record: `<length> <key>=<value>\n`, the length counting itself.
fn pax_record(key: &str, value: &str) -> String {
    let body = format!(" {key}={value}\n");
    let mut length = body.len() + 1;
    while (length.to_string().len() + body.len()) != length {
        length = length.to_string().len() + body.len();
    }
    format!("{length}{body}")
}

/// A 512-byte ustar header.
#[allow(clippy::too_many_arguments, reason = "the fields of one ustar header")]
fn ustar_header(
    prefix: &str,
    name: &str,
    kind: u8,
    mode: u32,
    size: u64,
    mtime: u64,
    uid: u32,
    gid: u32,
) -> Result<[u8; 512]> {
    let mut header = [0_u8; 512];
    put_bytes(&mut header[0..100], name)?;
    put_octal(&mut header[100..108], u64::from(mode))?;
    put_octal(&mut header[108..116], u64::from(uid))?;
    put_octal(&mut header[116..124], u64::from(gid))?;
    put_octal(&mut header[124..136], size)?;
    put_octal(&mut header[136..148], mtime)?;
    header[148..156].fill(b' ');
    header[156] = kind;
    header[257..263].copy_from_slice(b"ustar\0");
    header[263..265].copy_from_slice(b"00");
    put_bytes(&mut header[345..500], prefix)?;
    let sum: u32 = header.iter().map(|&b| u32::from(b)).sum();
    put_bytes(&mut header[148..156], &format!("{sum:06o}\0 "))?;
    Ok(header)
}

fn put_bytes(field: &mut [u8], text: &str) -> Result<()> {
    let bytes = text.as_bytes();
    if bytes.len() > field.len() {
        bail!(
            "{text:?} does not fit a {}-byte tar header field",
            field.len()
        );
    }
    field[..bytes.len()].copy_from_slice(bytes);
    Ok(())
}

/// An octal number filling the field but its last byte (a NUL).
fn put_octal(field: &mut [u8], value: u64) -> Result<()> {
    let digits = field.len() - 1;
    let text = format!("{value:0digits$o}");
    if text.len() > digits {
        bail!(
            "{value} does not fit a {}-byte tar header field",
            field.len()
        );
    }
    put_bytes(field, &text)
}

/// Zero bytes up to the next 512-byte boundary after `size` bytes of data.
fn write_padding(out: &mut dyn std::io::Write, size: u64) -> Result<()> {
    let rest = usize::try_from(size % 512).unwrap_or(0);
    if rest != 0 {
        out.write_all(&[0; 512][rest..])?;
    }
    Ok(())
}

fn len64(len: usize) -> u64 {
    u64::try_from(len).unwrap_or(u64::MAX)
}

/// The permission bits of a file or directory (`default` where the platform has none).
#[cfg(unix)]
fn file_mode(meta: &fs::Metadata, _default: u32) -> u32 {
    use std::os::unix::fs::PermissionsExt as _;
    meta.permissions().mode() & 0o7777
}

/// The permission bits of a file or directory (`default` where the platform has none).
#[cfg(not(unix))]
fn file_mode(_meta: &fs::Metadata, default: u32) -> u32 {
    default
}

/// Modification time in Unix seconds (0 when unknown).
fn mtime(meta: &fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs())
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Whether a log line is Paper's start-up summary (`Done (8.123s)! For help, type "help"`).
fn is_done_line(line: &str) -> bool {
    line.contains("Done (") && line.contains(")! For help")
}

/// How many [`is_done_line`] lines `text` holds (one per completed server start).
fn done_lines(text: &str) -> usize {
    text.lines().filter(|line| is_done_line(line)).count()
}

/// What [`DoneWatch::next`] saw.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DoneEvent {
    /// A `Done (...)! For help` line.
    Done,
    /// The log stream ended: the container stopped (or `docker logs` failed).
    Stopped,
    /// Nothing within the wait.
    Pending,
}

/// Follows `docker logs --follow <container>` and reports every Paper `Done (...)! For help`
/// line as soon as it is written: a start is noticed within milliseconds instead of on the
/// next health check (`mc-health` every few seconds) and the next poll of the health status.
/// The stream starts at the container's first log line, so a restarted container shows its
/// earlier runs' `Done` lines first. Dropping the watch ends `docker logs`.
#[derive(Debug)]
pub struct DoneWatch {
    child: Child,
    events: Receiver<bool>,
}

impl DoneWatch {
    /// Starts following the log of `container` (which should be running).
    pub fn follow(container: &str) -> Result<Self> {
        let mut child = Command::new("docker")
            .args(["logs", "--follow", container])
            .env("MSYS_NO_PATHCONV", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("running docker logs --follow (is Docker installed and on PATH?)")?;
        let stdout = child
            .stdout
            .take()
            .context("docker logs --follow has no standard output")?;
        let (sender, events) = mpsc::channel();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut line = Vec::new();
            loop {
                line.clear();
                match reader.read_until(b'\n', &mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        if is_done_line(&String::from_utf8_lossy(&line))
                            && sender.send(true).is_err()
                        {
                            return;
                        }
                    }
                }
            }
            let _ = sender.send(false);
        });
        Ok(Self { child, events })
    }

    /// Waits at most `wait` for the next `Done` line.
    pub fn next(&self, wait: Duration) -> DoneEvent {
        match self.events.recv_timeout(wait) {
            Ok(true) => DoneEvent::Done,
            Ok(false) | Err(RecvTimeoutError::Disconnected) => DoneEvent::Stopped,
            Err(RecvTimeoutError::Timeout) => DoneEvent::Pending,
        }
    }
}

impl Drop for DoneWatch {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Removes throwaways that killed test runs left behind, with their anonymous volumes, and
/// returns their names. The first [`ThrowawayPaper::start`] of every test process runs it.
///
/// Only containers named `plank-throwaway-*` that carry the `plank.throwaway` label are looked
/// at (never the long-lived reference containers, never anything else), and of those only:
///
/// * a throwaway whose owning test process (label `plank.throwaway.pid`, also in the name) is
///   gone, when it was made in this machine boot and PID namespace (label
///   `plank.throwaway.host`; Linux only: elsewhere process ids are not checked at all);
/// * a throwaway that is not running and has not been for 30 minutes (a live test leaves its
///   throwaway stopped, or created but not started, for seconds only);
/// * a running throwaway of an older harness (no host label) whose process id is gone here,
///   once it is two hours old.
///
/// Parallel test processes start throwaways side by side: a live sibling's container never
/// matches (its owner is alive, and it is never stopped for long).
pub fn remove_orphaned_throwaways() -> Vec<String> {
    let listing = match docker([
        "ps",
        "-a",
        "--filter",
        &format!("label={LABEL}"),
        "--format",
        "{{.ID}}\t{{.Names}}",
    ]) {
        Ok(listing) => listing,
        Err(e) => {
            eprintln!("warning: could not list leftover throwaways: {e:#}");
            return Vec::new();
        }
    };
    let ids: Vec<&str> = listing
        .lines()
        .filter_map(|line| {
            let (id, name) = line.split_once('\t')?;
            name.trim().starts_with(NAME_PREFIX).then_some(id.trim())
        })
        .collect();
    if ids.is_empty() {
        return Vec::new();
    }
    let format = format!(
        "{{{{.Id}}}}\t{{{{.Name}}}}\t{{{{.State.Status}}}}\t{{{{.Created}}}}\t\
         {{{{.State.FinishedAt}}}}\t{{{{index .Config.Labels \"{LABEL_PID}\"}}}}\t\
         {{{{index .Config.Labels \"{LABEL_HOST}\"}}}}"
    );
    let mut args = vec!["inspect", "--format", format.as_str()];
    args.extend(ids);
    // A container removed in between makes `docker inspect` fail for that id only.
    let inspected = match docker_raw(&args) {
        Ok(out) => String::from_utf8_lossy(&out.stdout).into_owned(),
        Err(e) => {
            eprintln!("warning: could not inspect leftover throwaways: {e:#}");
            return Vec::new();
        }
    };
    let own_host = host_identity();
    let now = unix_now();
    let mut removed = Vec::new();
    for leftover in inspected.lines().filter_map(Leftover::parse) {
        let Some(reason) = orphan_reason(&leftover, now, own_host.as_deref(), &process_alive)
        else {
            continue;
        };
        match docker(["rm", "-f", "-v", leftover.id.as_str()]) {
            Ok(_) => {
                eprintln!(
                    "[paper] removed leftover throwaway {} ({reason})",
                    leftover.name
                );
                removed.push(leftover.name);
            }
            Err(e) if format!("{e:#}").contains("No such container") => {}
            Err(e) => eprintln!(
                "warning: could not remove leftover throwaway {}: {e:#}",
                leftover.name
            ),
        }
    }
    removed
}

/// One throwaway as [`remove_orphaned_throwaways`] inspects it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Leftover {
    id: String,
    name: String,
    /// `created`, `exited` or `dead`: not running and not about to.
    stopped: bool,
    /// Creation time (Unix seconds).
    created: Option<u64>,
    /// When it last stopped (Unix seconds); `None` if it never ran.
    finished: Option<u64>,
    /// The owning process id (label, else the name).
    pid: Option<u32>,
    /// The host label.
    host: Option<String>,
}

impl Leftover {
    /// One line of the `docker inspect` format of [`remove_orphaned_throwaways`].
    fn parse(line: &str) -> Option<Self> {
        let fields: Vec<&str> = line.split('\t').map(str::trim).collect();
        let [id, name, status, created, finished, pid, host] = fields[..] else {
            return None;
        };
        let name = name.trim_start_matches('/').to_owned();
        if id.is_empty() || !name.starts_with(NAME_PREFIX) {
            return None;
        }
        let pid = pid.parse().ok().or_else(|| pid_from_name(&name));
        Some(Self {
            id: id.to_owned(),
            name,
            stopped: matches!(status, "created" | "exited" | "dead"),
            created: unix_seconds(created),
            finished: unix_seconds(finished),
            pid,
            host: (!host.is_empty() && host != "<no value>").then(|| host.to_owned()),
        })
    }
}

/// Why `leftover` is an orphan, or `None` if it may still belong to a live test (see
/// [`remove_orphaned_throwaways`]). `alive` tells whether a process id runs here (`None`: it
/// cannot tell).
fn orphan_reason(
    leftover: &Leftover,
    now: u64,
    own_host: Option<&str>,
    alive: &dyn Fn(u32) -> Option<bool>,
) -> Option<String> {
    if !leftover.name.starts_with(NAME_PREFIX) {
        return None;
    }
    let gone = |pid: u32| alive(pid) == Some(false);
    let age = |since: Option<u64>| since.map(|t| now.saturating_sub(t));
    if let (Some(own), Some(host), Some(pid)) = (own_host, leftover.host.as_deref(), leftover.pid)
        && own == host
        && gone(pid)
    {
        return Some(format!("its test process {pid} is gone"));
    }
    if leftover.stopped {
        let idle_since = leftover.finished.max(leftover.created);
        if let Some(idle) = age(idle_since)
            && idle >= ORPHAN_IDLE.as_secs()
        {
            return Some(format!("not running for {} min", idle / 60));
        }
    }
    if leftover.host.is_none()
        && own_host.is_some()
        && let Some(pid) = leftover.pid
        && gone(pid)
        && age(leftover.created).is_some_and(|a| a >= LEGACY_ORPHAN_AGE.as_secs())
    {
        return Some(format!(
            "made by an older harness more than two hours ago; its test process {pid} is gone"
        ));
    }
    None
}

/// The process id in a throwaway name (`plank-throwaway-<pid>-<n>-<suffix>`).
fn pid_from_name(name: &str) -> Option<u32> {
    name.strip_prefix(NAME_PREFIX)?
        .split('-')
        .next()?
        .parse()
        .ok()
}

/// Whether a process with this id runs (Linux: `/proc/<pid>` exists); `None` where that cannot
/// be told.
fn process_alive(pid: u32) -> Option<bool> {
    if pid == std::process::id() {
        return Some(true);
    }
    if cfg!(target_os = "linux") && Path::new("/proc/self").exists() {
        return Some(Path::new("/proc").join(pid.to_string()).exists());
    }
    None
}

/// The machine boot and PID namespace this process' id belongs to
/// (`<boot id>/pid:[<namespace inode>]`), on Linux; `None` elsewhere. Two processes with the
/// same identity see each other's process ids.
fn host_identity() -> Option<String> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let boot = fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
    let namespace = fs::read_link("/proc/self/ns/pid").ok()?;
    Some(format!("{}/{}", boot.trim(), namespace.to_string_lossy()))
}

/// Unix seconds of a UTC timestamp as Docker prints it (`2026-11-19T20:31:02.123456789Z`);
/// `None` for anything else, including Docker's zero time (`0001-01-01T00:00:00Z`).
fn unix_seconds(text: &str) -> Option<u64> {
    let (date, time) = text.trim().split_once('T')?;
    let time = time.strip_suffix('Z')?;
    let mut date = date.split('-');
    let year: i64 = date.next()?.parse().ok()?;
    let month: i64 = date.next()?.parse().ok()?;
    let day: i64 = date.next()?.parse().ok()?;
    let mut clock = time.split('.').next()?.split(':');
    let hour: i64 = clock.next()?.parse().ok()?;
    let minute: i64 = clock.next()?.parse().ok()?;
    let second: i64 = clock.next()?.parse().ok()?;
    if year < 1970 || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    // Days since 1970-01-01 of a proleptic Gregorian date (H. Hinnant's `days_from_civil`).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let year_of_era = y - era * 400;
    let month_from_march = if month > 2 { month - 3 } else { month + 9 };
    let day_of_year = (153 * month_from_march + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146_097 + day_of_era - 719_468;
    u64::try_from(days * 86_400 + hour * 3600 + minute * 60 + second).ok()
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
        Self::cached(&root, REFERENCE_CONTAINER, &jar)
    }

    /// Like [`RuntimeCache::ensure`], for the Paper runtime of `container` (for example the
    /// 26.4 reference). The container must be running, and only a cache of the build found in
    /// it is reused: no other version's runtime is substituted.
    pub fn ensure_from(container: &str) -> Result<Self> {
        let root = target_dir().join("plank-paper-cache");
        fs::create_dir_all(&root)?;
        let Some(jar) = reference_jar_from(container)? else {
            bail!("{container} is not running; start it before using its Paper runtime");
        };
        Self::cached(&root, container, &jar)
    }

    /// The runtime cache of `jar`, copied out of `container` on first use.
    fn cached(root: &Path, container: &str, jar: &str) -> Result<Self> {
        let jar = jar.to_owned();
        let build = jar.trim_end_matches(".jar").to_owned();
        let dir = root.join(&build);
        if dir.join(&jar).is_file() {
            return Ok(Self { dir, jar });
        }
        let tmp = root.join(format!(".tmp-{}-{}", std::process::id(), random_suffix()));
        let result = (|| -> Result<()> {
            fs::create_dir_all(&tmp)?;
            docker_cp_out(container, &format!("/data/{jar}"), &tmp.join(&jar))?;
            for name in RUNTIME_DIRS {
                docker_cp_out(container, &format!("/data/{name}"), &tmp.join(name))?;
            }
            Ok(())
        })();
        if let Err(e) = result {
            let _ = fs::remove_dir_all(&tmp);
            return Err(e.context(format!("copying the Paper runtime from {container}")));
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

    /// The runtime of a vanilla server: the folder holding `jar` (and what its bundler
    /// unpacked next to it).
    pub fn vanilla(dir: &Path, jar: &str) -> Result<Self> {
        if !dir.join(jar).is_file() {
            bail!("no vanilla server jar at {}", dir.join(jar).display());
        }
        Ok(Self {
            dir: dir.to_owned(),
            jar: jar.to_owned(),
        })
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
    reference_jar_from(REFERENCE_CONTAINER)
}

/// The server jar of the running `container`, or `None` when it is not running.
fn reference_jar_from(container: &str) -> Result<Option<String>> {
    if !container_running(container) {
        return Ok(None);
    }
    let listing = docker(["exec", container, "ls", "/data"])?;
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
        None => bail!("{container} has no paper-*.jar in /data"),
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

/// Runs `docker <args>` and returns its standard output followed by its standard error,
/// failing when it fails (for `docker logs`, whose two streams are the container's).
fn docker_output_text<I, S>(args: I) -> Result<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<std::ffi::OsStr>,
{
    let out = docker_raw(args)?;
    if !out.status.success() {
        bail!(
            "docker failed with {}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    Ok(text)
}

/// Two free IPv4 ports for a host-network container: both listeners stay bound (so the ports
/// differ) and are released before Paper starts.
fn free_port_pair() -> Result<(u16, u16)> {
    let first = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .context("finding a free server port")?;
    let second = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .context("finding a free RCON port")?;
    Ok((first.local_addr()?.port(), second.local_addr()?.port()))
}

/// The IPv4 host address `port/tcp` is published on, from `docker port <id>` output
/// (`25565/tcp -> 127.0.0.1:49153`, one line per published address).
fn published_port(text: &str, port: u16) -> Option<SocketAddr> {
    let wanted = format!("{port}/tcp");
    text.lines()
        .filter_map(|line| {
            let (container, host) = line.split_once("->")?;
            (container.trim() == wanted)
                .then(|| host.trim().parse::<SocketAddr>().ok())
                .flatten()
        })
        .find(SocketAddr::is_ipv4)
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
        "{NAME_PREFIX}{}-{}-{}",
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
    fn vanilla_plan_copies_the_overworld_settings_to_the_world_root() {
        let runtime = tempfile::tempdir().unwrap();
        fs::write(runtime.path().join("vanilla.jar"), b"jar").unwrap();
        let cache = RuntimeCache::vanilla(runtime.path(), "vanilla.jar").unwrap();
        let world = tempfile::tempdir().unwrap();
        let own = world.path().join(VANILLA_SETTINGS_OWN);
        fs::create_dir_all(own.parent().unwrap()).unwrap();
        fs::write(&own, b"settings").unwrap();
        let plan =
            provision_vanilla_plan(&cache, world.path(), &ThrowawayExtras::default()).unwrap();
        let names = plan.names();
        assert!(
            names.contains(&format!("world/{VANILLA_SETTINGS_ROOT}").as_str()),
            "{names:?}"
        );
        assert!(names.contains(&"vanilla.jar"), "{names:?}");
        assert!(
            !names.iter().any(|n| n.contains("paper-global")),
            "{names:?}"
        );
    }

    #[test]
    fn vanilla_props_run_the_given_jar_without_paper_settings() {
        let props = PaperProps::normal(10).with_vanilla(Path::new("/opt/v"), "vanilla-26.3.jar");
        let env = props
            .environment_with("vanilla-26.3.jar", DEFAULT_MEMORY)
            .unwrap();
        let get = |key: &str| env.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str());
        assert_eq!(get("CUSTOM_SERVER"), Some("/data/vanilla-26.3.jar"));
        assert_eq!(get("JVM_DD_OPTS"), None);
        assert_eq!(get("TYPE"), Some("CUSTOM"));
        // Paper's runtime keeps its property.
        let paper = PaperProps::normal(10)
            .environment_with("paper-26.3-259.jar", DEFAULT_MEMORY)
            .unwrap();
        assert!(paper.iter().any(|(k, _)| k == "JVM_DD_OPTS"));
        assert!(RuntimeCache::vanilla(Path::new("/definitely/missing"), "x.jar").is_err());
    }

    #[test]
    fn environment_has_the_specified_settings() {
        let props = PaperProps::flat(10).with("region-file-compression", "lz4");
        let env = props
            .environment_with("paper-26.3-251.jar", DEFAULT_MEMORY)
            .unwrap();
        let get = |key: &str| env.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str());
        assert_eq!(get("TYPE"), Some("CUSTOM"));
        assert_eq!(get("CUSTOM_SERVER"), Some("/data/paper-26.3-251.jar"));
        assert_eq!(get("LEVEL_TYPE"), Some("minecraft:flat"));
        assert_eq!(get("SEED"), Some("1234567890"));
        assert_eq!(get("MODE"), Some("survival"));
        assert_eq!(get("VIEW_DISTANCE"), Some("10"));
        assert_eq!(get("SIMULATION_DISTANCE"), Some("10"));
        assert_eq!(get("ALLOW_NETHER"), Some("FALSE"));
        assert_eq!(get("MEMORY"), Some("768M"));
        assert_eq!(get("JVM_DD_OPTS"), Some("paper.disableMigrationDelay=true"));
        assert_eq!(get("RCON_PASSWORD"), Some(THROWAWAY_RCON_PASSWORD));
        assert_eq!(
            get("CUSTOM_SERVER_PROPERTIES"),
            Some("region-file-compression=lz4")
        );
        assert_eq!(
            PaperProps::flat(6)
                .environment_with("x.jar", DEFAULT_MEMORY)
                .unwrap()
                .len()
                + 1,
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
            .environment_with("paper-26.3-252.jar", DEFAULT_MEMORY)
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
                "MEMORY=768M",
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
        let base = PaperProps::flat(4)
            .environment_with("x.jar", DEFAULT_MEMORY)
            .unwrap();
        let env = props.environment_with("x.jar", DEFAULT_MEMORY).unwrap();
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
                .environment_with("x.jar", DEFAULT_MEMORY)
                .is_err()
        );
    }

    #[test]
    fn jvm_props_use_colon_separators() {
        let url = "http://host.docker.internal:18080/minecraft/client";
        let props = PaperProps::flat(4).with_discovery(url);
        let env = props.environment_with("x.jar", DEFAULT_MEMORY).unwrap();
        let opts = &env.iter().find(|(k, _)| k == "JVM_DD_OPTS").unwrap().1;
        // The spike's exact value: the image maps only the first colon of an entry to `=`.
        // The container shares the host's network, so the URL names the host's loopback.
        assert_eq!(
            opts,
            "paper.disableMigrationDelay=true \
             minecraft.api.discovery.host:http://127.0.0.1:18080/minecraft/client"
        );
        assert!(props.host_network);
        assert!(props.create_args().is_empty());
        for (key, value) in [("a:b", "1"), ("a b", "1"), ("a", "1 2"), ("", "1")] {
            assert!(
                PaperProps::flat(4)
                    .with_jvm_prop(key, value)
                    .environment_with("x.jar", DEFAULT_MEMORY)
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

        let proxied = PaperProps::flat(4).with_proxy_protocol();
        let global = proxied.paper_global(&cached).unwrap();
        assert!(global.contains("  proxy-protocol: true\n"));
        assert!(!global.contains("  proxy-protocol: false\n"));
        assert!(
            proxied
                .paper_global(&cached.replace(PROXY_PROTOCOL_DEFAULT_YML, ""))
                .is_err()
        );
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

    /// Paper 26.4 reads the login throttle from `misc.connection-throttle` of
    /// `paper-global.yml`, so a throwaway switches it off there too.
    #[test]
    fn a_throwaway_paper_global_has_the_connection_throttle_off() {
        let cached = "messages:\n  kick:\n    connection-throttle: Wait.\nmisc:\n  \
                      chat-threads:\n    connection-throttle: 7\n  connection-throttle: 4000\n  \
                      enable-nether: true\nother:\n  connection-throttle: 4000\n";
        let expected = cached
            .replace(
                "\n  connection-throttle: 4000\n  enable",
                "\n  connection-throttle: -1\n  enable",
            )
            .replace("enable-nether: true", "enable-nether: false");
        let props = PaperProps::flat(4);
        assert_eq!(props.paper_global(cached).unwrap(), expected);
        assert_eq!(
            props.paper_global(&cached.replace('\n', "\r\n")).unwrap(),
            expected.replace('\n', "\r\n")
        );
        // A file without the key under `misc` (26.3) keeps every other line.
        let without = "misc:\n  enable-nether: true\nother:\n  connection-throttle: 4000\n";
        assert_eq!(
            props.paper_global(without).unwrap(),
            without.replace("enable-nether: true", "enable-nether: false")
        );
        // An extra file comes after the patched one, so it wins.
        let runtime = tempfile::tempdir().unwrap();
        fs::write(runtime.path().join("vanilla.jar"), b"jar").unwrap();
        let cache = RuntimeCache::vanilla(runtime.path(), "vanilla.jar").unwrap();
        let extras = ThrowawayExtras::default().file("config/paper-global.yml", cached);
        let world = tempfile::tempdir().unwrap();
        let plan = provision_plan(&cache, world.path(), &expected, None, &extras).unwrap();
        let written = plan
            .effective()
            .find(|entry| entry.name == "config/paper-global.yml")
            .map(|entry| match &entry.body {
                TarBody::Bytes(bytes) => bytes.as_slice(),
                _ => panic!("the file is written from memory"),
            });
        assert_eq!(written, Some(cached.as_bytes()));
    }

    #[test]
    fn port_lines() {
        let ports = "25565/tcp -> 127.0.0.1:49153\n25575/tcp -> [::1]:5000\n\
                     25575/tcp -> 127.0.0.1:6000\n";
        assert_eq!(
            published_port(ports, 25565),
            Some(SocketAddr::from(([127, 0, 0, 1], 49153)))
        );
        assert_eq!(
            published_port(ports, 25575),
            Some(SocketAddr::from(([127, 0, 0, 1], 6000)))
        );
        assert_eq!(published_port(ports, 8080), None);
        assert_eq!(published_port("Error: no public port", 25565), None);
    }

    #[test]
    fn memory_defaults_and_overrides() {
        assert_eq!(memory_setting(None).unwrap(), DEFAULT_MEMORY);
        assert_eq!(memory_setting(Some(" ")).unwrap(), DEFAULT_MEMORY);
        assert_eq!(memory_setting(Some("1500M")).unwrap(), "1500M");
        assert_eq!(memory_setting(Some("2g")).unwrap(), "2g");
        assert_eq!(memory_setting(Some("1048576")).unwrap(), "1048576");
        for bad in ["15MB", "M", "1 5M", "lots", "-1G"] {
            assert!(memory_setting(Some(bad)).is_err(), "{bad:?}");
        }
        // An explicit per-test value still replaces the default in place.
        let env = PaperProps::flat(4)
            .with_env("MEMORY", "1500M")
            .environment_with("x.jar", DEFAULT_MEMORY)
            .unwrap();
        assert_eq!(env[7], ("MEMORY".to_owned(), "1500M".to_owned()));
    }

    #[test]
    fn done_lines_are_counted() {
        let log = "[01:12:33 INFO]: Done preparing level \"world\" (1.685s)\n\
                   [01:12:33 INFO]: Done (9.938s)! For help, type \"help\"\n\
                   [01:12:40 INFO]: Stopping server\n\
                   [01:13:01 INFO]: Done (7.512s)! For help, type \"help\"\n";
        assert_eq!(done_lines(log), 2);
        assert!(!is_done_line(
            "[01:12:33 INFO]: Done preparing level \"world\" (1.685s)"
        ));
        assert_eq!(done_lines(""), 0);
    }

    /// A minimal reader: `(path, type flag, contents)` per entry, checking every checksum and
    /// applying PAX `path` records.
    fn read_tar(bytes: &[u8]) -> Vec<(String, u8, Vec<u8>)> {
        let octal = |field: &[u8]| {
            let text = std::str::from_utf8(field)
                .unwrap()
                .trim_matches(['\0', ' ']);
            u64::from_str_radix(text, 8).unwrap()
        };
        let text = |field: &[u8]| {
            let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
            String::from_utf8(field[..end].to_vec()).unwrap()
        };
        let mut out = Vec::new();
        let mut at = 0;
        let mut pax_path = None;
        loop {
            let header = &bytes[at..at + 512];
            if header.iter().all(|&b| b == 0) {
                assert!(bytes[at + 512..at + 1024].iter().all(|&b| b == 0));
                assert_eq!(bytes.len(), at + 1024);
                return out;
            }
            let mut sum_header = header.to_vec();
            sum_header[148..156].fill(b' ');
            let sum: u64 = sum_header.iter().map(|&b| u64::from(b)).sum();
            assert_eq!(octal(&header[148..156]), sum, "checksum at {at}");
            assert_eq!(&header[257..263], b"ustar\0");
            let size = usize::try_from(octal(&header[124..136])).unwrap();
            let kind = header[156];
            let data = bytes[at + 512..at + 512 + size].to_vec();
            at += 512 + size.div_ceil(512) * 512;
            if kind == b'x' {
                let record = String::from_utf8(data).unwrap();
                let (length, rest) = record.split_once(' ').unwrap();
                assert_eq!(length.parse::<usize>().unwrap(), record.len());
                pax_path = Some(rest.strip_prefix("path=").unwrap().trim_end().to_owned());
                continue;
            }
            let prefix = text(&header[345..500]);
            let name = text(&header[0..100]);
            let path = pax_path.take().unwrap_or(if prefix.is_empty() {
                name
            } else {
                format!("{prefix}/{name}")
            });
            out.push((path, kind, data));
        }
    }

    #[test]
    fn tar_plans_hold_trees_files_and_replacements() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = dir.path().join("runtime");
        let deep = format!("libraries/{}/{}", "a".repeat(70), "b".repeat(60));
        fs::create_dir_all(runtime.join(&deep)).unwrap();
        fs::write(runtime.join("paper.jar"), b"jar").unwrap();
        fs::write(runtime.join(&deep).join("lib.jar"), vec![7_u8; 1000]).unwrap();
        fs::create_dir_all(runtime.join("config")).unwrap();
        fs::write(runtime.join("config/paper-global.yml"), b"cached").unwrap();
        let world = dir.path().join("world");
        fs::create_dir_all(world.join("region")).unwrap();
        fs::write(world.join("level.dat"), b"level").unwrap();
        fs::write(world.join("session.lock"), b"lock").unwrap();
        fs::write(world.join("region/r.0.0.mca"), vec![1_u8; 4096]).unwrap();

        let mut plan = TarPlan::new(0, 0);
        plan.add_tree(&runtime, "", &|_| true).unwrap();
        plan.add_tree(&world, "world", &|rel| rel != Path::new("session.lock"))
            .unwrap();
        plan.add_bytes("config/paper-global.yml", "patched");
        plan.add_bytes("ops.json", "[]");
        plan.add_bytes("/ops.json", "[{}]");
        let long_file = format!("plugins/{}.jar", "c".repeat(120));
        plan.add_bytes(&long_file, "long");
        let mut bytes = Vec::new();
        plan.write_to(&mut bytes).unwrap();
        let entries = read_tar(&bytes);
        let get = |path: &str| {
            entries
                .iter()
                .filter(|(p, _, _)| p == path)
                .map(|(_, kind, data)| (*kind, data.clone()))
                .collect::<Vec<_>>()
        };
        assert_eq!(get("paper.jar"), [(b'0', b"jar".to_vec())]);
        assert_eq!(get(&format!("{deep}/lib.jar")), [(b'0', vec![7_u8; 1000])]);
        assert_eq!(get(&format!("{deep}/")), [(b'5', Vec::new())]);
        assert_eq!(
            get("config/paper-global.yml"),
            [(b'0', b"patched".to_vec())]
        );
        assert_eq!(get("world/"), [(b'5', Vec::new())]);
        assert_eq!(get("world/level.dat"), [(b'0', b"level".to_vec())]);
        assert_eq!(get("world/region/r.0.0.mca"), [(b'0', vec![1_u8; 4096])]);
        assert!(get("world/session.lock").is_empty());
        assert_eq!(get("ops.json"), [(b'0', b"[{}]".to_vec())]);
        assert_eq!(get(&long_file), [(b'0', b"long".to_vec())]);
        // No entry for the destination directory itself; directories before their contents.
        assert!(
            entries
                .iter()
                .all(|(p, _, _)| !p.is_empty() && p != "/" && p != "./")
        );
        let position = |path: &str| entries.iter().position(|(p, _, _)| p == path).unwrap();
        assert!(position("world/") < position("world/level.dat"));
        assert_eq!(plan.names().len(), entries.len());
    }

    #[test]
    fn ustar_names_and_pax_records() {
        assert_eq!(split_ustar_name("a/b"), Some(("", "a/b")));
        let long = format!("{}/{}", "d".repeat(120), "f".repeat(90));
        assert_eq!(split_ustar_name(&long), Some((&long[..120], &long[121..])));
        let dir = format!("{}/{}/", "d".repeat(120), "e".repeat(99));
        assert_eq!(split_ustar_name(&dir), Some((&dir[..120], &dir[121..])));
        assert_eq!(split_ustar_name(&"x".repeat(101)), None);
        assert_eq!(pax_record("path", "x"), "9 path=x\n");
        for len in [80, 89, 90, 91, 98, 99, 990, 995, 999] {
            let record = pax_record("path", &"p".repeat(len));
            let (length, _) = record.split_once(' ').unwrap();
            assert_eq!(length.parse::<usize>().unwrap(), record.len(), "{len}");
        }
    }

    #[test]
    fn docker_timestamps() {
        assert_eq!(unix_seconds("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(unix_seconds("2000-02-29T00:00:00Z"), Some(951_782_400));
        assert_eq!(
            unix_seconds("2026-11-19T20:31:02.123456789Z"),
            Some(1_795_120_262)
        );
        assert_eq!(unix_seconds("0001-01-01T00:00:00Z"), None);
        assert_eq!(unix_seconds("2026-11-19T20:31:02+00:00"), None);
        assert_eq!(unix_seconds("<no value>"), None);
    }

    fn leftover(name: &str, stopped: bool, created_ago: u64, host: Option<&str>) -> Leftover {
        Leftover {
            id: "abc".to_owned(),
            name: name.to_owned(),
            stopped,
            created: Some(NOW - created_ago),
            finished: None,
            pid: pid_from_name(name),
            host: host.map(str::to_owned),
        }
    }

    const NOW: u64 = 1_795_120_262;
    const HOST: &str = "f2a7f78b/pid:[4026531836]";

    #[test]
    fn orphans_are_only_dead_owners_and_long_idle_throwaways() {
        // Process 100 is alive, 200 is gone, 300 cannot be checked.
        let alive = |pid: u32| match pid {
            100 => Some(true),
            200 => Some(false),
            _ => None,
        };
        let reason = |c: &Leftover, own: Option<&str>| orphan_reason(c, NOW, own, &alive);
        let min = 60;
        let live = "plank-throwaway-100-0-aaaaaaaa";
        let dead = "plank-throwaway-200-0-bbbbbbbb";
        let unknown = "plank-throwaway-300-0-cccccccc";

        // Same boot and namespace: a dead owner's throwaway goes, running or not.
        assert!(reason(&leftover(dead, false, min, Some(HOST)), Some(HOST)).is_some());
        assert!(reason(&leftover(dead, true, min, Some(HOST)), Some(HOST)).is_some());
        // A live sibling's throwaway stays: running, just created, or stopped for a restart.
        assert_eq!(
            reason(&leftover(live, false, 3 * 3600, Some(HOST)), Some(HOST)),
            None
        );
        assert_eq!(
            reason(&leftover(live, true, 5, Some(HOST)), Some(HOST)),
            None
        );
        let mut restarting = leftover(live, true, 20 * min, Some(HOST));
        restarting.finished = Some(NOW - 2);
        assert_eq!(reason(&restarting, Some(HOST)), None);
        // An owner that cannot be checked counts as alive.
        assert_eq!(
            reason(&leftover(unknown, false, 3 * 3600, Some(HOST)), Some(HOST)),
            None
        );
        // ...until its throwaway has been stopped for half an hour.
        let mut idle = leftover(unknown, true, 3 * 3600, Some(HOST));
        idle.finished = Some(NOW - 31 * min);
        assert!(reason(&idle, Some(HOST)).is_some());
        assert!(reason(&leftover(live, true, 31 * min, Some(HOST)), Some(HOST)).is_some());

        // Another boot or namespace (WSL, a CI container): process ids are not trusted.
        let other = Some("other/pid:[1]");
        assert_eq!(
            reason(&leftover(dead, false, 3 * 3600, other), Some(HOST)),
            None
        );
        assert_eq!(
            reason(&leftover(dead, true, 10 * min, other), Some(HOST)),
            None
        );
        assert!(reason(&leftover(dead, true, 40 * min, other), Some(HOST)).is_some());

        // An older harness (no host label): a dead owner counts only after two hours.
        assert_eq!(reason(&leftover(dead, false, 3600, None), Some(HOST)), None);
        assert!(reason(&leftover(dead, false, 3 * 3600, None), Some(HOST)).is_some());
        assert_eq!(
            reason(&leftover(live, false, 3 * 3600, None), Some(HOST)),
            None
        );

        // Windows and macOS (no identity): age of a stopped throwaway only.
        assert_eq!(reason(&leftover(dead, false, 3 * 3600, None), None), None);
        assert_eq!(reason(&leftover(dead, true, 10 * min, None), None), None);
        assert!(reason(&leftover(dead, true, 40 * min, None), None).is_some());

        // Never anything that is not named like a throwaway.
        for name in [
            "plank-paper-reference",
            "plank-paper-terrain",
            "plank-worldlab-1",
        ] {
            let mut other = leftover(name, true, 3 * 3600, Some(HOST));
            other.pid = Some(200);
            assert_eq!(reason(&other, Some(HOST)), None, "{name}");
        }
    }

    #[test]
    fn inspected_leftovers() {
        let line = "0123abcd\t/plank-throwaway-589672-0-40c31027\texited\t\
                    2026-11-18T20:31:02.5Z\t2026-11-18T21:00:00.1Z\t589672\t";
        let parsed = Leftover::parse(line).unwrap();
        assert_eq!(parsed.name, "plank-throwaway-589672-0-40c31027");
        assert!(parsed.stopped);
        assert_eq!(parsed.pid, Some(589_672));
        assert_eq!(parsed.host, None);
        assert_eq!(parsed.finished, unix_seconds("2026-11-18T21:00:00Z"));
        let created = "f\t/plank-throwaway-7-1-x\tcreated\t2026-11-18T20:31:02Z\t\
                       0001-01-01T00:00:00Z\t\tboot/pid:[4]";
        let parsed = Leftover::parse(created).unwrap();
        assert!(parsed.stopped);
        assert_eq!((parsed.finished, parsed.pid), (None, Some(7)));
        assert_eq!(parsed.host.as_deref(), Some("boot/pid:[4]"));
        let running = "f\t/plank-throwaway-7-1-x\trunning\t2026-11-18T20:31:02Z\t\
                       0001-01-01T00:00:00Z\t7\tboot/pid:[4]";
        assert!(!Leftover::parse(running).unwrap().stopped);
        assert_eq!(
            Leftover::parse("f\t/plank-paper-reference\texited\tx\tx\t\t"),
            None
        );
        assert_eq!(Leftover::parse("garbage"), None);
        assert_eq!(pid_from_name("plank-throwaway-42-3-ab"), Some(42));
        assert_eq!(pid_from_name("plank-throwaway-x-3-ab"), None);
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
        assert_eq!(pid_from_name(&unique_name()), Some(std::process::id()));
    }
}
