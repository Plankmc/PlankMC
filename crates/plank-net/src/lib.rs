//! # plank-net
//!
//! **Layer:** adapter (driving side). Depends on `plank-ports` and `plank-protocol`; never on
//! the application crate.
//!
//! Accepts TCP connections and runs, per connection:
//!
//! 1. **Handshake → Status**: answers server list pings through [`StatusProvider`].
//! 2. **Handshake → Login**: validates the name (in proxy online mode), runs the RSA
//!    encryption handshake and the session check in online mode, or resolves the proxy-forwarded
//!    identity offline, then enables compression.
//! 3. **Configuration**: sends the shared [`ConfigurationPlan`](plank_ports::ConfigurationPlan)
//!    and negotiates known packs, with keep-alives.
//! 4. **Play**: hands the player to the game through [`GameGateway`]. A reader task forwards
//!    decoded packets; a writer task drains the player's outbound queue, frames and compresses
//!    packets, and writes once per flush.
//!
//! [`rcon`] is the remote console listener (Source RCON), driving
//! [`RconGateway`](plank_ports::RconGateway).

#![forbid(unsafe_code)]

mod connection;

pub use connection::{DROPPED_PACKET_LOG, dropped_packet_line};
mod login;
mod proxy;
pub mod rcon;
mod sink;
pub mod tap;

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use plank_data::game_version::GameVersion;
use plank_ports::{
    Authenticator, ConfigurationSource, GameGateway, LoginGate, ProxyForwarding, StatusProvider,
};
use plank_protocol::crypto::{CryptoError, ServerKey};
pub use rcon::{RconServer, RconSettings};
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use tracing::{debug, info, warn};
use uuid::Uuid;

/// The default slow-login deadline (vanilla and Paper: 30 seconds).
pub const DEFAULT_LOGIN_TIMEOUT: Duration = Duration::from_secs(30);

/// Concurrent session-server calls allowed, as in Paper (M5 design D4/D16).
pub(crate) const AUTH_PERMITS: usize = 32;

/// Why [`NetServer::bind`] could not start.
#[derive(Debug, thiserror::Error)]
pub enum NetError {
    /// The listening socket could not be bound.
    #[error("I/O: {0}")]
    Io(#[from] std::io::Error),
    /// The server key pair could not be generated or encoded.
    #[error("crypto: {0}")]
    Crypto(#[from] CryptoError),
}

/// Network settings (from `server.properties`; the login deadline is a Plank default).
#[derive(Debug, Clone)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "mirrors the independent boolean keys of server.properties"
)]
pub struct NetSettings {
    /// Address to listen on.
    pub bind: SocketAddr,
    /// Compression threshold in bytes; `None` disables compression.
    pub compression_threshold: Option<usize>,
    /// `prevent-proxy-connections`: send the client's IP to `hasJoined`.
    pub prevent_proxy_connections: bool,
    /// `accepts-transfers`: accept login intents with `Transfer`.
    pub accepts_transfers: bool,
    /// Read a `HAProxy` PROXY protocol v1/v2 header before every connection and use the
    /// forwarded client address (Paper's `proxies.proxy-protocol`). When on, a missing or
    /// malformed header closes the connection.
    pub proxy_protocol: bool,
    /// The slow-login deadline covering the login exchange.
    pub login_timeout: Duration,
    /// The Minecraft release this server speaks: its protocol is accepted in the handshake
    /// and advertised in the status.
    pub game_version: GameVersion,
    /// `allowed-connection-ids`: the raw comma list of connection ids (`_id` in the handshake
    /// host's query) that may connect; empty means everybody.
    pub allowed_connection_ids: String,
    /// `log-ips`: player addresses may appear in log lines; false hides them.
    pub log_ips: bool,
    /// `enable-status`: answer server list pings; false ignores status requests.
    pub enable_status: bool,
}

impl NetSettings {
    /// An address as log lines may show it: itself, or `IP hidden` when `log-ips` is off,
    /// as vanilla's loggable address does.
    pub fn loggable_address(&self, address: SocketAddr) -> String {
        if self.log_ips {
            address.to_string()
        } else {
            "IP hidden".to_owned()
        }
    }
}

