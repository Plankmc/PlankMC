//! # plank-server
//!
//! **Layer:** composition root. The only crate that knows every other crate.
//!
//! [`launch`] (or [`launch_cancellable`]) opens the world from a [`LaunchConfig`], builds the
//! application core, the generator, the Anvil storage and the network adapter, starts the
//! game thread and the async runtime, and returns a [`RunningServer`] handle. The `plank`
//! binary and in-process integration tests both use it.
//!
//! Startup order (§5, R80, G10):
//!
//! 1. [`open_world`] locks the world folder and reads (or creates) the level. Every reason to
//!    refuse a world is reported here, before anything binds.
//! 2. The overworld generator is chosen from the stored settings; worlds Plank cannot
//!    generate get an [`EmptyGenerator`] whose chunks are never saved.
//! 3. The storage engine starts, reporting to the game loop's inbox.
//! 4. A world created by this start is pregenerated around the spawn (cancellable).
//! 5. The game loop, the network and the game thread start; `Done` is logged.
//!
//! Steps 1-4 run on one dedicated thread with an 8 MiB stack (lead amendment 3): decoding and
//! cloning untrusted NBT can recurse deeply, and the platform default stack (1 MiB on
//! Windows) is too small for that.

#![forbid(unsafe_code)]

pub mod logging;

use std::any::Any;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use plank_anvil::{AnvilOptions, NewWorldOptions, RegionCompression, open_world};
use plank_app::pregen::{PregenOutcome, PregenRequest, pregenerate};
use plank_app::{AppPorts, GameInbox, Server, ServerSettings, StorageTuning, WorldSetup};
use plank_auth::{
    AuthClient, AuthSettings, BungeeSettings, ProxyForwarder, ProxySettings, ServicesKeys,
    UserCacheFile, VelocitySettings,
};
use plank_config::{PlankConfig, ServerProperties};
use plank_data::dimension::{DimensionType, dimension_type};
use plank_net::{DEFAULT_LOGIN_TIMEOUT, NetPorts, NetServer, NetSettings};
use plank_ports::{
    Authenticator, ChunkGenerator, FlatSettings, IoCompletionSink, LevelId, ProfileKeyAuthority,
    ProxyForwarding, StoredGenerator, UserCache, WorldStorage,
};
use plank_types::{ChunkPos, TextComponent};
use plank_worldgen::{EmptyGenerator, FlatGenerator, FlatSettingsError, plains_biome_id};
use tracing::{error, info, warn};

/// Everything needed to start a server.
#[derive(Debug, Clone)]
pub struct LaunchConfig {
    /// Application settings. `seed`, `game_mode`, `difficulty` and `hardcore` are the values a
    /// world created by this start gets; an existing world keeps its stored values.
    pub settings: ServerSettings,
    /// Network settings.
    pub net: NetSettings,
    /// `plank.toml`: proxy forwarding and authentication discovery.
    pub plank: PlankConfig,
    /// Where the world lives and how it is stored.
    pub world: WorldConfig,
}

/// The world part of a [`LaunchConfig`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorldConfig {
    /// The world folder (vanilla: `level-name` relative to the server folder).
    pub dir: PathBuf,
    /// `level-name`, written as `LevelName` and used in log lines.
    pub level_name: String,
    /// `level-type` as configured. Only read when a world is created: anything but flat is
    /// not supported yet, so a superflat world is created with a warning (R55).
    pub level_type: String,
    /// `region-file-compression`: the compression of written chunk records.
    pub compression: RegionCompression,
    /// Chunk IO worker threads.
    pub io_threads: usize,
    /// The pregeneration radius in chunks for a world created by this start
    /// (`plank-pregen-radius`, default [`DEFAULT_PREGEN_RADIUS`]); 0 disables it.
    pub pregen_radius: u32,
    /// Threads generating chunks during pregeneration.
    pub pregen_threads: usize,
}

/// The default `plank-pregen-radius`: a 65×65 square (4225 chunks) around the spawn (D18).
pub const DEFAULT_PREGEN_RADIUS: u32 = 32;

impl WorldConfig {
    /// The defaults for a world in `dir`: vanilla's `level-name` (`world`) and `level-type`
    /// (`minecraft:normal`), deflate, [`default_io_threads`] chunk workers and
    /// [`default_pregen_threads`] pregeneration threads with the default radius.
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            level_name: "world".to_owned(),
            level_type: "minecraft:normal".to_owned(),
            compression: RegionCompression::default(),
            io_threads: default_io_threads(),
            pregen_radius: DEFAULT_PREGEN_RADIUS,
            pregen_threads: default_pregen_threads(),
        }
    }
}

