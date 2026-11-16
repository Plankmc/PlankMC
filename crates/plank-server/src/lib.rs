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
//! 5. The admin lists (`ops.json`, `whitelist.json`, `banned-players.json`,
//!    `banned-ips.json`) are loaded from the server folder.
//! 6. The game loop, the network and the game thread start; `Done` is logged; then the remote
//!    console (RCON) starts when `enable-rcon` is on, as in vanilla.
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
use plank_app::admin::AdminSetup;
use plank_app::pregen::{PregenOutcome, PregenRequest, pregenerate};
use plank_app::{GameInbox, Server, ServerSettings, StorageTuning, WorldSetup};
use plank_config::{PropertiesWriter, ServerProperties};
use plank_data::dimension::{DimensionType, dimension_type};
use plank_net::{NetPorts, NetServer, NetSettings, RconServer, RconSettings};
use plank_ports::{
    AdminListStore, AdminLists, ChunkGenerator, FlatSettings, IoCompletionSink, LevelId,
    NullAdminListStore, NullServerPropertiesStore, OfflineProfileResolver, ProfileResolver,
    RconGateway, ServerPropertiesStore, StoredGenerator, WorldStorage,
};
use plank_types::{ChunkPos, GameProfile, TextComponent};
use plank_userfiles::UserFiles;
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
    /// Where the world lives and how it is stored.
    pub world: WorldConfig,
    /// The server folder holding `ops.json`, `whitelist.json`, `banned-players.json` and
    /// `banned-ips.json`; `None` keeps the admin lists in memory only (empty at start, never
    /// written).
    pub admin_dir: Option<PathBuf>,
    /// The remote console (`enable-rcon`); `None` when it is off.
    pub rcon: Option<RconSettings>,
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
    /// Maps vanilla `server.properties` onto Plank's settings. `icon` is the PNG bytes of
    /// `server-icon.png`, if present; `server_dir` is the folder the world folder
    /// (`level-name`) is relative to.
    pub fn from_properties(
        props: &ServerProperties,
        icon: Option<&[u8]>,
        server_dir: &Path,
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
            white_list: props.white_list,
            enforce_whitelist: props.enforce_whitelist,
            op_permission_level: props.op_permission_level,
            function_permission_level: props.function_permission_level,
            broadcast_console_to_ops: props.broadcast_console_to_ops,
            broadcast_rcon_to_ops: props.broadcast_rcon_to_ops,
            // Spigot and Paper settings are not read from any file yet (M4 design D2).
            ..ServerSettings::default()
        };
        let net = NetSettings {
            bind: SocketAddr::new(ip, props.server_port),
            compression_threshold: usize::try_from(props.network_compression_threshold).ok(),
        };
        // Vanilla listens on `server-ip` (0.0.0.0 when empty) and refuses port 0; an empty
        // password is refused when the listener starts.
        let rcon = match (props.enable_rcon, props.rcon_port) {
            (false, _) => None,
            (true, 0) => {
                warn!("Invalid rcon port 0 found in server.properties, rcon disabled!");
                None
            }
            (true, port) => Some(RconSettings {
                bind: SocketAddr::new(ip, port),
                password: props.rcon_password.clone(),
            }),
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
            world,
            admin_dir: Some(server_dir.to_path_buf()),
            rcon,
        }
    }

    /// Loads `server.properties` (creating it with defaults) and `server-icon.png` from `dir`.
    pub fn load(dir: &Path) -> Result<Self> {
        let props = ServerProperties::load_or_create(&dir.join("server.properties"))?;
        let icon = std::fs::read(dir.join("server-icon.png")).ok();
        Ok(Self::from_properties(&props, icon.as_deref(), dir))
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
    rcon_addr: Option<SocketAddr>,
    server: Server,
    admin_store: Arc<dyn AdminListStore>,
    game_thread: Option<JoinHandle<()>>,
    net_stop: Option<tokio::sync::oneshot::Sender<()>>,
    net_task: Option<tokio::task::JoinHandle<()>>,
    rcon_stop: Option<tokio::sync::oneshot::Sender<()>>,
    rcon_task: Option<tokio::task::JoinHandle<()>>,
    runtime: Option<tokio::runtime::Runtime>,
}

impl RunningServer {
    /// The address the server listens on.
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// The application core (console input, stop requests from commands).
    pub fn server(&self) -> &Server {
        &self.server
    }

