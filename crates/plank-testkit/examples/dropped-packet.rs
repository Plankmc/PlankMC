//! The positive control of `cargo xtask packet-check`: one packet that a server has to drop.
//!
//! Sends a block that only 26.4 has to a 26.3 client, through the real connection writer of
//! `plank-net` and the server's own logger, and prints what the server logs. `packet-check` must
//! find exactly this drop with the search it uses on the sessions' log, so a search that no longer
//! matches the log cannot pass as "nothing dropped". The ports are stubs: the packet comes from
//! here, so no command or content rule of the game decides whether the control works.

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use plank_data::GameVersion;
use plank_net::{DEFAULT_LOGIN_TIMEOUT, NetPorts, NetServer, NetSettings};
use plank_ports::{
    AuthOutcome, Authenticator, ConfigurationPlan, ConfigurationSource, ConnectionId,
    ForwardedPlayer, ForwardingError, GameGateway, JoinRequest, LoginAttempt, LoginDecision,
    LoginGate, Outbound, ProxyForwarding, ServerStatus, SessionQuery, StatusProvider,
};
use plank_protocol::encode_packet;
use plank_protocol::packets::configuration::{FinishConfiguration, SelectKnownPacksRequest};
use plank_protocol::packets::play::Serverbound;
use plank_protocol::packets::play::block::BlockUpdate;
use plank_protocol::types::VarInt;
use plank_testkit::client::{KnownPacks, LoginOptions, TestClient};
use plank_types::{BlockPos, GameProfile, TextComponent};

/// A login without registries that is followed by the one packet.
struct Control {
    /// Offers no pack; the server goes on when the client answers.
    known_packs: Vec<u8>,
    finish: Vec<u8>,
    packet: Vec<u8>,
    sent: AtomicBool,
}

impl StatusProvider for Control {
    fn status(&self) -> ServerStatus {
        ServerStatus {
            version_name: GameVersion::V26_3.release_name().to_owned(),
            protocol: GameVersion::V26_3.protocol(),
            max_players: 1,
            online_players: 0,
            sample: Vec::new(),
            description: TextComponent::text("control"),
            favicon: None,
            enforces_secure_chat: false,
            contact: None,
        }
    }
}

impl LoginGate for Control {
    fn online_mode(&self) -> bool {
        false
    }

    fn proxy_online_mode(&self) -> bool {
        false
    }

    fn login(&self, attempt: LoginAttempt<'_>) -> LoginDecision {
        LoginDecision::Accept(GameProfile::offline(attempt.name))
    }
}

impl Authenticator for Control {
    fn has_joined(&self, _query: &SessionQuery) -> AuthOutcome {
        AuthOutcome::Unverified
    }
}

impl ProxyForwarding for Control {
    fn velocity_request(&self) -> Option<u8> {
        None
    }

    fn velocity_answer(&self, _payload: Option<&[u8]>) -> Result<ForwardedPlayer, ForwardingError> {
        Err(ForwardingError::NotConfigured)
    }

    fn bungee_host(&self, _host: &str) -> Result<Option<ForwardedPlayer>, ForwardingError> {
        Ok(None)
    }
}

impl ConfigurationSource for Control {
    fn plan(&self) -> Arc<ConfigurationPlan> {
        Arc::new(ConfigurationPlan {
            initial: vec![self.known_packs.clone().into()],
            known_packs: Vec::new(),
            alternate_offers: Vec::new(),
            registries: Vec::new(),
            registries_with_data: Vec::new(),
            resource_pack_push: None,
            resource_pack_required: false,
            finish: self.finish.clone().into(),
        })
    }
}

impl GameGateway for Control {
    fn join(&self, request: JoinRequest) {
        let packet = Outbound::Packet(self.packet.clone().into());
        let sent = request.sink.send(packet).is_ok() && request.sink.send(Outbound::Close).is_ok();
        self.sent.store(sent, Ordering::SeqCst);
    }

    fn packet(&self, _connection: ConnectionId, _packet: Serverbound) -> Result<(), Serverbound> {
        Ok(())
    }

    fn leave(&self, _connection: ConnectionId) {}
}

#[tokio::main]
async fn main() -> Result<()> {
    let dir = std::env::temp_dir().join(format!("plank-dropped-packet-{}", std::process::id()));
    let guard = plank_server::logging::init(&dir)?;
    let block = plank_data::translation::registry("minecraft:block")
        .and_then(|blocks| blocks.only_26_4.first())
        .context("no block is new in 26.4")?;
    let state = plank_data::blocks::default_state(block).context("the block's state")?;
    let control = Arc::new(Control {
        known_packs: encode_packet(&SelectKnownPacksRequest { packs: Vec::new() })?,
        finish: encode_packet(&FinishConfiguration)?,
        packet: encode_packet(&BlockUpdate {
            pos: BlockPos::new(0, 0, 0),
            state: VarInt(i32::from(state)),
        })?,
        sent: AtomicBool::new(false),
    });
    let server = NetServer::bind(
        NetSettings {
            bind: SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
            compression_threshold: None,
            prevent_proxy_connections: false,
            accepts_transfers: false,
            proxy_protocol: false,
            login_timeout: DEFAULT_LOGIN_TIMEOUT,
            connection_throttle: Duration::ZERO,
            max_connections: plank_net::DEFAULT_MAX_CONNECTIONS,
            max_connections_per_ip: plank_net::DEFAULT_MAX_CONNECTIONS_PER_IP,
            max_pending_connections: plank_net::DEFAULT_MAX_PENDING_CONNECTIONS,
            max_pending_connections_per_ip: plank_net::DEFAULT_MAX_PENDING_CONNECTIONS_PER_IP,
            game_version: GameVersion::V26_3,
            allowed_connection_ids: String::new(),
            log_ips: true,
            enable_status: true,
        },
        NetPorts {
            status: control.clone(),
            login: control.clone(),
            configuration: control.clone(),
            game: control.clone(),
            authenticator: control.clone(),
            forwarding: control.clone(),
        },
    )
    .await?;
    let addr = server.local_addr()?;
    let running = tokio::spawn(server.run(std::future::pending()));
    let login = LoginOptions::for_version(addr, GameVersion::V26_3);
    // The server closes the connection after the packet, so the join itself never completes.
    let join = TestClient::join_with_login(addr, "Control", 1, KnownPacks::Echo, &login);
    let joined = tokio::time::timeout(Duration::from_secs(30), join).await;
    running.abort();
    ensure!(
        control.sent.load(Ordering::SeqCst),
        "the client never reached the game: {joined:?}"
    );
    drop(guard);
    std::fs::remove_dir_all(&dir)?;
    Ok(())
}
