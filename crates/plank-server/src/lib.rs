//! # plank-server
//!
//! **Layer:** composition root. The only crate that knows every other crate.
//!
//! [`launch`] builds the application core, the world (generator and storage) and the network
//! adapter from a [`LaunchConfig`], starts the game thread and the async runtime, and returns
//! a [`RunningServer`] handle. The `plank` binary and in-process integration tests both use
//! it.
//!
//! The world is not persisted yet: storage is [`NullStorage`], so every start is a fresh
//! superflat world whose chunks go through the full chunk lifecycle (loads find nothing, the
//! generator fills them in, unloads and saves are discarded).

#![forbid(unsafe_code)]

pub mod logging;

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::Path;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use base64::Engine;
use plank_app::{GameInbox, Server, ServerSettings, StorageTuning, WorldSetup};
use plank_config::ServerProperties;
use plank_data::dimension::dimension_type;
use plank_net::{NetPorts, NetServer, NetSettings};
use plank_ports::{ChunkGenerator, NullStorage, SpawnPoint, WorldInfo};
use plank_types::{BlockPos, TextComponent};
use plank_worldgen::FlatGenerator;
use tracing::{info, warn};

/// Everything needed to start a server.
#[derive(Debug, Clone)]
pub struct LaunchConfig {
    /// Application settings.
    pub settings: ServerSettings,
    /// Network settings.
    pub net: NetSettings,
}

impl LaunchConfig {
    /// Maps vanilla `server.properties` onto Plank's settings. `icon` is the PNG bytes of
    /// `server-icon.png`, if present.
    pub fn from_properties(props: &ServerProperties, icon: Option<&[u8]>) -> Self {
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
        };
        let net = NetSettings {
            bind: SocketAddr::new(ip, props.server_port),
            compression_threshold: usize::try_from(props.network_compression_threshold).ok(),
        };
        Self { settings, net }
    }

    /// Loads `server.properties` (creating it with defaults) and `server-icon.png` from `dir`.
    pub fn load(dir: &Path) -> Result<Self> {
        let props = ServerProperties::load_or_create(&dir.join("server.properties"))?;
        if !props.level_type.ends_with("flat") {
            warn!(
                "level-type={} is not supported yet; generating a superflat world instead",
                props.level_type
            );
        }
        let icon = std::fs::read(dir.join("server-icon.png")).ok();
        Ok(Self::from_properties(&props, icon.as_deref()))
    }
}

/// The world name used while worlds are not persisted (vanilla's default `level-name`).
const LEVEL_NAME: &str = "world";

/// Stack size of the game thread. Chunk NBT handled on the game thread can nest deeply, and
/// deep `Clone`/`PartialEq` of NBT recurse (lead amendment 3), so the thread gets the same
/// 8 MiB as storage workers instead of the platform default (1 MiB on Windows).
const GAME_THREAD_STACK: usize = 8 * 1024 * 1024;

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
    /// and the network, and waits for all of it.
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

/// Starts a server: binds the socket, starts the game thread and the network runtime.
pub fn launch(config: LaunchConfig) -> Result<RunningServer> {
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
    let world = transient_world(&config.settings, &inbox);
    let (server, game) = Server::new(config.settings, world, inbox);
    let frontend = Arc::new(server.frontend());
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

    let game_thread = std::thread::Builder::new()
        .name("Server thread".into())
        .stack_size(GAME_THREAD_STACK)
        .spawn(move || game.run())
        .context("spawning the server thread")?;

    info!(
        "Done ({:.3}s)! For help, type \"help\"",
        started.elapsed().as_secs_f64()
    );
    Ok(RunningServer {
        addr,
        server,
        game_thread: Some(game_thread),
        net_stop: Some(net_stop),
        net_task: Some(net_task),
        runtime: Some(runtime),
    })
}

/// The world while nothing is persisted: a classic superflat overworld on [`NullStorage`],
/// with the seed, difficulty and hardcore flag of the settings (the values a new world is
/// created with) and the spawn on top of the terrain at (0, 0).
fn transient_world(settings: &ServerSettings, inbox: &GameInbox) -> WorldSetup {
    let generator = FlatGenerator::classic();
    let spawn_y = dimension_type("minecraft:overworld")
        .map_or(-60, |overworld| generator.spawn_height(overworld));
    let spawn = SpawnPoint {
        pos: BlockPos::new(0, spawn_y, 0),
        yaw: 0.0,
        pitch: 0.0,
    };
    WorldSetup {
        info: WorldInfo::transient(
            LEVEL_NAME,
            settings.seed,
            spawn,
            settings.difficulty,
            settings.hardcore,
        ),
        generator: Arc::new(generator),
        storage: Arc::new(NullStorage::new(inbox.io_sink())),
    }
}

#[cfg(test)]
mod tests {
    use std::net::TcpStream;

    use super::*;

    fn config() -> LaunchConfig {
        LaunchConfig {
            settings: ServerSettings {
                online_mode: false,
                ..ServerSettings::default()
            },
            net: NetSettings {
                bind: SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
                compression_threshold: None,
            },
        }
    }

    #[test]
    fn stop_closes_the_listener_before_stopping_the_game() {
        let mut running = launch(config()).expect("launch");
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
    fn the_transient_world_is_a_classic_flat_world_on_null_storage() {
        let settings = ServerSettings {
            seed: 42,
            hardcore: true,
            ..ServerSettings::default()
        };
        let world = transient_world(&settings, &GameInbox::new());
        assert_eq!(world.info.seed, 42);
        assert!(world.info.hardcore);
        assert_eq!(world.info.level_name, "world");
        assert_eq!(world.info.spawn.pos, BlockPos::new(0, -60, 0));
        assert!(world.generator.persistent());
        assert_eq!(
            world.storage.backlog(),
            plank_ports::StorageBacklog::default()
        );
    }
}