/// `clamp(cpus / 2, 1, 4)` chunk IO workers: region files are mostly cache-bound, and more
/// workers than that only add open file handles (§3.3).
pub fn default_io_threads() -> usize {
    (available_cpus() / 2).clamp(1, 4)
}

/// `cpus - 1` pregeneration threads (at least one): generation is CPU-bound, and one core is
/// left to the storage workers that compress and write the chunks (R81).
pub fn default_pregen_threads() -> usize {
    available_cpus().saturating_sub(1).max(1)
}

fn available_cpus() -> usize {
    std::thread::available_parallelism().map_or(1, NonZeroUsize::get)
}

impl LaunchConfig {
    /// Maps vanilla `server.properties` and the defaults of `plank.toml` onto Plank's
    /// settings. Kept for callers that have no `plank.toml` (tests and tooling); production
    /// uses [`LaunchConfig::load`] or [`LaunchConfig::from_parts`].
    pub fn from_properties(
        props: &ServerProperties,
        icon: Option<&[u8]>,
        server_dir: &Path,
    ) -> Self {
        Self::from_parts(props, icon, server_dir, PlankConfig::default())
    }

    /// Maps vanilla `server.properties` and `plank.toml` onto Plank's settings. `icon` is the
    /// PNG bytes of `server-icon.png`, if present; `server_dir` is the folder the world folder
    /// (`level-name`) is relative to.
    pub fn from_parts(
        props: &ServerProperties,
        icon: Option<&[u8]>,
        server_dir: &Path,
        plank: PlankConfig,
    ) -> Self {
        let seed = props.seed(|| {
            // A random seed: 64 bits of a v4 UUID are as good as any other source here.
            let bytes = uuid::Uuid::new_v4().into_bytes();
            let mut first = [0u8; 8];
            first.copy_from_slice(&bytes[..8]);
            i64::from_le_bytes(first)
        });
        let ip: IpAddr = props
            .server_ip
            .parse()
            .unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
        let settings = ServerSettings {
            motd: TextComponent::text(props.motd.clone()),
            max_players: props.max_players,
            online_mode: props.online_mode,
            proxy_online_mode: plank.proxy_online_mode(props.online_mode),
            enforce_secure_profile: props.enforce_secure_profile,
            view_distance: props.view_distance.clamp(2, 32),
            simulation_distance: props.simulation_distance.clamp(2, 32),
            game_mode: props.game_mode,
            difficulty: props.difficulty,
            hardcore: props.hardcore,
            seed,
            favicon: icon.map(|png| {
                format!(
                    "data:image/png;base64,{}",
                    base64::engine::general_purpose::STANDARD.encode(png)
                )
            }),
            brand: "Plank".to_owned(),
            storage: StorageTuning::default(),
            allow_flight: props.allow_flight,
            // Spigot and Paper settings are not read from any file yet (M4 design D2).
            ..ServerSettings::default()
        };
        let net = NetSettings {
            bind: SocketAddr::new(ip, props.server_port),
            compression_threshold: usize::try_from(props.network_compression_threshold).ok(),
            prevent_proxy_connections: props.prevent_proxy_connections,
            accepts_transfers: props.accepts_transfers,
            login_timeout: DEFAULT_LOGIN_TIMEOUT,
        };
        let world = WorldConfig {
            level_name: props.level_name.clone(),
            level_type: props.level_type.clone(),
            // An invalid value warns and falls back to deflate, as in vanilla (R6).
            compression: RegionCompression::from_property_or_default(
                &props.region_file_compression,
            ),
            pregen_radius: props.pregen_radius.unwrap_or(DEFAULT_PREGEN_RADIUS),
            ..WorldConfig::new(server_dir.join(&props.level_name))
        };
        Self {
            settings,
            net,
            plank,
            world,
        }
    }

    /// Loads `server.properties` (creating it with defaults), `server-icon.png` and
    /// `plank.toml` (missing = defaults) from `dir`.
    pub fn load(dir: &Path) -> Result<Self> {
        Self::load_with_env(dir, |key| std::env::var(key).ok())
    }

    /// [`LaunchConfig::load`] with an injected environment lookup, so tests never depend on
    /// (or mutate) the process environment.
    fn load_with_env(dir: &Path, env: impl Fn(&str) -> Option<String>) -> Result<Self> {
        let props = ServerProperties::load_or_create(&dir.join("server.properties"))?;
        let icon = std::fs::read(dir.join("server-icon.png")).ok();
        let plank = PlankConfig::load_with_env(dir, env)?;
        Ok(Self::from_parts(&props, icon.as_deref(), dir, plank))
    }
}

/// Whether `level-type` names the flat preset. Vanilla lower-cases the value and parses it
/// as an identifier, so `FLAT`, `flat` and `minecraft:flat` are all the flat preset
/// (`DedicatedServerProperties`).
pub fn is_flat_level_type(level_type: &str) -> bool {
    let lower = level_type.trim().to_ascii_lowercase();
    lower.strip_prefix("minecraft:").unwrap_or(&lower) == "flat"
}