    /// The address the remote console listens on, when it runs.
    pub fn rcon_addr(&self) -> Option<SocketAddr> {
        self.rcon_addr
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
    /// 3. join the game thread, which returns once storage has shut down, then write the
    ///    admin list saves still pending;
    /// 4. stop the runtime, closing the remaining connections.
    fn stop(&mut self) {
        self.stop_accepting();
        self.server.shutdown();
        if let Some(game) = self.game_thread.take() {
            let _ = game.join();
        }
        self.admin_store.shutdown();
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_timeout(Duration::from_secs(2));
        }
    }

    /// Step 1 of [`RunningServer::stop`]: ends the accept loop and waits (bounded) until the
    /// listener is closed.
    fn stop_accepting(&mut self) {
        for stop in [self.net_stop.take(), self.rcon_stop.take()]
            .into_iter()
            .flatten()
        {
            let _ = stop.send(());
        }
        let tasks = [self.net_task.take(), self.rcon_task.take()];
        if let Some(runtime) = self.runtime.as_ref() {
            for task in tasks.into_iter().flatten() {
                // The timer must be created inside the runtime, hence the async block.
                let _ = runtime
                    .block_on(async { tokio::time::timeout(ACCEPT_LOOP_STOP_TIMEOUT, task).await });
            }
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

    let inbox = GameInbox::new();
    let Some(world) = prepare_world(&config, inbox.io_sink(), cancel)? else {
        return Ok(None);
    };
    let (admin_store, lists) = match load_admin_lists(&config, inbox.io_sink()) {
        Ok(loaded) => loaded,
        Err(e) => {
            stop_storage(world.storage.as_ref());
            return Err(e);
        }
    };
    let profiles: Arc<dyn ProfileResolver> = if config.settings.online_mode {
        Arc::new(NoProfileLookup)
    } else {
        Arc::new(OfflineProfileResolver)
    };
    let properties: Arc<dyn ServerPropertiesStore> = match &config.admin_dir {
        Some(dir) => Arc::new(PropertiesWriter::new(dir.join("server.properties"))),
        None => Arc::new(NullServerPropertiesStore),
    };
    let admin = AdminSetup {
        lists,
        store: Arc::clone(&admin_store),
        zone: plank_userfiles::system_time_zone(),
        profiles,
        properties,
    };
    let (server, game) = Server::with_admin(config.settings, world, admin, inbox);
    let frontend = Arc::new(server.frontend());
    let rcon_gateway: Arc<dyn RconGateway> = frontend.clone();
    let ports = NetPorts {
        status: frontend.clone(),
        login: frontend.clone(),
        configuration: frontend.clone(),
        game: frontend,
    };

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_name("Netty Server IO")
        .build()
        .context("creating the network runtime")?;
    let net = runtime
        .block_on(NetServer::bind(config.net.clone(), ports))
        .with_context(|| format!("binding {}", config.net.bind))?;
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
    let (rcon_addr, rcon_stop, rcon_task) = match config.rcon.clone() {
        Some(settings) => start_rcon(&runtime, settings, rcon_gateway),
        None => (None, None, None),
    };
    Ok(Some(RunningServer {
        addr,
        rcon_addr,
        server,
        admin_store,
        game_thread: Some(game_thread),
        net_stop: Some(net_stop),
        net_task: Some(net_task),
        rcon_stop,
        rcon_task,
        runtime: Some(runtime),
    }))
}

/// Name resolution in online mode until the profile API lookup exists (M5 integration): only
/// online players resolve (the admin commands look at them first); other names are unknown.
struct NoProfileLookup;

impl ProfileResolver for NoProfileLookup {
    fn resolve(&self, _name: &str) -> Option<GameProfile> {
        None
    }
}

/// Loads the admin lists from the server folder (step 5); without a folder they are empty
/// and never written.
fn load_admin_lists(
    config: &LaunchConfig,
    sink: Arc<dyn IoCompletionSink>,
) -> Result<(Arc<dyn AdminListStore>, AdminLists)> {
    let Some(dir) = &config.admin_dir else {
        return Ok((Arc::new(NullAdminListStore::new()), AdminLists::default()));
    };
    let store = Arc::new(UserFiles::open(dir.clone(), sink));
    let lists = store
        .load_all()
        .with_context(|| format!("loading the admin lists in {}", dir.display()))?;
    Ok((store, lists))
}

/// The handles of a running RCON listener: its address, its stop signal and its task.
type RconHandles = (
    Option<SocketAddr>,
    Option<tokio::sync::oneshot::Sender<()>>,
    Option<tokio::task::JoinHandle<()>>,
);

/// Starts the remote console (vanilla logs a failure and runs on without it).
fn start_rcon(
    runtime: &tokio::runtime::Runtime,
    settings: RconSettings,
    gateway: Arc<dyn RconGateway>,
) -> RconHandles {
    info!("Starting remote control listener");
    let bind = settings.bind;
    let rcon = match runtime.block_on(RconServer::bind(settings, gateway)) {
        Ok(Some(rcon)) => rcon,
        Ok(None) => return (None, None, None),
        Err(e) => {
            warn!(
                "Unable to initialise RCON on {}:{}: {e}",
                bind.ip(),
                bind.port()
            );
            return (None, None, None);
        }
    };
    let addr = rcon.local_addr().ok();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let task = runtime.spawn(rcon.run(async {
        let _ = stopped.await;
    }));
    (addr, Some(stop), Some(task))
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

    use plank_config::Properties;
    use plank_ports::FlatLayerSpec;

    use super::*;

    fn config(dir: &Path) -> LaunchConfig {
        LaunchConfig {
            settings: ServerSettings {
                online_mode: false,
                ..ServerSettings::default()
            },
            net: NetSettings {
                bind: SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
                compression_threshold: None,
            },
            world: WorldConfig {
                level_type: "minecraft:flat".to_owned(),
                pregen_radius: 0,
                ..WorldConfig::new(dir.join("world"))
            },
            admin_dir: Some(dir.to_path_buf()),
            rcon: None,
        }
    }

    /// One RCON request and its single response packet.
    fn rcon_request(stream: &mut TcpStream, id: i32, kind: i32, body: &str) -> (i32, String) {
        use std::io::{Read, Write};
        stream
            .write_all(&plank_net::rcon::encode(id, kind, body))
            .unwrap();
        let mut header = [0u8; 4];
        stream.read_exact(&mut header).unwrap();
        let mut rest = vec![0u8; usize::try_from(i32::from_le_bytes(header)).unwrap()];
        stream.read_exact(&mut rest).unwrap();
        let reply_id = i32::from_le_bytes(rest[0..4].try_into().unwrap());
        let text = String::from_utf8(rest[8..rest.len() - 2].to_vec()).unwrap();
        (reply_id, text)
    }

    #[test]
    fn rcon_commands_reach_the_game_and_admin_files_are_written() {
        let dir = tempfile::tempdir().unwrap();
        let config = LaunchConfig {
            rcon: Some(RconSettings {
                bind: SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
                password: "pw".to_owned(),
            }),
            ..config(dir.path())
        };
        let running = launch(config).expect("launch");
        let addr = running.rcon_addr().expect("RCON runs");
        let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        assert_eq!(rcon_request(&mut stream, 1, 3, "pw"), (1, String::new()));
        let (id, text) = rcon_request(&mut stream, 2, 2, "list");
        assert_eq!(id, 2);
        assert!(!text.is_empty(), "the game loop answers every command");
        running.shutdown();
        for name in [
            "ops.json",
            "whitelist.json",
            "banned-players.json",
            "banned-ips.json",
        ] {
            let text = std::fs::read_to_string(dir.path().join(name)).unwrap();
            assert_eq!(text, "[]", "{name}");
        }
    }

    #[test]
    fn rcon_properties() {
        let mut props = Properties::default();
        let parse = |props: &Properties| {
            LaunchConfig::from_properties(
                &ServerProperties::from_properties(props).unwrap(),
                None,
                Path::new("srv"),
            )
        };
        assert!(parse(&props).rcon.is_none());
        assert_eq!(parse(&props).admin_dir.as_deref(), Some(Path::new("srv")));
        props.set("enable-rcon", "true");
        props.set("rcon.password", "pw");
        props.set("rcon.port", "25580");
        let rcon = parse(&props).rcon.expect("enabled");
        assert_eq!(rcon.bind, SocketAddr::from((Ipv4Addr::UNSPECIFIED, 25580)));
        assert_eq!(rcon.password, "pw");
        props.set("rcon.port", "0");
        assert!(parse(&props).rcon.is_none());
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
}