/// The application ports the network adapter drives.
#[derive(Clone)]
pub struct NetPorts {
    /// Server list status.
    pub status: Arc<dyn StatusProvider>,
    /// Login decisions.
    pub login: Arc<dyn LoginGate>,
    /// Configuration content.
    pub configuration: Arc<dyn ConfigurationSource>,
    /// The game.
    pub game: Arc<dyn GameGateway>,
    /// The Mojang session-server check used by online mode.
    pub authenticator: Arc<dyn Authenticator>,
    /// Velocity/BungeeCord forwarding, when configured.
    pub forwarding: Arc<dyn ProxyForwarding>,
}

/// State shared by every connection.
pub(crate) struct Shared {
    pub settings: NetSettings,
    pub ports: NetPorts,
    /// Random id sent in `login_finished`, shared by all connections of this server session.
    pub session_id: Uuid,
    /// The RSA key pair for this server start; never part of settings, so test literals and
    /// `Debug` never see it.
    pub server_key: ServerKey,
    /// Bounds concurrent session-server calls; permits are held inside the blocking closure.
    pub auth_slots: Arc<Semaphore>,
    /// Clientbound play packets the version adapter could not translate and dropped.
    pub(crate) dropped_packets: Arc<AtomicU64>,
}

impl Shared {
    pub(crate) fn server_key(&self) -> &ServerKey {
        &self.server_key
    }
}

/// A bound listener, ready to accept connections.
pub struct NetServer {
    listener: TcpListener,
    shared: Arc<Shared>,
    next_id: AtomicU64,
}

impl NetServer {
    /// Binds the listening socket.
    ///
    /// The session server key pair is generated here, before the listener binds, exactly like
    /// vanilla: even an offline server has a key ready (`Generating keypair`).
    pub async fn bind(settings: NetSettings, ports: NetPorts) -> Result<Self, NetError> {
        info!("Generating keypair");
        let server_key = ServerKey::generate()?;
        let listener = TcpListener::bind(settings.bind).await?;
        Ok(Self {
            listener,
            shared: Arc::new(Shared {
                settings,
                ports,
                session_id: Uuid::new_v4(),
                server_key,
                auth_slots: Arc::new(Semaphore::new(AUTH_PERMITS)),
                dropped_packets: Arc::new(AtomicU64::new(0)),
            }),
            next_id: AtomicU64::new(1),
        })
    }

    /// The address actually bound (useful with port 0 in tests).
    pub fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    /// The counter of clientbound play packets the version adapter dropped.
    pub fn dropped_packets(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.shared.dropped_packets)
    }

    /// Accepts connections until `shutdown` completes.
    pub async fn run(self, shutdown: impl std::future::Future<Output = ()>) {
        if let Ok(addr) = self.listener.local_addr() {
            info!("Listening on {addr}");
        }
        tokio::pin!(shutdown);
        loop {
            tokio::select! {
                () = &mut shutdown => break,
                accepted = self.listener.accept() => match accepted {
                    Ok((stream, peer)) => {
                        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
                        let shared = Arc::clone(&self.shared);
                        tokio::spawn(async move {
                            let shown = shared.settings.loggable_address(peer);
                            if let Err(e) = connection::handle(id, stream, peer, shared).await {
                                debug!("connection {id} ({shown}) closed: {e}");
                            }
                        });
                    }
                    Err(e) => warn!("failed to accept a connection: {e}"),
                },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loggable_address_hides_the_ip_when_log_ips_is_off() {
        let mut settings = NetSettings {
            bind: "127.0.0.1:0".parse().unwrap(),
            compression_threshold: None,
            prevent_proxy_connections: false,
            accepts_transfers: false,
            proxy_protocol: false,
            login_timeout: Duration::from_secs(30),
            game_version: GameVersion::V26_3,
            allowed_connection_ids: String::new(),
            log_ips: true,
            enable_status: true,
        };
        let peer: SocketAddr = "192.0.2.7:25565".parse().unwrap();
        assert_eq!(settings.loggable_address(peer), "192.0.2.7:25565");
        settings.log_ips = false;
        assert_eq!(settings.loggable_address(peer), "IP hidden");
    }
}
