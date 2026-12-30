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
//! 4. **Play**: hands the player to the game through [`GameGateway`]. The reader applies
//!    the packet rate limit, queues decoded packets in a bounded per-connection queue (it
//!    waits when the queue is full) and a forwarder hands them to the game; a writer task
//!    drains the player's outbound queue, frames and compresses packets, and writes once
//!    per flush. A kick closes the writer, which stops the reader at once.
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
mod throttle;

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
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

/// The default per-address login throttle window (Paper's `settings.connection-throttle`
/// in `bukkit.yml`: 4000 ms; zero disables it).
pub const DEFAULT_CONNECTION_THROTTLE: Duration = Duration::from_millis(4000);

/// Concurrent session-server calls allowed, as in Paper (M5 design D4/D16).
pub(crate) const AUTH_PERMITS: usize = 32;

/// The default total connection cap (`plank-max-connections`): 4096 connections open at
/// once (status, login and play together) — far past any normal server, small enough that
/// idle connections cannot accumulate without bound. 0 disables the cap.
pub const DEFAULT_MAX_CONNECTIONS: usize = 4096;

/// The default per-address connection cap (`plank-max-connections-per-ip`): 1024
/// connections from one address. 0 disables the cap.
pub const DEFAULT_MAX_CONNECTIONS_PER_IP: usize = 1024;

/// The default cap on connections that have not reached play
/// (`plank-max-pending-connections`). 0 disables the cap.
pub const DEFAULT_MAX_PENDING_CONNECTIONS: usize = 512;

/// The default per-address cap on connections that have not reached play
/// (`plank-max-pending-connections-per-ip`). 0 disables the cap.
pub const DEFAULT_MAX_PENDING_CONNECTIONS_PER_IP: usize = 32;

/// What all connections that have not reached play may hold together in their decoders, above
/// [`PREPLAY_FREE_BYTES`] each.
const PREPLAY_BUFFER_BUDGET: usize = 64 * 1024 * 1024;

/// What one connection's decoder may hold before it counts against the shared budget.
pub(crate) const PREPLAY_FREE_BYTES: usize = 16 * 1024;

/// The decoded packet bytes all connections together may have queued for the game.
const INBOUND_BYTES_TOTAL: usize = 256 * 1024 * 1024;

/// The bytes held for connections that have not reached play, against a fixed limit.
pub(crate) struct PreplayBudget {
    used: AtomicUsize,
    limit: usize,
}

impl PreplayBudget {
    fn new(limit: usize) -> Arc<Self> {
        Arc::new(Self {
            used: AtomicUsize::new(0),
            limit,
        })
    }

    /// Takes `bytes` more, or nothing when that would pass the limit.
    pub(crate) fn take(&self, bytes: usize) -> bool {
        self.used
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |used| {
                used.checked_add(bytes).filter(|total| *total <= self.limit)
            })
            .is_ok()
    }

    pub(crate) fn give_back(&self, bytes: usize) {
        self.used.fetch_sub(bytes, Ordering::SeqCst);
    }
}

/// How long the accept loops pause after an accept error (1 second, as in Netty): at the
/// file-descriptor limit the listener stays readable, so retrying at once would spin.
pub(crate) const ACCEPT_ERROR_BACKOFF: Duration = Duration::from_secs(1);

/// Counts the connections open at once, in total and per client address, and refuses new
/// ones over the configured caps. A [`ConnectionGuard`] holds one slot until its
/// connection ends.
pub(crate) struct ConnectionLimiter {
    total: AtomicUsize,
    per_ip: Mutex<HashMap<IpAddr, usize>>,
    max_total: usize,
    max_per_ip: usize,
}

impl ConnectionLimiter {
    fn new(max_total: usize, max_per_ip: usize) -> Arc<Self> {
        Arc::new(Self {
            total: AtomicUsize::new(0),
            per_ip: Mutex::new(HashMap::new()),
            max_total,
            max_per_ip,
        })
    }

    /// Takes a slot for a connection from `ip`, or returns `None` when a cap is reached
    /// (a cap of 0 disables that limit).
    fn try_acquire(self: &Arc<Self>, ip: IpAddr) -> Option<ConnectionGuard> {
        self.try_acquire_with(ip, true)
    }

