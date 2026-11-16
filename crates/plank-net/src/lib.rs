//! # plank-net
//!
//! **Layer:** adapter (driving side). Depends on `plank-ports` and `plank-protocol`; never on
//! the application crate.
//!
//! Accepts TCP connections and runs, per connection:
//!
//! 1. **Handshake → Status**: answers server list pings through [`StatusProvider`].
//! 2. **Handshake → Login**: asks [`LoginGate`] who the player is, enables compression.
//! 3. **Configuration**: sends the shared [`ConfigurationPlan`](plank_ports::ConfigurationPlan)
//!    and negotiates known packs, with keep-alives.
//! 4. **Play**: hands the player to the game through [`GameGateway`]. A reader task forwards
//!    decoded packets; a writer task drains the player's outbound queue, frames and compresses
//!    packets, and writes once per flush.

#![forbid(unsafe_code)]

mod connection;
mod sink;

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use plank_ports::{ConfigurationSource, GameGateway, LoginGate, StatusProvider};
use tokio::net::TcpListener;
use tracing::{debug, info, warn};
use uuid::Uuid;

/// The default slow-login deadline (vanilla and Paper: 30 seconds).
pub const DEFAULT_LOGIN_TIMEOUT: Duration = Duration::from_secs(30);

/// Network settings (from `server.properties`; the login deadline is a Plank default).
#[derive(Debug, Clone)]
pub struct NetSettings {
    /// Address to listen on.
    pub bind: SocketAddr,
    /// Compression threshold in bytes; `None` disables compression.
    pub compression_threshold: Option<usize>,
    /// `prevent-proxy-connections`: send the client's IP to `hasJoined`.
    pub prevent_proxy_connections: bool,
    /// `accepts-transfers`: accept login intents with `Transfer`.
    pub accepts_transfers: bool,
    /// The slow-login deadline covering the login exchange.
    pub login_timeout: Duration,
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
}

/// State shared by every connection.
pub(crate) struct Shared {
    pub settings: NetSettings,
    pub ports: NetPorts,
    /// Random id sent in `login_finished`, shared by all connections of this server session.
    pub session_id: Uuid,
}

/// A bound listener, ready to accept connections.
pub struct NetServer {
    listener: TcpListener,
    shared: Arc<Shared>,
    next_id: AtomicU64,
}

impl NetServer {
    /// Binds the listening socket.
    pub async fn bind(settings: NetSettings, ports: NetPorts) -> std::io::Result<Self> {
        let listener = TcpListener::bind(settings.bind).await?;
        Ok(Self {
            listener,
            shared: Arc::new(Shared {
                settings,
                ports,
                session_id: Uuid::new_v4(),
            }),
            next_id: AtomicU64::new(1),
        })
    }

    /// The address actually bound (useful with port 0 in tests).
    pub fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.listener.local_addr()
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
                            if let Err(e) = connection::handle(id, stream, peer, shared).await {
                                debug!("connection {id} ({peer}) closed: {e}");
                            }
                        });
                    }
                    Err(e) => warn!("failed to accept a connection: {e}"),
                },
            }
        }
    }
}