/// Stack size of the game thread and of the world setup thread. Chunk NBT can nest deeply,
/// and deep `Clone`/`PartialEq` of NBT recurse (lead amendment 3), so these threads get the
/// same 8 MiB as storage workers instead of the platform default (1 MiB on Windows).
const LARGE_STACK: usize = 8 * 1024 * 1024;

/// How long [`RunningServer`] waits for the accept loop to end when stopping.
const ACCEPT_LOOP_STOP_TIMEOUT: Duration = Duration::from_secs(2);

/// A running server. Dropping it without calling [`RunningServer::shutdown`] stops it too.
pub struct RunningServer {
    addr: SocketAddr,
    server: Server,
    game_thread: Option<JoinHandle<()>>,
    net_stop: Option<tokio::sync::oneshot::Sender<()>>,
    net_task: Option<tokio::task::JoinHandle<()>>,
    runtime: Option<tokio::runtime::Runtime>,
}

impl RunningServer {
    /// The address the server listens on.
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// Stops accepting connections, kicks every player, saves the world, stops the game loop
    /// and the network, and waits for all of it. When this returns, every accepted write is
    /// on disk (or reported) and the world's `session.lock` is released.
    pub fn shutdown(mut self) {
        self.stop();
    }

    /// The stop order of §5 (R77, G12):
    ///
    /// 1. stop the accept loop and wait until it has ended, so no new connection arrives
    ///    once stopping starts (existing connections keep running, so kicks are delivered);
    /// 2. [`Server::shutdown`] sets `stopping` (late logins and joins are refused) and asks
    ///    the game loop to run its shutdown sequence;
    /// 3. join the game thread, which returns once storage has shut down;
    /// 4. stop the runtime, closing the remaining connections.
    fn stop(&mut self) {
        self.stop_accepting();
        self.server.shutdown();
        if let Some(game) = self.game_thread.take() {
            let _ = game.join();
        }
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_timeout(Duration::from_secs(2));
        }
    }

    /// Step 1 of [`RunningServer::stop`]: ends the accept loop and waits (bounded) until the
    /// listener is closed.
    fn stop_accepting(&mut self) {
        if let Some(stop) = self.net_stop.take() {
            let _ = stop.send(());
        }
        if let (Some(task), Some(runtime)) = (self.net_task.take(), self.runtime.as_ref()) {
            // The timer must be created inside the runtime, hence the async block.
            let _ = runtime
                .block_on(async { tokio::time::timeout(ACCEPT_LOOP_STOP_TIMEOUT, task).await });
        }
    }
}

impl Drop for RunningServer {
    fn drop(&mut self) {
        if self.game_thread.is_some() {
            self.stop();
        }
    }
}

/// The world folder's parent is the server directory that holds `server.properties`,
/// `plank.toml` and `usercache.json`.
fn server_dir(config: &LaunchConfig) -> &Path {
    match config.world.dir.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    }
}

/// Maps `plank.toml`'s `[auth]` section onto the auth adapter's settings.
fn auth_settings(plank: &PlankConfig) -> AuthSettings {
    AuthSettings {
        discovery_url: plank.auth.discovery_url.clone(),
    }
}

/// Maps `plank.toml`'s proxy sections onto the forwarding adapter's settings.
///
/// Velocity is passed with its **effective** switch (`enabled && !secret.is_empty()`), matching
/// the `proxy_online_mode` computation in `plank-config` (design D5).
fn proxy_settings(plank: &PlankConfig) -> ProxySettings {
    ProxySettings {
        velocity: VelocitySettings {
            enabled: plank.effective_velocity_enabled(),
            online_mode: plank.proxies.velocity.online_mode,
            secret: plank.proxies.velocity.secret.clone(),
        },
        bungee: BungeeSettings {
            enabled: plank.effective_bungee_enabled(),
            online_mode: plank.proxies.bungee_cord.online_mode,
        },
    }
}

/// Starts a server: opens the world, pregenerates a new one, binds the socket, starts the
/// game thread and the network runtime. Equivalent to [`launch_cancellable`] with a cancel
/// flag that is never set.
pub fn launch(config: LaunchConfig) -> Result<RunningServer> {
    launch_cancellable(config, Arc::new(AtomicBool::new(false)))?
        .ok_or_else(|| anyhow!("the server start was cancelled"))
}