    /// [`Self::try_acquire`], with the per-address cap only when `per_address` is set.
    pub(crate) fn try_acquire_with(
        self: &Arc<Self>,
        ip: IpAddr,
        per_address: bool,
    ) -> Option<ConnectionGuard> {
        let mut per_ip = self.per_ip.lock().unwrap_or_else(PoisonError::into_inner);
        if self.max_total > 0 && self.total.load(Ordering::SeqCst) >= self.max_total {
            return None;
        }
        if per_address
            && self.max_per_ip > 0
            && per_ip.get(&ip).copied().unwrap_or(0) >= self.max_per_ip
        {
            return None;
        }
        self.total.fetch_add(1, Ordering::SeqCst);
        *per_ip.entry(ip).or_insert(0) += 1;
        Some(ConnectionGuard {
            limiter: Arc::clone(self),
            ip,
        })
    }

    fn release(&self, ip: IpAddr) {
        self.total.fetch_sub(1, Ordering::SeqCst);
        let mut per_ip = self.per_ip.lock().unwrap_or_else(PoisonError::into_inner);
        match per_ip.get_mut(&ip) {
            Some(count) if *count > 1 => *count -= 1,
            _ => {
                per_ip.remove(&ip);
            }
        }
    }
}

/// One held connection slot; dropping it hands the slot back.
pub(crate) struct ConnectionGuard {
    limiter: Arc<ConnectionLimiter>,
    ip: IpAddr,
}

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        self.limiter.release(self.ip);
    }
}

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
    /// The slow-login deadline covering the login exchange. The status exchange shares
    /// this connection deadline, so trickled bytes cannot hold it open.
    pub login_timeout: Duration,
    /// The per-address login throttle window (Paper's `settings.connection-throttle`):
    /// a login handshake from an address that logged in again inside the window is refused.
    /// Zero disables it; loopback addresses are never throttled.
    pub connection_throttle: Duration,
    /// `plank-max-connections`: the most connections open at once in total (status, login
    /// and play); 0 means no limit. Connections over the cap are closed at accept.
    pub max_connections: usize,
    /// `plank-max-connections-per-ip`: the most connections open at once from one client
    /// address (the socket peer, before any proxy header); 0 means no limit.
    pub max_connections_per_ip: usize,
    /// `plank-max-pending-connections`: the most connections that have not reached play yet;
    /// 0 means no limit.
    pub max_pending_connections: usize,
    /// `plank-max-pending-connections-per-ip`: the same for one client address (after any
    /// PROXY header); 0 means no limit. Not applied to loopback or behind proxy forwarding.
    pub max_pending_connections_per_ip: usize,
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
    /// Limits the lines about refused connections that name no player.
    pub(crate) unnamed: login::QuietLog,
    pub settings: NetSettings,
    pub ports: NetPorts,
    /// Random id sent in `login_finished`, shared by all connections of this server session.
    pub session_id: Uuid,
    /// The RSA key pair for this server start; never part of settings, so test literals and
    /// `Debug` never see it.
    pub server_key: ServerKey,
    /// Bounds concurrent session-server calls; permits are held inside the blocking closure.
    pub auth_slots: Arc<Semaphore>,
    /// The per-address login throttle over the listening socket.
    pub(crate) throttle: throttle::ConnectionThrottle,
    /// The open-connection caps (total and per address), counted from accept to close.
    pub connections: Arc<ConnectionLimiter>,
    /// The caps on connections that have not reached play.
    pub(crate) pending: Arc<ConnectionLimiter>,
    /// The bytes held for connections that have not reached play.
    pub(crate) preplay: Arc<PreplayBudget>,
    /// The bytes of the packets queued for the game, over all connections.
    pub(crate) inbound_bytes: Arc<Semaphore>,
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
        let throttle = throttle::ConnectionThrottle::new(settings.connection_throttle);
        let connections =
            ConnectionLimiter::new(settings.max_connections, settings.max_connections_per_ip);
        let pending = ConnectionLimiter::new(
            settings.max_pending_connections,
            settings.max_pending_connections_per_ip,
        );
        Ok(Self {
            listener,
            shared: Arc::new(Shared {
                settings,
                ports,
                session_id: Uuid::new_v4(),
                server_key,
                auth_slots: Arc::new(Semaphore::new(AUTH_PERMITS)),
                throttle,
                connections,
                pending,
                preplay: PreplayBudget::new(PREPLAY_BUFFER_BUDGET),
                inbound_bytes: Arc::new(Semaphore::new(INBOUND_BYTES_TOTAL)),
                dropped_packets: Arc::new(AtomicU64::new(0)),
                unnamed: login::QuietLog::default(),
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
                        // Over a connection cap the socket is closed at once, before any
                        // byte is read; the slot is held for the connection's lifetime.
                        let Some(guard) = self.shared.connections.try_acquire(peer.ip()) else {
                            debug!("refusing connection from {peer}: connection limit reached");
                            continue;
                        };
                        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
                        let shared = Arc::clone(&self.shared);
                        tokio::spawn(async move {
                            let _guard = guard;
                            let shown = shared.settings.loggable_address(peer);
                            if let Err(e) = connection::handle(id, stream, peer, shared).await {
                                // The error can repeat what the client sent.
                                debug!(
                                    "connection {id} ({shown}) closed: {}",
                                    plank_types::log_line(&e.to_string())
                                );
                            }
                        });
                    }
                    Err(e) => {
                        warn!("failed to accept a connection: {e}");
                        // Pause before retrying (1 s, as Netty does): at the descriptor
                        // limit the listener stays readable and an immediate retry would
                        // spin, logging every iteration.
                        tokio::select! {
                            () = &mut shutdown => break,
                            () = tokio::time::sleep(ACCEPT_ERROR_BACKOFF) => {}
                        }
                    }
                },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(last: u8) -> IpAddr {
        IpAddr::from([127, 0, 0, last])
    }

    #[test]
    fn caps_bound_total_and_per_address_connections() {
        let limiter = ConnectionLimiter::new(2, 1);
        let first = limiter.try_acquire(ip(10)).expect("first connection");
        // The per-address cap refuses a second connection from the same address.
        assert!(limiter.try_acquire(ip(10)).is_none());
        let second = limiter.try_acquire(ip(11)).expect("second connection");
        // The total cap refuses a third from anywhere.
        assert!(limiter.try_acquire(ip(12)).is_none());
        // Dropping a guard hands its slot (and per-address slot) back.
        drop(first);
        let third = limiter.try_acquire(ip(10)).expect("slot handed back");
        drop(second);
        drop(third);
        assert!(limiter.try_acquire(ip(10)).is_some());
    }

    #[test]
    fn the_per_address_cap_can_be_left_out() {
        let limiter = ConnectionLimiter::new(3, 1);
        let first = limiter.try_acquire_with(ip(1), false).expect("first");
        let second = limiter.try_acquire_with(ip(1), false).expect("second");
        let third = limiter.try_acquire_with(ip(1), false).expect("third");
        assert!(limiter.try_acquire_with(ip(1), false).is_none());
        drop((first, second, third));
    }

    #[test]
    fn the_preplay_budget_refuses_what_would_pass_it() {
        let budget = PreplayBudget::new(10);
        assert!(budget.take(6));
        assert!(!budget.take(5));
        assert!(budget.take(4));
        budget.give_back(10);
        assert!(budget.take(10));
    }

    #[test]
    fn a_zero_cap_disables_its_limit() {
        let limiter = ConnectionLimiter::new(0, 0);
        let guards: Vec<_> = (0..300)
            .map(|_| limiter.try_acquire(ip(1)).expect("unlimited"))
            .collect();
        assert_eq!(guards.len(), 300);
    }

    #[test]
    fn accept_errors_pause_for_one_second() {
        assert_eq!(ACCEPT_ERROR_BACKOFF, Duration::from_secs(1));
    }

    #[test]
    fn loggable_address_hides_the_ip_when_log_ips_is_off() {
        let mut settings = NetSettings {
            bind: "127.0.0.1:0".parse().unwrap(),
            compression_threshold: None,
            prevent_proxy_connections: false,
            accepts_transfers: false,
            proxy_protocol: false,
            login_timeout: Duration::from_secs(30),
            connection_throttle: Duration::ZERO,
            max_connections: DEFAULT_MAX_CONNECTIONS,
            max_connections_per_ip: DEFAULT_MAX_CONNECTIONS_PER_IP,
            max_pending_connections: DEFAULT_MAX_PENDING_CONNECTIONS,
            max_pending_connections_per_ip: DEFAULT_MAX_PENDING_CONNECTIONS_PER_IP,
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
