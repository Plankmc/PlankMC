//! # plank-server
//!
//! **Layer:** composition root. The only crate that knows every other crate.
//!
//! [`launch`] builds the application core, the world generator and the network adapter from
//! a [`LaunchConfig`], starts the game thread and the async runtime, and returns a
//! [`RunningServer`] handle. The `plank` binary and in-process integration tests both use it.

#![forbid(unsafe_code)]

pub mod logging;

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::Path;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Instant;

use anyhow::{Context, Result};
use base64::Engine;
use plank_app::{Server, ServerSettings};
use plank_config::ServerProperties;
use plank_net::{NetPorts, NetServer, NetSettings};
use plank_types::TextComponent;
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

/// A running server. Dropping it without calling [`RunningServer::shutdown`] stops it too.
pub struct RunningServer {
    addr: SocketAddr,
    server: Server,
    game_thread: Option<JoinHandle<()>>,
    net_stop: Option<tokio::sync::oneshot::Sender<()>>,
    runtime: Option<tokio::runtime::Runtime>,
}

impl RunningServer {
    /// The address the server listens on.
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// Kicks every player, stops the game loop and the network, and waits for both.
    pub fn shutdown(mut self) {
        self.stop();
    }

    fn stop(&mut self) {
        self.server.shutdown();
        if let Some(game) = self.game_thread.take() {
            let _ = game.join();
        }
        if let Some(stop) = self.net_stop.take() {
            let _ = stop.send(());
        }
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_timeout(std::time::Duration::from_secs(2));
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

    let generator = Box::new(FlatGenerator::classic());
    let (server, game) = Server::new(config.settings, generator);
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
    runtime.spawn(net.run(async {
        let _ = stopped.await;
    }));

    let game_thread = std::thread::Builder::new()
        .name("Server thread".into())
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
        runtime: Some(runtime),
    })
}