/// Starts a server like [`launch`], but stops early when `cancel` is set (Ctrl-C or `stop`
/// while starting).
///
/// Returns `Ok(None)` when `cancel` was set before the network bound (normally during
/// pregeneration): the chunks already submitted are written, storage is shut down cleanly
/// and the world's lock is released before this returns. Pregeneration never resumes on a
/// later start (R83).
///
/// Any reason to refuse the world (held lock, refused or unreadable `level.dat`, orphaned
/// data, a storage failure during pregeneration) is an error.
pub fn launch_cancellable(
    config: LaunchConfig,
    cancel: Arc<AtomicBool>,
) -> Result<Option<RunningServer>> {
    let started = Instant::now();
    info!(
        "Starting minecraft server version {}",
        plank_data::version::NAME
    );
    info!(
        "Default game type: {}",
        config.settings.game_mode.name().to_uppercase()
    );
    if !config.settings.online_mode {
        warn!("**** SERVER IS RUNNING IN OFFLINE/INSECURE MODE!");
        warn!("The server will make no attempt to authenticate usernames. Beware.");
    }
    // Paper's message and behaviour: an enabled Velocity without a secret is effectively
    // disabled, so forwarding is skipped and `proxy_online_mode` uses the false value.
    if config.plank.proxies.velocity.enabled && !config.plank.effective_velocity_enabled() {
        error!(
            "Velocity is enabled, but no secret key was specified. A secret key is required. \
             Disabling velocity..."
        );
    }

    let inbox = GameInbox::new();
    let Some(world) = prepare_world(&config, inbox.io_sink(), cancel)? else {
        return Ok(None);
    };
    if config.plank.effective_velocity_enabled() && config.settings.online_mode {
        // Paper silently ignores the forwarded identity and kicks after Mojang auth; Plank
        // authenticates normally and says so at startup (design D9).
        warn!(
            "Velocity modern forwarding is enabled while online-mode=true; players are \
             authenticated with Mojang and the forwarded identity is ignored"
        );
    }

    // The M5 driven adapters: Mojang session checks, the services key set and the name cache.
    let profile_keys: Arc<dyn ProfileKeyAuthority> =
        ServicesKeys::start(auth_settings(&config.plank));
    let user_cache: Arc<dyn UserCache> = UserCacheFile::open(server_dir(&config));
    let authenticator: Arc<dyn Authenticator> =
        Arc::new(AuthClient::new(auth_settings(&config.plank)));
    let forwarding: Arc<dyn ProxyForwarding> =
        Arc::new(ProxyForwarder::new(proxy_settings(&config.plank)));
    let (server, game) = Server::new(
        config.settings,
        world,
        inbox,
        AppPorts {
            profile_keys,
            user_cache,
        },
    );
    let frontend = Arc::new(server.frontend());
    let ports = NetPorts {
        status: frontend.clone(),
        login: frontend.clone(),
        configuration: frontend.clone(),
        game: frontend,
        authenticator,
        forwarding,
    };

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_name("Netty Server IO")
        .build()
        .context("creating the network runtime")?;
    let net = runtime
        .block_on(NetServer::bind(config.net.clone(), ports))
        .with_context(|| format!("starting the network on {}", config.net.bind))?;
    let addr = net.local_addr()?;
    let (net_stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let net_task = runtime.spawn(net.run(async {
        let _ = stopped.await;
    }));

    // The game thread logs to the caller's subscriber, so an in-process test that captures
    // the logs of its server sees the shutdown lines too.
    let dispatch = tracing::dispatcher::get_default(Clone::clone);
    let game_thread = std::thread::Builder::new()
        .name("Server thread".into())
        .stack_size(LARGE_STACK)
        .spawn(move || tracing::dispatcher::with_default(&dispatch, || game.run()))
        .context("spawning the server thread")?;

    info!(
        "Done ({:.3}s)! For help, type \"help\"",
        started.elapsed().as_secs_f64()
    );
    Ok(Some(RunningServer {
        addr,
        server,
        game_thread: Some(game_thread),
        net_stop: Some(net_stop),
        net_task: Some(net_task),
        runtime: Some(runtime),
    }))
}

/// Steps 1-4 of the startup on a dedicated 8 MiB thread that is joined before the network
/// binds (lead amendment 3). The thread logs to the caller's subscriber.
///
/// A panic on that thread unwinds through the storage handle, whose drop shuts storage down
/// and releases the lock; it is reported as an error.
fn prepare_world(
    config: &LaunchConfig,
    sink: Arc<dyn IoCompletionSink>,
    cancel: Arc<AtomicBool>,
) -> Result<Option<WorldSetup>> {
    let dispatch = tracing::dispatcher::get_default(Clone::clone);
    std::thread::scope(|scope| {
        let handle = std::thread::Builder::new()
            .name("Plank world setup".into())
            .stack_size(LARGE_STACK)
            .spawn_scoped(scope, move || {
                tracing::dispatcher::with_default(&dispatch, || {
                    open_and_pregenerate(config, sink, &cancel)
                })
            })
            .context("spawning the world setup thread")?;
        handle.join().unwrap_or_else(|panic| {
            Err(anyhow!(
                "the world setup thread panicked: {}",
                panic_message(panic.as_ref())
            ))
        })
    })
}

/// Opens the world, chooses its generator, starts storage and pregenerates a new world.
fn open_and_pregenerate(
    config: &LaunchConfig,
    sink: Arc<dyn IoCompletionSink>,
    cancel: &Arc<AtomicBool>,
) -> Result<Option<WorldSetup>> {
    let world = &config.world;
    let overworld = dimension_type("minecraft:overworld")
        .context("the generated data lacks the overworld dimension type")?;
    let settings = &config.settings;
    let new_world = NewWorldOptions {
        seed: settings.seed,
        game_mode: settings.game_mode,
        difficulty: settings.difficulty,
        hardcore: settings.hardcore,
        flat: FlatSettings::classic(),
        spawn_y: FlatGenerator::classic().spawn_height(overworld),
    };
    let io_threads = world.io_threads.max(1);
    let options = AnvilOptions {
        compression: world.compression,
        io_threads,
        region_cache_per_worker: (256 / io_threads).max(8),
        ..AnvilOptions::new(world.dir.clone(), world.level_name.clone(), new_world)
    };
    // The open error's own text is the operator message (R50, R51, R55), so it is the error.
    let opened = open_world(options).map_err(anyhow::Error::new)?;
    let info = opened.info().clone();
    if info.created && !is_flat_level_type(&world.level_type) {
        warn!(
            "level-type={} is not supported yet; creating a superflat world",
            world.level_type
        );
    }
    let generator = choose_generator(&info.generator, overworld);
    let storage: Arc<dyn WorldStorage> = Arc::new(opened.start(sink));

    // R80: only a world created by this start, with a generator whose chunks may be saved.
    if info.created && world.pregen_radius > 0 && generator.persistent() {
        let request = PregenRequest {
            level: LevelId::OVERWORLD,
            dimension: overworld,
            center: ChunkPos::new(info.spawn.pos.x >> 4, info.spawn.pos.z >> 4),
            radius: world.pregen_radius,
            threads: world.pregen_threads.max(1),
            max_pending_writes: settings.storage.max_pending_writes,
            cancel: Arc::clone(cancel),
        };
        let report = pregenerate(&request, generator.as_ref(), storage.as_ref());
        match report.outcome {
            PregenOutcome::Completed => {}
            PregenOutcome::Cancelled => {
                stop_storage(storage.as_ref());
                return Ok(None);
            }
            PregenOutcome::StorageFailed => {
                stop_storage(storage.as_ref());
                bail!(
                    "Pregeneration of world '{}' failed after {}/{} chunks: chunk storage \
                     stopped working; refusing to start",
                    info.level_name,
                    report.submitted,
                    report.total
                );
            }
        }
    }
    if cancel.load(Ordering::SeqCst) {
        stop_storage(storage.as_ref());
        return Ok(None);
    }
    Ok(Some(WorldSetup {
        info,
        generator,
        storage,
    }))
}

/// Shuts storage down before the server ever ran (cancelled or failed startup), so every
/// accepted write lands and the lock is released before the caller returns (G6).
fn stop_storage(storage: &dyn WorldStorage) {
    let report = storage.shutdown();
    if report.failures > 0 || report.lost_writes > 0 {
        error!(
            "Saving finished with {} failures ({} writes were lost)",
            report.failures, report.lost_writes
        );
    }
}

/// The overworld generator for the stored generator settings (§5 step 2).
///
/// * Flat settings build a [`FlatGenerator`]; every stored feature Plank does not generate
///   is warned about once. An unknown block gives an [`EmptyGenerator`] instead: never
///   `classic()` for an existing world, which would invent terrain the world never had.
/// * Noise and anything else give an [`EmptyGenerator`] (until M12): chunks on disk are
///   served, missing ones are served empty and never saved.
pub fn choose_generator(
    stored: &StoredGenerator,
    dimension: &'static DimensionType,
) -> Arc<dyn ChunkGenerator> {
    match stored {
        StoredGenerator::Flat(settings) => {
            match FlatGenerator::from_settings(settings, dimension) {
                Ok((generator, warnings)) => {
                    for warning in &warnings {
                        warn!("{warning}");
                    }
                    Arc::new(generator)
                }
                Err(FlatSettingsError::UnknownBlock(block)) => {
                    error!(
                        "The stored flat settings use an unknown block '{block}'; chunks missing \
                     from disk are served empty and never saved"
                    );
                    Arc::new(EmptyGenerator::new(true, -63, plains_biome_id()))
                }
            }
        }
        StoredGenerator::Noise { settings } => {
            let kind = settings.as_deref().map_or_else(
                || "minecraft:noise with inline settings".to_owned(),
                |id| format!("minecraft:noise, {id}"),
            );
            Arc::new(unsupported_generator(&kind))
        }
        StoredGenerator::Other { kind } => Arc::new(unsupported_generator(kind)),
    }
}

/// The stand-in for a generator Plank cannot run: clients see a normal (not flat) sky with
/// sea level 63, as for vanilla's noise overworld.
fn unsupported_generator(kind: &str) -> EmptyGenerator {
    warn!(
        "The overworld generator ({kind}) cannot run in Plank yet (roadmap M12): chunks \
         missing from disk are served empty and never saved. Pregenerate the world with Paper."
    );
    EmptyGenerator::new(false, 63, plains_biome_id())
}

fn panic_message(panic: &(dyn Any + Send)) -> String {
    panic
        .downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| panic.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown panic".to_owned())
}

#[cfg(test)]
mod tests {
    use std::net::TcpStream;

    use plank_config::{BungeeConfig, PlankConfig, Properties, ProxiesConfig, VelocityConfig};
    use plank_ports::FlatLayerSpec;

    use super::*;

    fn config(dir: &Path) -> LaunchConfig {
        let mut plank = PlankConfig::default();
        // Keep launch tests offline: the key refresher asks this dead endpoint and backs off.
        plank.auth.discovery_url = Some("http://127.0.0.1:1/minecraft/client".to_owned());
        LaunchConfig {
            settings: ServerSettings {
                online_mode: false,
                ..ServerSettings::default()
            },
            net: NetSettings {
                bind: SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
                compression_threshold: None,
                prevent_proxy_connections: false,
                accepts_transfers: false,
                login_timeout: DEFAULT_LOGIN_TIMEOUT,
            },
            plank,
            world: WorldConfig {
                level_type: "minecraft:flat".to_owned(),
                pregen_radius: 0,
                ..WorldConfig::new(dir.join("world"))
            },
        }
    }

    fn overworld() -> &'static DimensionType {
        dimension_type("minecraft:overworld").unwrap()
    }

    #[test]
    fn stop_closes_the_listener_before_stopping_the_game() {
        let dir = tempfile::tempdir().unwrap();
        let mut running = launch(config(dir.path())).expect("launch");
        let addr = running.local_addr();
        assert!(TcpStream::connect_timeout(&addr, Duration::from_secs(5)).is_ok());

        running.stop_accepting();
        // The accept loop has ended and dropped the listener, while the game still runs and
        // is not stopping yet: step 1 completes before step 2.
        assert!(
            TcpStream::connect_timeout(&addr, Duration::from_secs(1)).is_err(),
            "the listener must be closed once the accept loop stopped"
        );
        assert!(!running.server.is_stopping());
        assert!(
            running
                .game_thread
                .as_ref()
                .is_some_and(|game| !game.is_finished())
        );

        running.shutdown();
    }

    #[test]
    fn a_cancelled_start_returns_none_and_releases_the_lock() {
        let dir = tempfile::tempdir().unwrap();
        let config = config(dir.path());
        let world_dir = config.world.dir.clone();
        let cancel = Arc::new(AtomicBool::new(true));
        assert!(launch_cancellable(config, cancel).unwrap().is_none());
        // The world was created (and is valid), and nothing holds its lock any more.
        assert!(world_dir.join("level.dat").is_file());
        drop(plank_anvil::SessionLock::acquire(&world_dir).expect("lock released"));
    }

    #[test]
    fn properties_map_onto_the_world_config() {
        let server_dir = Path::new("srv");
        let mut props = Properties::default();
        props.set("level-name", "my world");
        props.set("level-type", "minecraft:flat");
        props.set("region-file-compression", "lz4");
        let parsed = ServerProperties::from_properties(&props).unwrap();
        let config = LaunchConfig::from_properties(&parsed, None, server_dir);
        assert_eq!(config.world.dir, server_dir.join("my world"));
        assert_eq!(config.world.level_name, "my world");
        assert_eq!(config.world.level_type, "minecraft:flat");
        assert_eq!(config.world.compression, RegionCompression::Lz4);
        assert_eq!(config.world.pregen_radius, DEFAULT_PREGEN_RADIUS);
        assert_eq!(config.world.io_threads, default_io_threads());
        assert_eq!(config.world.pregen_threads, default_pregen_threads());

        props.set("plank-pregen-radius", "4");
        props.set("region-file-compression", "bogus");
        let parsed = ServerProperties::from_properties(&props).unwrap();
        let config = LaunchConfig::from_properties(&parsed, None, server_dir);
        assert_eq!(config.world.pregen_radius, 4);
        assert_eq!(config.world.compression, RegionCompression::Zlib);
    }

    fn plank_config(velocity: (bool, bool, &str), bungee: (bool, bool)) -> PlankConfig {
        PlankConfig {
            proxies: ProxiesConfig {
                velocity: VelocityConfig {
                    enabled: velocity.0,
                    online_mode: velocity.1,
                    secret: velocity.2.to_owned(),
                },
                bungee_cord: BungeeConfig {
                    enabled: bungee.0,
                    online_mode: bungee.1,
                },
            },
            auth: plank_config::AuthConfig::default(),
        }
    }

    #[test]
    fn from_properties_uses_the_default_plank_config() {
        let parsed = ServerProperties::from_properties(&Properties::default()).unwrap();
        let config = LaunchConfig::from_properties(&parsed, None, Path::new("srv"));
        assert_eq!(config.plank, PlankConfig::default());
        assert_eq!(config.settings.proxy_online_mode, parsed.online_mode);
    }

    #[test]
    fn from_parts_maps_plank_transfer_keys_and_login_timeout() {
        let mut props = Properties::default();
        props.set("prevent-proxy-connections", "true");
        props.set("accepts-transfers", "TRUE");
        let parsed = ServerProperties::from_properties(&props).unwrap();
        let plank = plank_config((true, false, "secret"), (true, false));
        let config = LaunchConfig::from_parts(&parsed, None, Path::new("srv"), plank.clone());
        assert_eq!(config.plank, plank);
        assert!(config.net.prevent_proxy_connections);
        assert!(config.net.accepts_transfers);
        assert_eq!(config.net.login_timeout, Duration::from_secs(30));
        assert_eq!(config.net.login_timeout, DEFAULT_LOGIN_TIMEOUT);
        assert_eq!(config.settings.online_mode, parsed.online_mode);
        assert!(config.settings.proxy_online_mode);
    }

    #[test]
    fn proxy_online_mode_covers_online_and_proxy_combinations() {
        for online_mode in [false, true] {
            for bungee_enabled in [false, true] {
                for bungee_online in [false, true] {
                    for velocity_enabled in [false, true] {
                        for velocity_online in [false, true] {
                            for secret in ["", "secret"] {
                                let mut props = Properties::default();
                                props
                                    .set("online-mode", if online_mode { "true" } else { "false" });
                                let parsed = ServerProperties::from_properties(&props).unwrap();
                                let plank = plank_config(
                                    (velocity_enabled, velocity_online, secret),
                                    (bungee_enabled, bungee_online),
                                );
                                let config = LaunchConfig::from_parts(
                                    &parsed,
                                    None,
                                    Path::new("srv"),
                                    plank,
                                );
                                let effective_velocity = velocity_enabled && !secret.is_empty();
                                let expected = online_mode
                                    || (bungee_enabled && bungee_online)
                                    || (effective_velocity && velocity_online);
                                assert_eq!(
                                    config.settings.proxy_online_mode,
                                    expected,
                                    "online={online_mode} bungee=({bungee_enabled},{bungee_online}) \
                                     velocity=({velocity_enabled},{velocity_online},secret={})",
                                    !secret.is_empty()
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn load_reads_plank_toml_and_refuses_a_malformed_one() {
        let dir = tempfile::tempdir().unwrap();
        let config = LaunchConfig::load(dir.path()).unwrap();
        assert_eq!(config.plank, PlankConfig::default());
        assert!(
            !dir.path().join("plank.toml").exists(),
            "a missing plank.toml must stay missing"
        );

        std::fs::write(
            dir.path().join("plank.toml"),
            "[proxies.velocity]\nenabled = true\nsecret = \"file-secret\"\n[auth]\n\
             discovery-url = \"https://example.invalid/discovery\"\n",
        )
        .unwrap();
        let config = LaunchConfig::load_with_env(dir.path(), |_| None).unwrap();
        assert!(config.plank.proxies.velocity.enabled);
        assert_eq!(config.plank.proxies.velocity.secret, "file-secret");
        assert_eq!(
            config.plank.auth.discovery_url.as_deref(),
            Some("https://example.invalid/discovery")
        );

        std::fs::write(
            dir.path().join("plank.toml"),
            "[proxies.velocity]\nsurprise = true\n",
        )
        .unwrap();
        assert!(LaunchConfig::load_with_env(dir.path(), |_| None).is_err());
    }

    #[test]
    fn a_malformed_plank_toml_never_reaches_the_startup_log_chain() {
        const MARKER: &str = "W0-6-SECRET-MARKER-12345";
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("plank.toml"),
            format!("[proxies.velocity]\nsecret = \"{MARKER}\n"),
        )
        .unwrap();
        let error = LaunchConfig::load(dir.path()).unwrap_err();
        // `main` logs `{e:#}`; debug output is checked too so a future handler cannot expose it.
        for rendered in [
            format!("{error}"),
            format!("{error:#}"),
            format!("{error:?}"),
        ] {
            assert!(
                !rendered.contains(MARKER),
                "the startup error chain leaked the secret: {rendered}"
            );
            assert!(
                rendered.contains("plank.toml"),
                "the file must stay diagnosable: {rendered}"
            );
            assert!(
                rendered.contains("line 2"),
                "the location must stay diagnosable: {rendered}"
            );
        }
    }

    #[test]
    fn default_thread_counts() {
        assert!((1..=4).contains(&default_io_threads()));
        assert!(default_pregen_threads() >= 1);
        assert_eq!(WorldConfig::new(PathBuf::from("w")).level_name, "world");
    }

    #[test]
    fn flat_level_types() {
        for flat in ["flat", "FLAT", "minecraft:flat", " minecraft:FLAT "] {
            assert!(is_flat_level_type(flat), "{flat}");
        }
        for other in [
            "minecraft:normal",
            "normal",
            "default",
            "largebiomes",
            "flatter",
            "",
        ] {
            assert!(!is_flat_level_type(other), "{other}");
        }
    }

    #[test]
    fn flat_settings_choose_a_flat_generator() {
        let generator =
            choose_generator(&StoredGenerator::Flat(FlatSettings::classic()), overworld());
        assert!(generator.is_flat());
        assert!(generator.persistent());
        assert_eq!(generator.spawn_height(overworld()), -60);
    }

    #[test]
    fn an_unknown_flat_block_gives_an_empty_flat_generator() {
        let mut settings = FlatSettings::classic();
        settings
            .layers
            .push(FlatLayerSpec::new("minecraft:no_such_block", 1));
        let generator = choose_generator(&StoredGenerator::Flat(settings), overworld());
        assert!(generator.is_flat());
        assert!(!generator.persistent());
        assert_eq!(generator.sea_level(), -63);
    }

    #[test]
    fn noise_and_other_generators_give_an_empty_generator() {
        for stored in [
            StoredGenerator::Noise {
                settings: Some("minecraft:overworld".to_owned()),
            },
            StoredGenerator::Noise { settings: None },
            StoredGenerator::Other {
                kind: "minecraft:debug".to_owned(),
            },
        ] {
            let generator = choose_generator(&stored, overworld());
            assert!(!generator.is_flat(), "{stored:?}");
            assert!(!generator.persistent(), "{stored:?}");
            assert_eq!(generator.sea_level(), 63, "{stored:?}");
        }
    }

    #[test]
    fn panic_messages() {
        assert_eq!(panic_message(&"boom"), "boom");
        assert_eq!(panic_message(&String::from("bang")), "bang");
        assert_eq!(panic_message(&3_u8), "unknown panic");
    }

    #[test]
    fn auth_and_proxy_settings_map_plank_toml() {
        let mut plank = PlankConfig::default();
        plank.auth.discovery_url = Some("https://example.invalid/discovery".to_owned());
        plank.proxies.velocity.enabled = true;
        plank.proxies.velocity.secret = "forwarding-secret".to_owned();
        plank.proxies.velocity.online_mode = false;
        plank.proxies.bungee_cord.enabled = true;
        plank.proxies.bungee_cord.online_mode = false;

        assert_eq!(
            auth_settings(&plank),
            AuthSettings {
                discovery_url: Some("https://example.invalid/discovery".to_owned()),
            }
        );
        let proxy = proxy_settings(&plank);
        assert!(proxy.velocity.enabled);
        assert!(!proxy.velocity.online_mode);
        assert_eq!(proxy.velocity.secret, "forwarding-secret");
        assert!(proxy.bungee.enabled);
        assert!(!proxy.bungee.online_mode);

        // Debug is redacted through the auth adapter's settings.
        assert!(!format!("{proxy:?}").contains("forwarding-secret"));

        // An empty secret effectively disables Velocity for forwarding and proxy online mode.
        plank.proxies.velocity.secret.clear();
        assert!(!proxy_settings(&plank).velocity.enabled);
        assert!(!plank.proxy_online_mode(false));
    }

    #[test]
    fn the_user_cache_lives_in_the_server_directory() {
        let config = config(Path::new("srv"));
        assert_eq!(server_dir(&config), Path::new("srv"));
        assert_eq!(
            config.world.dir,
            Path::new("srv").join("world"),
            "the world folder stays server-dir/level-name"
        );

        let bare = LaunchConfig {
            world: WorldConfig::new(PathBuf::from("world")),
            ..config
        };
        assert_eq!(server_dir(&bare), Path::new("."));
    }
}
