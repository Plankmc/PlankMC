//! Login-state helpers: Paper's name validation, the constant-time challenge check and the
//! disconnect texts of the D15 kick table.
//!
//! The state machine itself lives in [`crate::connection`]; everything here is pure so the
//! texts and edge conditions can be tested without a socket.

use plank_ports::ForwardingError;
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use plank_types::TextComponent;
use plank_types::text::{Content, TranslationArg};
use subtle::ConstantTimeEq;

/// Length of the RSA challenge (vanilla sends four random bytes).
pub(crate) const CHALLENGE_LEN: usize = 4;
/// Length of the AES-128 shared secret; any other length is a protocol error.
pub(crate) const SECRET_LEN: usize = 16;

/// Paper's `StringUtil.isReasonablePlayerName`: `[a-zA-Z0-9_.]{1,16}`.
///
/// It validates the raw `hello` name only in proxy online mode (design D10); offline mode and
/// a direct connection validate no characters here.
pub(crate) fn is_reasonable_player_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 16
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'.')
}

/// Compares the decrypted challenge with the one sent, in constant time.
pub(crate) fn challenge_matches(expected: &[u8], actual: &[u8]) -> bool {
    !expected.is_empty() && expected.len() == actual.len() && bool::from(expected.ct_eq(actual))
}

/// Compares a 26.4 client key response's integrity digest with the derived one, in constant time.
pub(crate) fn key_signature_matches(expected: &[u8; 32], actual: &[u8; 32]) -> bool {
    bool::from(expected.ct_eq(actual))
}

/// The session server did not confirm the account.
pub(crate) fn unverified_username() -> TextComponent {
    TextComponent::translatable("multiplayer.disconnect.unverified_username", vec![])
}

/// The session server could not be asked (down, timeout, 5xx, discovery failure).
pub(crate) fn authservers_down() -> TextComponent {
    TextComponent::translatable("multiplayer.disconnect.authservers_down", vec![])
}

/// The 30 s total login deadline expired, including waiting for an auth slot.
pub(crate) fn slow_login() -> TextComponent {
    TextComponent::translatable("multiplayer.disconnect.slow_login", vec![])
}

/// The intent was `Transfer` and `accepts-transfers` is false.
pub(crate) fn transfers_disabled() -> TextComponent {
    TextComponent::translatable("multiplayer.disconnect.transfers_disabled", vec![])
}

/// A protocol/login error, reported like Java's internal exception without a class name.
pub(crate) fn internal_exception(reason: &str) -> TextComponent {
    TextComponent::translatable(
        "disconnect.genericReason",
        vec![TextComponent::text(format!("Internal Exception: {reason}"))],
    )
}

/// The single reason for every malformed `key`/challenge failure.
///
/// Paper throws `IllegalStateException("Protocol error")` for a bad key ciphertext, a secret AES
/// cannot accept and a bad challenge. Using distinct texts here would expose a remote PKCS#1
/// v1.5 padding oracle before the auth semaphore; every variant must therefore be byte-identical
/// on the wire (it is sent before the cipher is installed).
pub(crate) fn protocol_error() -> TextComponent {
    internal_exception("Protocol error")
}

/// The client answered a login query with an unknown transaction id.
pub(crate) fn unexpected_query_response() -> TextComponent {
    TextComponent::translatable("multiplayer.disconnect.unexpected_query_response", vec![])
}

/// Paper's text for a missing Velocity answer.
pub(crate) const VELOCITY_REQUIRED: &str = "This server requires you to connect with Velocity.";
/// Paper's text for a bad Velocity HMAC.
pub(crate) const VELOCITY_BAD_SIGNATURE: &str = "Unable to verify player details";
/// Paper's text when `BungeeCord` is enabled but the client did not forward an address.
pub(crate) const BUNGEE_REQUIRED: &str =
    "If you wish to use IP forwarding, please enable it in your BungeeCord config as well!";
/// The text when a client sends `BungeeCord` data to a server without forwarding enabled.
/// Paper's text names `spigot.yml`, which Plank never reads; the switch here is the
/// `proxies.bungee-cord` table of `plank.toml`, so the text names that instead.
pub(crate) const BUNGEE_UNKNOWN_DATA: &str =
    "Unknown data in login hostname, did you forget to enable BungeeCord forwarding in plank.toml?";

/// A component as the console shows it: literal text as is, translation keys in the server's
/// `en_us` English with their arguments, then the children. Every text a disconnect of this
/// crate carries is made of these.
pub(crate) fn english(component: &TextComponent) -> String {
    let mut out = match &component.content {
        Content::Translatable {
            key,
            args,
            fallback,
        } => {
            let args: Vec<String> = args
                .iter()
                .map(|arg| match arg {
                    TranslationArg::Component(component) => english(component),
                    TranslationArg::Byte(v) => v.to_string(),
                    TranslationArg::Short(v) => v.to_string(),
                    TranslationArg::Int(v) => v.to_string(),
                    TranslationArg::Long(v) => v.to_string(),
                    TranslationArg::Float(v) => v.to_string(),
                    TranslationArg::Double(v) => v.to_string(),
                })
                .collect();
            let template = plank_data::lang::get(key)
                .or(fallback.as_deref())
                .unwrap_or(key);
            plank_data::lang::format(template, &args)
        }
        _ => TextComponent {
            content: component.content.clone(),
            ..TextComponent::default()
        }
        .to_plain_string(),
    };
    for child in &component.extra {
        out.push_str(&english(child));
    }
    out
}

/// How often one address may add a line about a refusal that carries no player name.
const QUIET_INTERVAL: Duration = Duration::from_secs(10);

/// The most addresses remembered for [`QuietLog`].
const QUIET_ADDRESSES: usize = 1024;

/// Limits the log lines about connections without a name (proxy header faults, throttled
/// and refused handshakes), so that whoever repeats them cannot fill the log.
#[derive(Debug, Default)]
pub(crate) struct QuietLog(Mutex<HashMap<IpAddr, (Instant, u32)>>);

impl QuietLog {
    /// Whether a line about `ip` may be written at `now`: `Some` with the number of lines
    /// held back since the last one, `None` to hold this one back too.
    pub(crate) fn allow(&self, ip: IpAddr, now: Instant) -> Option<u32> {
        let mut seen = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((last, held)) = seen.get_mut(&ip) {
            if now.saturating_duration_since(*last) < QUIET_INTERVAL {
                *held = held.saturating_add(1);
                return None;
            }
            *last = now;
            return Some(std::mem::take(held));
        }
        if seen.len() >= QUIET_ADDRESSES {
            seen.retain(|_, (last, _)| now.saturating_duration_since(*last) < QUIET_INTERVAL);
            // Still full: so many addresses at once get no line each.
            if seen.len() >= QUIET_ADDRESSES {
                return None;
            }
        }
        seen.insert(ip, (now, 0));
        Some(0)
    }
}

/// Maps a Velocity forwarding failure to Paper's kick.
///
/// `NotConfigured` cannot come from a query the server did not send; treating it as a protocol
/// error keeps a future adapter mistake fail-closed.
pub(crate) fn velocity_error(error: &ForwardingError) -> TextComponent {
    match error {
        ForwardingError::Required => TextComponent::text(VELOCITY_REQUIRED),
        ForwardingError::BadSignature => TextComponent::text(VELOCITY_BAD_SIGNATURE),
        ForwardingError::UnsupportedVersion(version) => internal_exception(&format!(
            "Unsupported forwarding version {version}, wanted upto 4"
        )),
        ForwardingError::BadPayload(reason) => internal_exception(reason),
        ForwardingError::NotConfigured => internal_exception(&error.to_string()),
    }
}

/// Maps a `BungeeCord` host-parsing failure to Paper's kick.
///
/// The port signals "data present but forwarding disabled" as `NotConfigured` and "forwarding
/// enabled but the host is plain/short" as `Required`; those are the two distinct Paper texts.
pub(crate) fn bungee_error(error: &ForwardingError) -> TextComponent {
    match error {
        ForwardingError::NotConfigured => TextComponent::text(BUNGEE_UNKNOWN_DATA),
        ForwardingError::Required => TextComponent::text(BUNGEE_REQUIRED),
        ForwardingError::BadPayload(reason) => internal_exception(reason),
        other => internal_exception(&other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use bytes::Bytes;
    use plank_data::GameVersion;
    use plank_ports::{
        AuthOutcome, AuthenticatedProfile, Authenticator, ClientSink, ConfigurationPlan,
        ConfigurationSource, ForwardedPlayer, ForwardingError, GameGateway, JoinRequest,
        LoginAttempt, LoginDecision, LoginGate, Outbound, PacketHold, ProxyForwarding,
        ServerStatus, SessionQuery, StatusProvider,
    };
    use plank_protocol::crypto::{self, Cfb8};
    use plank_protocol::frame::{FrameDecoder, FrameEncoder, split_packet_id};
    use plank_protocol::packets::handshake::{Intent, Intention};
    use plank_protocol::packets::login::{self, v26_4};
    use plank_protocol::packets::{configuration as cfg, play};
    use plank_protocol::session_crypto::{
        PublicPeerInfo, SessionCommonInfo, SessionKeyPair, SessionKeys, Side,
    };
    use plank_protocol::types::{
        BoundedByteArray, BoundedRawBytes, BoundedString, ByteArray, VarInt,
    };
    use plank_protocol::{Encode, Packet, decode_exact, encode_packet};
    use plank_types::{GameProfile, ProfileProperty, TextComponent};
    use rsa::pkcs8::DecodePublicKey;
    use rsa::rand_core::OsRng;
    use rsa::{Pkcs1v15Encrypt, RsaPublicKey};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;
    use uuid::Uuid;

    use super::*;
    use crate::{NetPorts, NetServer, NetSettings};

    const TIMEOUT: Duration = Duration::from_secs(5);

    // =========================================================================================
    // Port doubles
    // =========================================================================================

    struct TestStatus;

    impl StatusProvider for TestStatus {
        fn status(&self) -> ServerStatus {
            ServerStatus {
                version_name: "test".to_owned(),
                protocol: GameVersion::default().protocol(),
                max_players: 20,
                online_players: 0,
                sample: Vec::new(),
                description: TextComponent::text("test"),
                favicon: None,
                enforces_secure_chat: false,
                contact: None,
            }
        }
    }

    struct TestConfiguration {
        initial: Vec<Bytes>,
        known_packs: Vec<plank_protocol::packets::configuration::KnownPack>,
        registries: Vec<Bytes>,
        registries_with_data: Vec<Bytes>,
        resource_pack_push: Option<Bytes>,
        resource_pack_required: bool,
        finish: Bytes,
    }

    impl Default for TestConfiguration {
        fn default() -> Self {
            Self {
                initial: Vec::new(),
                known_packs: Vec::new(),
                registries: Vec::new(),
                registries_with_data: Vec::new(),
                resource_pack_push: None,
                resource_pack_required: false,
                finish: Bytes::from(
                    encode_packet(&cfg::FinishConfiguration).expect("encode finish"),
                ),
            }
        }
    }

    impl TestConfiguration {
        fn empty() -> Arc<Self> {
            Arc::new(Self::default())
        }
    }

    /// Runs the known packs exchange up to the server's `finish_configuration`, which the
    /// client may then answer.
    async fn await_finish_configuration(client: &mut TestClient) {
        client
            .send(&cfg::SelectKnownPacksResponse { packs: Vec::new() })
            .await;
        loop {
            let packet = client.read_packet().await;
            let (id, _) = split_packet_id(&packet).expect("configuration packet");
            if id == cfg::FinishConfiguration::ID {
                break;
            }
        }
    }

    impl ConfigurationSource for TestConfiguration {
        fn plan(&self) -> Arc<ConfigurationPlan> {
            Arc::new(ConfigurationPlan {
                initial: self.initial.clone(),
                known_packs: self.known_packs.clone(),
                alternate_offers: Vec::new(),
                registries: self.registries.clone(),
                registries_with_data: self.registries_with_data.clone(),
                resource_pack_push: self.resource_pack_push.clone(),
                resource_pack_required: self.resource_pack_required,
                finish: self.finish.clone(),
            })
        }
    }

    struct TestGame {
        close_after_packet: bool,
        packets: Mutex<Vec<plank_protocol::packets::play::Serverbound>>,
        kicks: Mutex<Vec<(u64, String)>>,
        sink: Mutex<Option<Box<dyn ClientSink>>>,
        join_latencies: Mutex<Vec<i32>>,
        duplicate_calls: Mutex<Vec<String>>,
        held_gate: Mutex<Option<flume::Sender<()>>>,
        hold_duplicates: std::sync::atomic::AtomicBool,
        /// The reasons of the connections reported as failed.
        lost: Mutex<Vec<String>>,
        /// Keeps the hold of every packet, as a game that does not drain its queue does.
        keep_holds: std::sync::atomic::AtomicBool,
        holds: Mutex<Vec<PacketHold>>,
    }

    impl TestGame {
        fn new(close_after_packet: bool) -> Arc<Self> {
            Arc::new(Self {
                close_after_packet,
                packets: Mutex::new(Vec::new()),
                kicks: Mutex::new(Vec::new()),
                sink: Mutex::new(None),
                join_latencies: Mutex::new(Vec::new()),
                duplicate_calls: Mutex::new(Vec::new()),
                held_gate: Mutex::new(None),
                hold_duplicates: std::sync::atomic::AtomicBool::new(false),
                lost: Mutex::new(Vec::new()),
                keep_holds: std::sync::atomic::AtomicBool::new(false),
                holds: Mutex::new(Vec::new()),
            })
        }

        fn join_latencies(&self) -> Vec<i32> {
            match self.join_latencies.lock() {
                Ok(latencies) => latencies.clone(),
                Err(poisoned) => poisoned.into_inner().clone(),
            }
        }

        /// Makes the next duplicate requests wait until [`Self::release_duplicates`].
        fn hold_duplicates(&self) {
            self.hold_duplicates
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }

        fn release_duplicates(&self) {
            let gate = self
                .held_gate
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take();
            if let Some(gate) = gate {
                let _ = gate.send(());
            }
        }

        fn duplicate_calls(&self) -> Vec<String> {
            match self.duplicate_calls.lock() {
                Ok(calls) => calls.clone(),
                Err(poisoned) => poisoned.into_inner().clone(),
            }
        }

        fn packets(&self) -> Vec<plank_protocol::packets::play::Serverbound> {
            match self.packets.lock() {
                Ok(packets) => packets.clone(),
                Err(poisoned) => poisoned.into_inner().clone(),
            }
        }

        fn kicks(&self) -> Vec<(u64, String)> {
            match self.kicks.lock() {
                Ok(kicks) => kicks.clone(),
                Err(poisoned) => poisoned.into_inner().clone(),
            }
        }
    }

    impl GameGateway for TestGame {
        fn join(&self, request: JoinRequest) {
            // Exercised by the play tests: both a clientbound packet and (optionally) the
            // writer's `Close` tail, which must leave through the connection cipher. The
            // sink is kept (not dropped with the request) so a later kick can still reach
            // the client, as the real game's sink does.
            match self.join_latencies.lock() {
                Ok(mut latencies) => latencies.push(request.latency_ms),
                Err(poisoned) => poisoned.into_inner().push(request.latency_ms),
            }
            let packet = Bytes::from(
                encode_packet(&plank_protocol::packets::play::KeepAlive { id: 77 })
                    .expect("encode play keep-alive"),
            );
            let _ = request.sink.send(Outbound::Packet(packet));
            if self.close_after_packet {
                let _ = request.sink.send(Outbound::Close);
            } else {
                let _ = request.sink.send(Outbound::Flush);
            }
            match self.sink.lock() {
                Ok(mut slot) => *slot = Some(request.sink),
                Err(poisoned) => *poisoned.into_inner() = Some(request.sink),
            }
        }

        fn packet(
            &self,
            _connection: u64,
            packet: plank_protocol::packets::play::Serverbound,
        ) -> Result<(), plank_protocol::packets::play::Serverbound> {
            match self.packets.lock() {
                Ok(mut packets) => packets.push(packet),
                Err(poisoned) => poisoned.into_inner().push(packet),
            }
            Ok(())
        }

        fn packet_held(
            &self,
            connection: u64,
            packet: play::Serverbound,
            hold: PacketHold,
        ) -> Result<(), (play::Serverbound, PacketHold)> {
            if self.keep_holds.load(std::sync::atomic::Ordering::SeqCst) {
                self.holds
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(hold);
            }
            self.packet(connection, packet)
                .map_err(|packet| (packet, Box::new(()) as PacketHold))
        }

        fn kick(&self, connection: u64, reason: TextComponent) {
            match self.kicks.lock() {
                Ok(mut kicks) => kicks.push((connection, reason.to_plain_string())),
                Err(poisoned) => poisoned
                    .into_inner()
                    .push((connection, reason.to_plain_string())),
            }
            if let Ok(slot) = self.sink.lock()
                && let Some(sink) = slot.as_ref()
            {
                if let Ok(packet) =
                    encode_packet(&plank_protocol::packets::play::Disconnect { reason })
                {
                    let _ = sink.send(Outbound::Packet(Bytes::from(packet)));
                }
                let _ = sink.send(Outbound::Close);
            }
        }

        fn leave(&self, _connection: u64) {}

        fn lost(&self, _connection: u64, reason: String) {
            self.lost
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(reason);
        }

        fn disconnect_duplicates(&self, profile: &GameProfile, gate: flume::Sender<()>) {
            self.duplicate_calls
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(profile.name.clone());
            if self
                .hold_duplicates
                .load(std::sync::atomic::Ordering::SeqCst)
            {
                *self
                    .held_gate
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(gate);
            } else {
                let _ = gate.send(());
            }
        }
    }

    struct TestLogin {
        online: bool,
        proxy_online: bool,
        attempts: Mutex<Vec<(String, SocketAddr, Option<GameProfile>)>>,
        reject: bool,
    }

    impl TestLogin {
        fn new(online: bool, proxy_online: bool) -> Arc<Self> {
            Arc::new(Self {
                online,
                proxy_online,
                attempts: Mutex::new(Vec::new()),
                reject: false,
            })
        }

        fn attempts(&self) -> Vec<(String, SocketAddr, Option<GameProfile>)> {
            match self.attempts.lock() {
                Ok(attempts) => attempts.clone(),
                Err(poisoned) => poisoned.into_inner().clone(),
            }
        }
    }

    impl LoginGate for TestLogin {
        fn online_mode(&self) -> bool {
            self.online
        }

        fn proxy_online_mode(&self) -> bool {
            self.proxy_online
        }

        fn login(&self, attempt: LoginAttempt<'_>) -> LoginDecision {
            let profile = attempt
                .profile
                .clone()
                .unwrap_or_else(|| GameProfile::offline(attempt.name));
            match self.attempts.lock() {
                Ok(mut attempts) => attempts.push((
                    attempt.name.to_owned(),
                    attempt.address,
                    attempt.profile.clone(),
                )),
                Err(poisoned) => poisoned.into_inner().push((
                    attempt.name.to_owned(),
                    attempt.address,
                    attempt.profile.clone(),
                )),
            }
            if self.reject {
                return LoginDecision::Reject(TextComponent::text("Banned for\ngriefing"));
            }
            LoginDecision::Accept(profile)
        }
    }

    #[derive(Default)]
    struct AuthState {
        active: usize,
        max_active: usize,
        calls: usize,
        queries: Vec<SessionQuery>,
    }

    struct TestAuth {
        outcome: AuthOutcome,
        delay: Duration,
        state: Mutex<AuthState>,
    }

    impl TestAuth {
        fn new(outcome: AuthOutcome) -> Arc<Self> {
            Arc::new(Self {
                outcome,
                delay: Duration::ZERO,
                state: Mutex::new(AuthState::default()),
            })
        }

        fn slow(outcome: AuthOutcome, delay: Duration) -> Arc<Self> {
            Arc::new(Self {
                outcome,
                delay,
                state: Mutex::new(AuthState::default()),
            })
        }

        fn state(&self) -> std::sync::MutexGuard<'_, AuthState> {
            match self.state.lock() {
                Ok(state) => state,
                Err(poisoned) => poisoned.into_inner(),
            }
        }
    }

    impl Authenticator for TestAuth {
        fn has_joined(&self, query: &SessionQuery) -> AuthOutcome {
            {
                let mut state = self.state();
                state.active += 1;
                state.max_active = state.max_active.max(state.active);
                state.calls += 1;
            }
            std::thread::sleep(self.delay);
            {
                let mut state = self.state();
                state.active -= 1;
                state.queries.push(query.clone());
            }
            self.outcome.clone()
        }
    }

    #[derive(Default)]
    struct TestForwarding {
        velocity: Option<u8>,
        velocity_answer: Option<Result<ForwardedPlayer, ForwardingError>>,
        bungee: Option<Result<Option<ForwardedPlayer>, ForwardingError>>,
        calls: Mutex<Vec<String>>,
    }

    impl TestForwarding {
        fn velocity(answer: Result<ForwardedPlayer, ForwardingError>) -> Arc<Self> {
            Arc::new(Self {
                velocity: Some(4),
                velocity_answer: Some(answer),
                bungee: None,
                calls: Mutex::new(Vec::new()),
            })
        }

        fn bungee(answer: Result<Option<ForwardedPlayer>, ForwardingError>) -> Arc<Self> {
            Arc::new(Self {
                velocity: None,
                velocity_answer: None,
                bungee: Some(answer),
                calls: Mutex::new(Vec::new()),
            })
        }

        fn calls(&self) -> Vec<String> {
            match self.calls.lock() {
                Ok(calls) => calls.clone(),
                Err(poisoned) => poisoned.into_inner().clone(),
            }
        }

        fn record(&self, call: String) {
            match self.calls.lock() {
                Ok(mut calls) => calls.push(call),
                Err(poisoned) => poisoned.into_inner().push(call),
            }
        }
    }

    impl ProxyForwarding for TestForwarding {
        fn velocity_request(&self) -> Option<u8> {
            self.velocity
        }

        fn bungee_forwarding(&self) -> bool {
            self.bungee.is_some()
        }

        fn velocity_answer(
            &self,
            payload: Option<&[u8]>,
        ) -> Result<ForwardedPlayer, ForwardingError> {
            self.record(format!(
                "velocity:{}:{}",
                payload.is_some(),
                payload.map_or(0, <[u8]>::len)
            ));
            match &self.velocity_answer {
                Some(answer) => answer.clone(),
                None => Err(ForwardingError::Required),
            }
        }

        fn bungee_host(&self, host: &str) -> Result<Option<ForwardedPlayer>, ForwardingError> {
            self.record(format!("bungee:{}", host.split('\0').count()));
            match &self.bungee {
                Some(answer) => answer.clone(),
                None => Ok(None),
            }
        }
    }

    // =========================================================================================
    // Server and client harness
    // =========================================================================================

    struct TestServer {
        address: SocketAddr,
        stop: tokio::sync::oneshot::Sender<()>,
        game: Arc<TestGame>,
    }

    impl TestServer {
        async fn start(
            settings: NetSettings,
            login: Arc<TestLogin>,
            auth: Arc<TestAuth>,
            forwarding: Arc<TestForwarding>,
        ) -> Self {
            Self::start_with(
                settings,
                login,
                auth,
                forwarding,
                TestConfiguration::empty(),
                TestGame::new(false),
            )
            .await
        }

        async fn start_with(
            settings: NetSettings,
            login: Arc<TestLogin>,
            auth: Arc<TestAuth>,
            forwarding: Arc<TestForwarding>,
            configuration: Arc<dyn ConfigurationSource>,
            game: Arc<TestGame>,
        ) -> Self {
            let server = NetServer::bind(
                settings,
                NetPorts {
                    status: Arc::new(TestStatus),
                    login,
                    configuration,
                    game: Arc::clone(&game) as Arc<dyn GameGateway>,
                    authenticator: auth,
                    forwarding,
                },
            )
            .await
            .expect("bind");
            let address = server.local_addr().expect("local address");
            let (stop, stopped) = tokio::sync::oneshot::channel();
            tokio::spawn(server.run(async {
                let _ = stopped.await;
            }));
            Self {
                address,
                stop,
                game,
            }
        }

        fn packets(&self) -> Vec<plank_protocol::packets::play::Serverbound> {
            self.game.packets()
        }

        fn kicks(&self) -> Vec<(u64, String)> {
            self.game.kicks()
        }

        fn stop(self) {
            let _ = self.stop.send(());
        }
    }

    fn settings(timeout: Duration) -> NetSettings {
        NetSettings {
            bind: SocketAddr::from(([127, 0, 0, 1], 0)),
            compression_threshold: None,
            prevent_proxy_connections: false,
            accepts_transfers: false,
            proxy_protocol: false,
            login_timeout: timeout,
            connection_throttle: Duration::ZERO,
            max_connections: crate::DEFAULT_MAX_CONNECTIONS,
            max_connections_per_ip: crate::DEFAULT_MAX_CONNECTIONS_PER_IP,
            max_pending_connections: crate::DEFAULT_MAX_PENDING_CONNECTIONS,
            max_pending_connections_per_ip: crate::DEFAULT_MAX_PENDING_CONNECTIONS_PER_IP,
            game_version: plank_data::game_version::GameVersion::default(),
            allowed_connection_ids: String::new(),
            log_ips: true,
            enable_status: true,
        }
    }

    #[tokio::test]
    async fn status_intent_is_ignored_when_enable_status_is_off() {
        let mut muted = settings(TIMEOUT);
        muted.enable_status = false;
        let server = TestServer::start(
            muted,
            TestLogin::new(false, false),
            TestAuth::new(AuthOutcome::Unavailable),
            Arc::new(TestForwarding::default()),
        )
        .await;
        let mut client = TestClient::connect(server.address).await;
        client
            .send(&plank_protocol::packets::handshake::Intention {
                protocol_version: VarInt(GameVersion::default().protocol()),
                host: BoundedString::from("localhost"),
                port: 25565,
                intent: Intent::Status,
            })
            .await;
        client
            .send(&plank_protocol::packets::status::StatusRequest)
            .await;
        client.expect_eof().await;
        server.stop();
    }

    fn settings_26_4(timeout: Duration) -> NetSettings {
        NetSettings {
            game_version: GameVersion::V26_4,
            ..settings(timeout)
        }
    }

    struct TestClient {
        stream: TcpStream,
        decoder: FrameDecoder,
        encoder: FrameEncoder,
        cipher: Option<Cfb8>,
    }

    impl TestClient {
        async fn connect(address: SocketAddr) -> Self {
            let stream = TcpStream::connect(address).await.expect("connect");
            Self {
                stream,
                decoder: FrameDecoder::new(),
                encoder: FrameEncoder::new(),
                cipher: None,
            }
        }

        async fn begin(address: SocketAddr, intent: Intent, host: &str, name: &str) -> Self {
            Self::begin_version(address, intent, host, name, GameVersion::default()).await
        }

        async fn begin_version(
            address: SocketAddr,
            intent: Intent,
            host: &str,
            name: &str,
            version: GameVersion,
        ) -> Self {
            let mut client = Self::connect(address).await;
            client
                .send(&Intention {
                    protocol_version: VarInt(version.protocol()),
                    host: BoundedString::from(host),
                    port: 25565,
                    intent,
                })
                .await;
            client
                .send(&login::Hello {
                    name: BoundedString::from(name),
                    profile_id: Uuid::nil(),
                })
                .await;
            client
        }

        async fn send_v26_4(&mut self, packet: &v26_4::Serverbound) {
            self.send_packet(&packet.encode_packet().expect("encode 26.4 packet"))
                .await;
        }

        async fn read_login_26_4(&mut self) -> v26_4::Clientbound {
            let packet = self.read_packet().await;
            let (id, body) = split_packet_id(&packet).expect("split login packet");
            v26_4::Clientbound::decode(id, body).expect("decode 26.4 login packet")
        }

        fn enable_session_keys(&mut self, keys: &SessionKeys) {
            self.cipher = Some(keys.connection_cipher(Side::Client));
        }

        fn enable_compression(&mut self, threshold: usize) {
            self.decoder.set_compression(Some(threshold));
            self.encoder.set_compression(Some(threshold));
        }

        async fn send<P: Packet + Encode>(&mut self, packet: &P) {
            self.send_packet(&encode_packet(packet).expect("encode"))
                .await;
        }

        async fn send_packet(&mut self, packet: &[u8]) {
            let mut frame = Vec::new();
            self.encoder.encode(packet, &mut frame).expect("frame");
            if let Some(cipher) = &mut self.cipher {
                cipher.encrypt(&mut frame);
            }
            self.write(&frame).await;
        }

        async fn write(&mut self, bytes: &[u8]) {
            self.stream.write_all(bytes).await.expect("write");
            self.stream.flush().await.expect("flush");
        }

        fn enable_cipher(&mut self, secret: &[u8; 16]) {
            self.cipher = Some(Cfb8::new(secret));
        }

        async fn read_packet(&mut self) -> Vec<u8> {
            self.read_packet_within(TIMEOUT).await
        }

        async fn read_packet_within(&mut self, timeout: Duration) -> Vec<u8> {
            loop {
                if let Some(packet) = self.decoder.next_packet().expect("decode frame") {
                    return packet;
                }
                let mut buffer = [0u8; 8192];
                let read = tokio::time::timeout(timeout, self.stream.read(&mut buffer))
                    .await
                    .expect("read timed out")
                    .expect("read");
                assert!(read > 0, "server closed the connection");
                let chunk = &mut buffer[..read];
                if let Some(cipher) = &mut self.cipher {
                    cipher.decrypt(chunk);
                }
                self.decoder.queue(chunk);
            }
        }

        async fn read_login(&mut self) -> login::Clientbound {
            login::Clientbound::decode_packet(&self.read_packet().await).expect("login packet")
        }

        async fn expect_disconnect(&mut self) -> String {
            match self.read_login().await {
                login::Clientbound::LoginDisconnect(disconnect) => {
                    disconnect.reason.0.to_plain_string()
                }
                other => panic!("expected a disconnect, got {other:?}"),
            }
        }

        async fn expect_disconnect_containing(&mut self, needle: &str) -> String {
            let packet = self.read_packet().await;
            let text = String::from_utf8_lossy(&packet).into_owned();
            assert!(
                text.contains(needle),
                "disconnect does not contain {needle:?}: {text}"
            );
            text
        }

        async fn expect_eof(&mut self) {
            assert!(
                self.decoder.next_packet().expect("decode frame").is_none(),
                "unexpected buffered packet"
            );
            let mut buffer = [0u8; 64];
            let read = tokio::time::timeout(TIMEOUT, self.stream.read(&mut buffer))
                .await
                .expect("waiting for EOF timed out")
                .expect("read");
            assert_eq!(read, 0, "expected the server to close the connection");
        }
    }

    fn encryption_request(packet: login::Clientbound) -> login::EncryptionRequest {
        match packet {
            login::Clientbound::EncryptionRequest(request) => request,
            other => panic!("expected an encryption request, got {other:?}"),
        }
    }

    /// Encrypts `secret` and `challenge` with the request's public key and sends `key`.
    async fn answer_key(
        client: &mut TestClient,
        request: &login::EncryptionRequest,
        secret: &[u8],
        challenge: &[u8],
    ) {
        let public =
            RsaPublicKey::from_public_key_der(&request.public_key.0).expect("server public key");
        let key = public
            .encrypt(&mut OsRng, Pkcs1v15Encrypt, secret)
            .expect("encrypt secret");
        let challenge = public
            .encrypt(&mut OsRng, Pkcs1v15Encrypt, challenge)
            .expect("encrypt challenge");
        client
            .send(&login::Key {
                key_bytes: ByteArray(key),
                encrypted_challenge: ByteArray(challenge),
            })
            .await;
    }

    /// Runs the encrypted half of a login after the encryption request was received.
    async fn complete_online_login(
        client: &mut TestClient,
        request: login::EncryptionRequest,
        secret: [u8; 16],
    ) -> login::LoginFinished {
        answer_key(client, &request, &secret, &request.challenge.0).await;
        client.enable_cipher(&secret);
        match client.read_login().await {
            login::Clientbound::LoginFinished(finished) => finished,
            other => panic!("expected login_finished, got {other:?}"),
        }
    }

    fn authenticated_profile(id: u128) -> AuthOutcome {
        AuthOutcome::Profile(AuthenticatedProfile {
            id: Uuid::from_u128(id),
            name: None,
            properties: vec![ProfileProperty {
                name: "textures".to_owned(),
                value: "dGV4dHVyZXM=".to_owned(),
                signature: Some("c2ln".to_owned()),
            }],
        })
    }

    fn forwarded(address: &str, uuid: u128, name: &str) -> ForwardedPlayer {
        ForwardedPlayer {
            address: address.parse().expect("forwarded address"),
            uuid: Uuid::from_u128(uuid),
            name: Some(name.to_owned()),
            properties: vec![ProfileProperty {
                name: "textures".to_owned(),
                value: "Zndk".to_owned(),
                signature: None,
            }],
        }
    }

    // =========================================================================================
    // Pure helpers
    // =========================================================================================

    #[test]
    fn reasonable_names_follow_papers_pattern() {
        for name in ["Alex", "a", "a_b.c", &"a".repeat(16), "Player_123"] {
            assert!(is_reasonable_player_name(name), "{name}");
        }
        for name in ["", "a-b", "a b", "a!", "ñandu", &"a".repeat(17), "\u{0}"] {
            assert!(!is_reasonable_player_name(name), "{name:?}");
        }
    }

    #[test]
    fn the_challenge_comparison_rejects_different_bytes_and_lengths() {
        assert!(challenge_matches(&[1, 2, 3, 4], &[1, 2, 3, 4]));
        assert!(!challenge_matches(&[1, 2, 3, 4], &[1, 2, 3, 5]));
        assert!(!challenge_matches(&[1, 2, 3, 4], &[1, 2, 3]));
        assert!(!challenge_matches(&[], &[]));
    }

    #[test]
    fn kick_texts_match_the_kick_table() {
        let cases = [
            (
                unverified_username(),
                "multiplayer.disconnect.unverified_username",
            ),
            (
                authservers_down(),
                "multiplayer.disconnect.authservers_down",
            ),
            (slow_login(), "multiplayer.disconnect.slow_login"),
            (
                transfers_disabled(),
                "multiplayer.disconnect.transfers_disabled",
            ),
            (
                unexpected_query_response(),
                "multiplayer.disconnect.unexpected_query_response",
            ),
        ];
        for (text, key) in cases {
            assert_eq!(text.to_plain_string(), key);
        }
        assert_eq!(
            TextComponent::text(VELOCITY_REQUIRED).to_plain_string(),
            VELOCITY_REQUIRED
        );
        assert_eq!(
            TextComponent::text(VELOCITY_BAD_SIGNATURE).to_plain_string(),
            VELOCITY_BAD_SIGNATURE
        );
        assert_eq!(
            TextComponent::text(BUNGEE_REQUIRED).to_plain_string(),
            BUNGEE_REQUIRED
        );
        assert_eq!(
            TextComponent::text(BUNGEE_UNKNOWN_DATA).to_plain_string(),
            BUNGEE_UNKNOWN_DATA
        );
        assert_eq!(
            internal_exception("boom").to_plain_string(),
            "disconnect.genericReason"
        );
        assert_eq!(
            velocity_error(&ForwardingError::Required).to_plain_string(),
            VELOCITY_REQUIRED
        );
        assert_eq!(
            velocity_error(&ForwardingError::BadSignature).to_plain_string(),
            VELOCITY_BAD_SIGNATURE
        );
        assert_eq!(
            bungee_error(&ForwardingError::NotConfigured).to_plain_string(),
            BUNGEE_UNKNOWN_DATA
        );
        assert_eq!(
            bungee_error(&ForwardingError::Required).to_plain_string(),
            BUNGEE_REQUIRED
        );
    }

    // =========================================================================================
    // Loopback login tests
    // =========================================================================================

    #[tokio::test]
    async fn offline_login_without_forwarding_is_direct() {
        let login = TestLogin::new(false, false);
        let auth = TestAuth::new(AuthOutcome::Unavailable);
        let forwarding = Arc::new(TestForwarding::default());
        let server = TestServer::start(
            settings(TIMEOUT),
            Arc::clone(&login),
            Arc::clone(&auth),
            Arc::clone(&forwarding),
        )
        .await;

        let mut client =
            TestClient::begin(server.address, Intent::Login, "localhost", "Alex").await;
        let login::Clientbound::LoginFinished(finished) = client.read_login().await else {
            panic!("expected login_finished");
        };
        assert_eq!(finished.profile, GameProfile::offline("Alex"));
        assert!(!finished.session_id.is_nil());

        let attempts = login.attempts();
        assert_eq!(attempts.len(), 1);
        assert_eq!(attempts[0].0, "Alex");
        assert_eq!(attempts[0].2, None);
        assert_eq!(auth.state().calls, 0, "offline login must not call Mojang");
        assert_eq!(
            forwarding.calls(),
            ["bungee:1".to_owned()],
            "a direct host asks only the bungee parser"
        );
        server.stop();
    }

    #[tokio::test]
    async fn online_login_encrypts_and_authenticates_the_session() {
        let login = TestLogin::new(true, false);
        let auth = TestAuth::new(authenticated_profile(1_000));
        let forwarding = Arc::new(TestForwarding::default());
        let server = TestServer::start(
            settings(TIMEOUT),
            Arc::clone(&login),
            Arc::clone(&auth),
            Arc::clone(&forwarding),
        )
        .await;

        let mut client =
            TestClient::begin(server.address, Intent::Login, "localhost", "Alex").await;
        let request = encryption_request(client.read_login().await);
        assert!(request.should_authenticate);
        assert_eq!(request.server_id.0, "");
        assert_eq!(request.challenge.0.len(), 4);
        assert_eq!(request.public_key.0.len(), 162, "RSA-1024 SPKI");

        let secret = crypto::random_bytes::<16>().expect("random secret");
        let expected_hash = crypto::server_hash("", &secret, &request.public_key.0);
        let finished = complete_online_login(&mut client, request, secret).await;
        assert_eq!(finished.profile.id, Uuid::from_u128(1_000));
        assert_eq!(finished.profile.name, "Alex");
        assert_eq!(finished.profile.properties[0].name, "textures");

        let state = auth.state();
        assert_eq!(state.calls, 1);
        assert_eq!(state.queries.len(), 1);
        assert_eq!(state.queries[0].username, "Alex");
        assert_eq!(state.queries[0].server_hash, expected_hash);
        assert_eq!(
            state.queries[0].ip, None,
            "prevent-proxy-connections is off"
        );

        let attempts = login.attempts();
        assert_eq!(attempts.len(), 1);
        assert_eq!(
            attempts[0].2.as_ref().map(|profile| profile.id),
            Some(Uuid::from_u128(1_000))
        );
        assert!(forwarding.calls().is_empty());
        server.stop();
    }

    #[tokio::test]
    async fn prevent_proxy_connections_sends_the_client_ip() {
        let auth = TestAuth::new(authenticated_profile(1_000));
        let mut net = settings(TIMEOUT);
        net.prevent_proxy_connections = true;
        let server = TestServer::start(
            net,
            TestLogin::new(true, false),
            Arc::clone(&auth),
            Arc::new(TestForwarding::default()),
        )
        .await;

        let mut client =
            TestClient::begin(server.address, Intent::Login, "localhost", "Alex").await;
        let request = encryption_request(client.read_login().await);
        let secret = crypto::random_bytes::<16>().expect("random secret");
        let _ = complete_online_login(&mut client, request, secret).await;

        assert_eq!(
            auth.state().queries[0].ip,
            Some("127.0.0.1".parse().expect("IPv4 literal"))
        );
        server.stop();
    }

    #[tokio::test]
    async fn a_wrong_challenge_is_a_plaintext_internal_exception() {
        let auth = TestAuth::new(authenticated_profile(1_000));
        let server = TestServer::start(
            settings(TIMEOUT),
            TestLogin::new(true, false),
            Arc::clone(&auth),
            Arc::new(TestForwarding::default()),
        )
        .await;

        let mut client =
            TestClient::begin(server.address, Intent::Login, "localhost", "Alex").await;
        let request = encryption_request(client.read_login().await);
        let secret = [7u8; 16];
        // Same length, different bytes: the comparison is the only thing that can reject this.
        answer_key(&mut client, &request, &secret, &[9, 9, 9, 9]).await;

        client
            .expect_disconnect_containing("Internal Exception: Protocol error")
            .await;
        assert_eq!(auth.state().calls, 0, "the challenge is checked first");
        server.stop();
    }

    #[tokio::test]
    async fn a_secret_that_is_not_sixteen_bytes_is_rejected() {
        let auth = TestAuth::new(authenticated_profile(1_000));
        let server = TestServer::start(
            settings(TIMEOUT),
            TestLogin::new(true, false),
            Arc::clone(&auth),
            Arc::new(TestForwarding::default()),
        )
        .await;

        let mut client =
            TestClient::begin(server.address, Intent::Login, "localhost", "Alex").await;
        let request = encryption_request(client.read_login().await);
        let short = [1u8; 15];
        answer_key(&mut client, &request, &short, &request.challenge.0).await;

        client
            .expect_disconnect_containing("Internal Exception: Protocol error")
            .await;
        assert_eq!(auth.state().calls, 0);
        server.stop();
    }

    #[tokio::test]
    async fn a_key_that_does_not_decrypt_is_rejected() {
        let auth = TestAuth::new(authenticated_profile(1_000));
        let server = TestServer::start(
            settings(TIMEOUT),
            TestLogin::new(true, false),
            Arc::clone(&auth),
            Arc::new(TestForwarding::default()),
        )
        .await;

        let mut client =
            TestClient::begin(server.address, Intent::Login, "localhost", "Alex").await;
        let _request = encryption_request(client.read_login().await);
        client
            .send(&login::Key {
                key_bytes: ByteArray(vec![0x41; 128]),
                encrypted_challenge: ByteArray(vec![0x41; 128]),
            })
            .await;

        client
            .expect_disconnect_containing("Internal Exception: Protocol error")
            .await;
        assert_eq!(auth.state().calls, 0);
        server.stop();
    }

    /// Sends one `key` packet that fails a specific stage and returns the raw plaintext
    /// disconnect (no cipher is installed for any key/challenge failure).
    async fn key_failure_packet(address: SocketAddr, case: &str) -> Vec<u8> {
        let mut client = TestClient::begin(address, Intent::Login, "localhost", "Alex").await;
        let request = encryption_request(client.read_login().await);
        let public =
            RsaPublicKey::from_public_key_der(&request.public_key.0).expect("server public key");
        let encrypt = |bytes: &[u8]| {
            public
                .encrypt(&mut OsRng, Pkcs1v15Encrypt, bytes)
                .expect("RSA encrypt")
        };
        let secret = [7u8; 16];
        let valid_secret = encrypt(&secret);
        let valid_challenge = encrypt(&request.challenge.0);
        let (key_bytes, encrypted_challenge) = match case {
            "invalid key padding" => (vec![0xAB; 128], valid_challenge),
            "short decrypted secret" => (encrypt(&[7u8; 15]), valid_challenge),
            "short encrypted challenge" => (valid_secret, vec![0xCD; 127]),
            "wrong challenge" => (valid_secret, encrypt(&[9, 9, 9, 9])),
            "empty encrypted secret" => (Vec::new(), valid_challenge),
            "invalid challenge padding" => (valid_secret, vec![0xEE; 128]),
            other => panic!("unknown key failure case {other}"),
        };
        client
            .send(&login::Key {
                key_bytes: ByteArray(key_bytes),
                encrypted_challenge: ByteArray(encrypted_challenge),
            })
            .await;
        client.read_packet().await
    }

    #[tokio::test]
    async fn all_key_exchange_failures_are_one_protocol_error_packet() {
        let auth = TestAuth::new(authenticated_profile(1_000));
        let server = TestServer::start(
            settings(TIMEOUT),
            TestLogin::new(true, false),
            Arc::clone(&auth),
            Arc::new(TestForwarding::default()),
        )
        .await;

        let cases = [
            "invalid key padding",
            "short decrypted secret",
            "short encrypted challenge",
            "wrong challenge",
            "empty encrypted secret",
            "invalid challenge padding",
        ];
        let mut packets = Vec::new();
        for case in cases {
            packets.push(key_failure_packet(server.address, case).await);
        }

        for (case, packet) in cases.iter().zip(&packets) {
            assert_eq!(
                packet, &packets[0],
                "case {case} produced a distinguishable key/challenge disconnect"
            );
            let text = String::from_utf8_lossy(packet);
            assert!(
                text.contains("Internal Exception: Protocol error"),
                "case {case} did not use the uniform reason: {text}"
            );
            for leak in ["invalid key", "invalid secret length", "challenge mismatch"] {
                assert!(
                    !text.contains(leak),
                    "case {case} leaked the failure stage {leak:?}: {text}"
                );
            }
        }
        assert_eq!(auth.state().calls, 0, "no failure may reach the auth call");
        server.stop();
    }

    #[tokio::test]
    async fn key_and_login_acknowledged_pipelined_are_decrypted_from_the_buffer() {
        let auth = TestAuth::new(authenticated_profile(1_000));
        let keep_alive = Bytes::from(
            encode_packet(&plank_protocol::packets::configuration::KeepAlive { id: 99 })
                .expect("encode keep-alive"),
        );
        let configuration = Arc::new(TestConfiguration {
            initial: vec![keep_alive],
            ..TestConfiguration::default()
        });
        let server = TestServer::start_with(
            settings(TIMEOUT),
            TestLogin::new(true, false),
            Arc::clone(&auth),
            Arc::new(TestForwarding::default()),
            configuration,
            TestGame::new(false),
        )
        .await;

        let mut client =
            TestClient::begin(server.address, Intent::Login, "localhost", "Alex").await;
        let request = encryption_request(client.read_login().await);
        let secret = crypto::random_bytes::<16>().expect("random secret");
        let public = RsaPublicKey::from_public_key_der(&request.public_key.0).expect("public key");
        let encrypted_secret = public
            .encrypt(&mut OsRng, Pkcs1v15Encrypt, &secret)
            .expect("encrypt secret");
        let encrypted_challenge = public
            .encrypt(&mut OsRng, Pkcs1v15Encrypt, &request.challenge.0)
            .expect("encrypt challenge");

        let mut wire = Vec::new();
        let encoder = FrameEncoder::new();
        encoder
            .encode(
                &encode_packet(&login::Key {
                    key_bytes: ByteArray(encrypted_secret),
                    encrypted_challenge: ByteArray(encrypted_challenge),
                })
                .expect("encode key"),
                &mut wire,
            )
            .expect("frame key");
        let mut last_frame = Vec::new();
        encoder
            .encode(
                &encode_packet(&login::LoginAcknowledged).expect("encode acknowledged"),
                &mut last_frame,
            )
            .expect("frame acknowledged");
        let mut cipher = Cfb8::new(&secret);
        cipher.encrypt(&mut last_frame);
        wire.extend(last_frame);
        client.write(&wire).await;
        client.cipher = Some(cipher);

        let login::Clientbound::LoginFinished(finished) = client.read_login().await else {
            panic!("expected login_finished");
        };
        assert_eq!(finished.profile.id, Uuid::from_u128(1_000));

        // The buffered `login_acknowledged` was consumed and configuration started.
        let packet = client.read_packet().await;
        let (id, body) = plank_protocol::frame::split_packet_id(&packet).expect("packet id");
        assert_eq!(id, plank_protocol::packets::configuration::KeepAlive::ID);
        let keep_alive: plank_protocol::packets::configuration::KeepAlive =
            plank_protocol::decode_exact(body).expect("keep-alive");
        assert_eq!(keep_alive.id, 99);
        server.stop();
    }

    #[tokio::test]
    async fn unverified_and_unavailable_map_to_their_kicks() {
        for (outcome, key) in [
            (
                AuthOutcome::Unverified,
                "multiplayer.disconnect.unverified_username",
            ),
            (
                AuthOutcome::Unavailable,
                "multiplayer.disconnect.authservers_down",
            ),
        ] {
            let auth = TestAuth::new(outcome);
            let server = TestServer::start(
                settings(TIMEOUT),
                TestLogin::new(true, false),
                Arc::clone(&auth),
                Arc::new(TestForwarding::default()),
            )
            .await;

            let mut client =
                TestClient::begin(server.address, Intent::Login, "localhost", "Alex").await;
            let request = encryption_request(client.read_login().await);
            let secret = crypto::random_bytes::<16>().expect("random secret");
            answer_key(&mut client, &request, &secret, &request.challenge.0).await;
            client.enable_cipher(&secret);
            assert_eq!(client.expect_disconnect().await, key);
            server.stop();
        }
    }

    #[tokio::test]
    async fn an_auth_call_past_the_deadline_is_a_slow_login_and_keeps_its_slot() {
        let auth = TestAuth::slow(AuthOutcome::Unavailable, Duration::from_millis(400));
        let server = TestServer::start(
            settings(Duration::from_millis(120)),
            TestLogin::new(true, false),
            Arc::clone(&auth),
            Arc::new(TestForwarding::default()),
        )
        .await;

        let mut client =
            TestClient::begin(server.address, Intent::Login, "localhost", "Alex").await;
        let request = encryption_request(client.read_login().await);
        let secret = crypto::random_bytes::<16>().expect("random secret");
        answer_key(&mut client, &request, &secret, &request.challenge.0).await;
        client.enable_cipher(&secret);

        assert_eq!(
            client.expect_disconnect().await,
            "multiplayer.disconnect.slow_login"
        );
        assert_eq!(
            auth.state().active,
            1,
            "the permit is held inside the blocking closure after the kick"
        );
        tokio::time::sleep(Duration::from_millis(350)).await;
        assert_eq!(auth.state().active, 0);
        server.stop();
    }

    #[tokio::test]
    async fn the_auth_semaphore_bounds_concurrency_and_holds_permits_on_timeout() {
        let auth = TestAuth::slow(authenticated_profile(1_000), Duration::from_millis(1_500));
        let server = TestServer::start(
            settings(Duration::from_millis(600)),
            TestLogin::new(true, false),
            Arc::clone(&auth),
            Arc::new(TestForwarding::default()),
        )
        .await;

        let mut tasks = Vec::new();
        for _ in 0..33 {
            let address = server.address;
            tasks.push(tokio::spawn(async move {
                let mut client =
                    TestClient::begin(address, Intent::Login, "localhost", "Alex").await;
                let request = encryption_request(client.read_login().await);
                let secret = crypto::random_bytes::<16>().expect("random secret");
                answer_key(&mut client, &request, &secret, &request.challenge.0).await;
                client.enable_cipher(&secret);
                client.expect_disconnect().await
            }));
        }
        for task in tasks {
            assert_eq!(
                task.await.expect("client task"),
                "multiplayer.disconnect.slow_login"
            );
        }

        let state = auth.state();
        assert!(
            state.max_active <= crate::AUTH_PERMITS,
            "{} concurrent auth calls exceeded the {} permits",
            state.max_active,
            crate::AUTH_PERMITS
        );
        assert!(
            state.max_active >= 30,
            "only {} auth calls overlapped; the semaphore test is not exercising the limit",
            state.max_active
        );
        assert!(
            state.active > 0,
            "kicked logins released their permits before the blocking calls returned"
        );
        server.stop();
    }

    #[tokio::test]
    async fn a_velocity_answer_supplies_the_profile() {
        let auth = TestAuth::new(authenticated_profile(1_000));
        let forwarding = TestForwarding::velocity(Ok(forwarded("203.0.113.7", 42, "Proxied")));
        let login = TestLogin::new(false, true);
        let server = TestServer::start(
            settings(TIMEOUT),
            Arc::clone(&login),
            Arc::clone(&auth),
            Arc::clone(&forwarding),
        )
        .await;

        let mut client =
            TestClient::begin(server.address, Intent::Login, "localhost", "HelloName").await;
        let query = match client.read_login().await {
            login::Clientbound::CustomQuery(query) => query,
            other => panic!("expected a custom query, got {other:?}"),
        };
        assert_eq!(query.channel.as_str(), "velocity:player_info");
        assert_eq!(query.payload.0, [4]);
        client
            .send(&login::CustomQueryAnswer {
                transaction_id: query.transaction_id,
                payload: Some(BoundedRawBytes(b"forwarded".to_vec())),
            })
            .await;

        let login::Clientbound::LoginFinished(finished) = client.read_login().await else {
            panic!("expected login_finished");
        };
        assert_eq!(finished.profile.id, Uuid::from_u128(42));
        assert_eq!(finished.profile.name, "Proxied");
        assert_eq!(finished.profile.properties[0].value, "Zndk");
        assert_eq!(auth.state().calls, 0);
        assert_eq!(login.attempts()[0].0, "Proxied");
        assert_eq!(
            login.attempts()[0].2.as_ref().map(|profile| profile.id),
            Some(Uuid::from_u128(42))
        );
        assert_eq!(
            forwarding.calls(),
            ["bungee:1".to_owned(), "velocity:true:9".to_owned()],
            "the adapter receives only the payload"
        );
        server.stop();
    }

    #[tokio::test]
    async fn a_wrong_velocity_transaction_id_is_rejected_in_net() {
        let forwarding = TestForwarding::velocity(Ok(forwarded("203.0.113.7", 42, "Proxied")));
        let server = TestServer::start(
            settings(TIMEOUT),
            TestLogin::new(false, true),
            TestAuth::new(authenticated_profile(1_000)),
            Arc::clone(&forwarding),
        )
        .await;

        let mut client =
            TestClient::begin(server.address, Intent::Login, "localhost", "Alex").await;
        let query = match client.read_login().await {
            login::Clientbound::CustomQuery(query) => query,
            other => panic!("expected a custom query, got {other:?}"),
        };
        client
            .send(&login::CustomQueryAnswer {
                transaction_id: VarInt(query.transaction_id.0 + 1),
                payload: Some(BoundedRawBytes(b"forwarded".to_vec())),
            })
            .await;

        assert_eq!(
            client.expect_disconnect().await,
            "multiplayer.disconnect.unexpected_query_response"
        );
        assert!(
            forwarding
                .calls()
                .iter()
                .all(|call| !call.starts_with("velocity:")),
            "an unexpected id must never reach the forwarding adapter"
        );
        server.stop();
    }

    #[tokio::test]
    async fn velocity_failures_map_to_papers_kicks() {
        let cases: [(Option<Vec<u8>>, ForwardingError, &str, bool); 3] = [
            (None, ForwardingError::Required, VELOCITY_REQUIRED, false),
            (
                Some(b"payload".to_vec()),
                ForwardingError::BadSignature,
                VELOCITY_BAD_SIGNATURE,
                false,
            ),
            (
                Some(b"payload".to_vec()),
                ForwardingError::UnsupportedVersion(5),
                "Internal Exception: Unsupported forwarding version 5",
                true,
            ),
        ];
        for (payload, error, expected, internal) in cases {
            let forwarding = TestForwarding::velocity(Err(error));
            let server = TestServer::start(
                settings(TIMEOUT),
                TestLogin::new(false, true),
                TestAuth::new(authenticated_profile(1_000)),
                Arc::clone(&forwarding),
            )
            .await;

            let mut client =
                TestClient::begin(server.address, Intent::Login, "localhost", "Alex").await;
            let query = match client.read_login().await {
                login::Clientbound::CustomQuery(query) => query,
                other => panic!("expected a custom query, got {other:?}"),
            };
            client
                .send(&login::CustomQueryAnswer {
                    transaction_id: query.transaction_id,
                    payload: payload.map(BoundedRawBytes),
                })
                .await;
            if internal {
                client.expect_disconnect_containing(expected).await;
            } else {
                assert_eq!(client.expect_disconnect().await, expected);
            }
            server.stop();
        }
    }

    #[tokio::test]
    async fn a_bungee_host_supplies_the_profile_and_keeps_the_hello_name() {
        let forwarded = forwarded("203.0.113.7", 42, "Ignored");
        let forwarded = ForwardedPlayer {
            name: None,
            ..forwarded
        };
        let forwarding = TestForwarding::bungee(Ok(Some(forwarded)));
        let server = TestServer::start(
            settings(TIMEOUT),
            TestLogin::new(false, true),
            TestAuth::new(authenticated_profile(1_000)),
            Arc::clone(&forwarding),
        )
        .await;

        let host = "localhost\u{0}203.0.113.7\u{0}000000000000000000000000000000002a\u{0}[]";
        let mut client = TestClient::begin(server.address, Intent::Login, host, "Alex").await;
        let login::Clientbound::LoginFinished(finished) = client.read_login().await else {
            panic!("expected login_finished");
        };
        assert_eq!(finished.profile.id, Uuid::from_u128(42));
        assert_eq!(finished.profile.name, "Alex");
        assert_eq!(forwarding.calls(), ["bungee:4".to_owned()]);
        server.stop();
    }

    #[tokio::test]
    async fn bungee_failures_map_to_papers_kicks() {
        for (error, expected) in [
            (ForwardingError::Required, BUNGEE_REQUIRED),
            (ForwardingError::NotConfigured, BUNGEE_UNKNOWN_DATA),
        ] {
            let forwarding = TestForwarding::bungee(Err(error));
            let server = TestServer::start(
                settings(TIMEOUT),
                TestLogin::new(false, true),
                TestAuth::new(authenticated_profile(1_000)),
                Arc::clone(&forwarding),
            )
            .await;

            let mut client =
                TestClient::begin(server.address, Intent::Login, "localhost", "Alex").await;
            assert_eq!(client.expect_disconnect().await, expected);
            server.stop();
        }
    }

    #[tokio::test]
    async fn proxy_online_mode_validates_the_hello_name() {
        let login = TestLogin::new(false, true);
        let auth = TestAuth::new(authenticated_profile(1_000));
        let forwarding = Arc::new(TestForwarding::default());
        let server = TestServer::start(
            settings(TIMEOUT),
            Arc::clone(&login),
            Arc::clone(&auth),
            Arc::clone(&forwarding),
        )
        .await;

        let mut invalid =
            TestClient::begin(server.address, Intent::Login, "localhost", "bad-name!").await;
        invalid
            .expect_disconnect_containing("Internal Exception: ")
            .await;
        assert_eq!(auth.state().calls, 0);
        assert!(login.attempts().is_empty());
        assert!(forwarding.calls().is_empty());

        // The same name is accepted when proxy online mode is off.
        let plain = TestLogin::new(false, false);
        let server = TestServer::start(
            settings(TIMEOUT),
            Arc::clone(&plain),
            TestAuth::new(AuthOutcome::Unavailable),
            Arc::new(TestForwarding::default()),
        )
        .await;
        let mut direct =
            TestClient::begin(server.address, Intent::Login, "localhost", "bad-name!").await;
        let login::Clientbound::LoginFinished(finished) = direct.read_login().await else {
            panic!("expected login_finished");
        };
        assert_eq!(finished.profile.name, "bad-name!");
        assert_eq!(plain.attempts().len(), 1);
        server.stop();
    }

    #[tokio::test]
    async fn transfers_follow_the_login_only_when_accepted() {
        let disabled = TestServer::start(
            settings(TIMEOUT),
            TestLogin::new(false, false),
            TestAuth::new(AuthOutcome::Unavailable),
            Arc::new(TestForwarding::default()),
        )
        .await;
        let mut refused =
            TestClient::begin(disabled.address, Intent::Transfer, "localhost", "Alex").await;
        assert_eq!(
            refused.expect_disconnect().await,
            "multiplayer.disconnect.transfers_disabled"
        );
        disabled.stop();

        let mut net = settings(TIMEOUT);
        net.accepts_transfers = true;
        let accepted = TestServer::start(
            net,
            TestLogin::new(false, false),
            TestAuth::new(AuthOutcome::Unavailable),
            Arc::new(TestForwarding::default()),
        )
        .await;
        let mut transferred =
            TestClient::begin(accepted.address, Intent::Transfer, "localhost", "Alex").await;
        let login::Clientbound::LoginFinished(finished) = transferred.read_login().await else {
            panic!("expected login_finished");
        };
        assert_eq!(finished.profile, GameProfile::offline("Alex"));
        accepted.stop();
    }

    /// A transfer to a server that does not accept transfers is refused with the
    /// transfers-disabled message even when the client's protocol version differs: the
    /// transfer check runs before the version check (and the throttle).
    #[tokio::test]
    async fn a_refused_transfer_reports_transfers_disabled_before_the_version_mismatch() {
        let server = TestServer::start(
            settings(TIMEOUT),
            TestLogin::new(false, false),
            TestAuth::new(AuthOutcome::Unavailable),
            Arc::new(TestForwarding::default()),
        )
        .await;
        let other = match GameVersion::default() {
            GameVersion::V26_3 => GameVersion::V26_4,
            GameVersion::V26_4 => GameVersion::V26_3,
        };
        let mut client =
            TestClient::begin_version(server.address, Intent::Transfer, "localhost", "Alex", other)
                .await;
        assert_eq!(
            client.expect_disconnect().await,
            "multiplayer.disconnect.transfers_disabled"
        );
        server.stop();
    }

    /// A login waits for the sessions it replaces to leave before it finishes
    /// (`WAITING_FOR_DUPE_DISCONNECT` in the references).
    #[tokio::test]
    async fn a_login_waits_for_replaced_sessions_before_finishing() {
        let game = TestGame::new(false);
        game.hold_duplicates();
        let server = TestServer::start_with(
            settings(TIMEOUT),
            TestLogin::new(false, false),
            TestAuth::new(AuthOutcome::Unavailable),
            Arc::new(TestForwarding::default()),
            Arc::new(TestConfiguration::default()),
            Arc::clone(&game),
        )
        .await;
        let mut client =
            TestClient::begin(server.address, Intent::Login, "localhost", "Alex").await;
        // The login asks the game to replace Alex's sessions, then waits for the answer.
        assert!(
            tokio::time::timeout(Duration::from_millis(200), client.read_login())
                .await
                .is_err(),
            "login finished before the replaced session left"
        );
        assert_eq!(game.duplicate_calls(), ["Alex"]);
        game.release_duplicates();
        let login::Clientbound::LoginFinished(finished) = client.read_login().await else {
            panic!("expected login_finished");
        };
        assert_eq!(finished.profile, GameProfile::offline("Alex"));
        server.stop();
    }

    #[tokio::test]
    async fn online_mode_ignores_forwarded_identity() {
        let forwarding = TestForwarding::velocity(Ok(forwarded("203.0.113.7", 42, "Proxied")));
        let auth = TestAuth::new(authenticated_profile(1_000));
        let server = TestServer::start(
            settings(TIMEOUT),
            TestLogin::new(true, false),
            Arc::clone(&auth),
            Arc::clone(&forwarding),
        )
        .await;

        let mut client =
            TestClient::begin(server.address, Intent::Login, "localhost", "Alex").await;
        let request = encryption_request(client.read_login().await);
        let secret = crypto::random_bytes::<16>().expect("random secret");
        let finished = complete_online_login(&mut client, request, secret).await;
        assert_eq!(finished.profile.id, Uuid::from_u128(1_000));
        assert!(forwarding.calls().is_empty());
        assert_eq!(auth.state().calls, 1);
        server.stop();
    }

    async fn enter_play(
        client: &mut TestClient,
        request: login::EncryptionRequest,
        secret: [u8; 16],
    ) -> login::LoginFinished {
        let finished = complete_online_login(client, request, secret).await;
        client.send(&login::LoginAcknowledged).await;
        await_finish_configuration(client).await;
        client.send(&cfg::FinishConfigurationAck).await;
        finished
    }

    #[tokio::test]
    async fn play_reader_and_writer_use_the_connection_cipher() {
        let game = TestGame::new(false);
        let server = TestServer::start_with(
            settings(TIMEOUT),
            TestLogin::new(true, false),
            TestAuth::new(authenticated_profile(1_000)),
            Arc::new(TestForwarding::default()),
            TestConfiguration::empty(),
            Arc::clone(&game),
        )
        .await;

        let mut client =
            TestClient::begin(server.address, Intent::Login, "localhost", "Alex").await;
        let request = encryption_request(client.read_login().await);
        let secret = crypto::random_bytes::<16>().expect("random secret");
        let _ = enter_play(&mut client, request, secret).await;

        // The game's clientbound keep-alive travels through the play writer's cipher.
        let packet = client.read_packet().await;
        let (id, body) = plank_protocol::frame::split_packet_id(&packet).expect("packet id");
        assert_eq!(
            id,
            plank_protocol::ids_26_3::play::clientbound::KEEP_ALIVE,
            "the session speaks 26.3"
        );
        let keep_alive: play::KeepAlive = plank_protocol::decode_exact(body).expect("keep-alive");
        assert_eq!(keep_alive.id, 77);

        // A serverbound play packet is decrypted by the play reader.
        client.send(&play::KeepAliveResponse { id: 77 }).await;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        loop {
            if server.packets().iter().any(
                |packet| matches!(packet, play::Serverbound::KeepAlive(reply) if reply.id == 77),
            ) {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the play reader never delivered the keep-alive response"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        server.stop();
    }

    #[tokio::test]
    async fn the_play_writer_encrypts_the_close_tail() {
        let server = TestServer::start_with(
            settings(TIMEOUT),
            TestLogin::new(true, false),
            TestAuth::new(authenticated_profile(1_000)),
            Arc::new(TestForwarding::default()),
            TestConfiguration::empty(),
            TestGame::new(true),
        )
        .await;

        let mut client =
            TestClient::begin(server.address, Intent::Login, "localhost", "Alex").await;
        let request = encryption_request(client.read_login().await);
        let secret = crypto::random_bytes::<16>().expect("random secret");
        let _ = enter_play(&mut client, request, secret).await;

        // `Close` must encrypt the buffered packet before shutting the socket down.
        let packet = client.read_packet().await;
        let (id, _body) = plank_protocol::frame::split_packet_id(&packet).expect("packet id");
        assert_eq!(
            id,
            plank_protocol::ids_26_3::play::clientbound::KEEP_ALIVE,
            "the session speaks 26.3"
        );
        client.expect_eof().await;
        server.stop();
    }

    /// Frames one play packet the way the client sends it (frame + cipher), appended to
    /// `wire`, without requiring the write to succeed: a server that has closed the
    /// connection may already refuse the tail of a flood.
    fn frame_play_packet(client: &mut TestClient, packet: &[u8], wire: &mut Vec<u8>) {
        let mut frame = Vec::new();
        client
            .encoder
            .encode(packet, &mut frame)
            .expect("frame play packet");
        if let Some(cipher) = &mut client.cipher {
            cipher.encrypt(&mut frame);
        }
        wire.extend_from_slice(&frame);
    }

    /// Polls until the recorded packet count stops changing (the reader has drained or
    /// stopped), at most `TIMEOUT`.
    async fn settled_packet_count(server: &TestServer) -> usize {
        let mut last = usize::MAX;
        let deadline = tokio::time::Instant::now() + TIMEOUT;
        loop {
            let count = server.packets().len();
            if count == last {
                return count;
            }
            last = count;
            assert!(
                tokio::time::Instant::now() < deadline,
                "the forwarded packet count never settled"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    #[tokio::test]
    async fn a_play_packet_flood_is_kicked_before_it_reaches_the_game() {
        let server = TestServer::start_with(
            settings(TIMEOUT),
            TestLogin::new(true, false),
            TestAuth::new(authenticated_profile(1_000)),
            Arc::new(TestForwarding::default()),
            TestConfiguration::empty(),
            TestGame::new(false),
        )
        .await;

        let mut client =
            TestClient::begin(server.address, Intent::Login, "localhost", "Alex").await;
        let request = encryption_request(client.read_login().await);
        let secret = crypto::random_bytes::<16>().expect("random secret");
        let _ = enter_play(&mut client, request, secret).await;
        let _ = client.read_packet().await;

        // Well over Paper's rate limit (500 packets per second over a sliding 7 s
        // window: the 3500th packet in the window is over), sent in one write.
        let punch = encode_packet(&play::Punch).expect("encode punch");
        let mut wire = Vec::new();
        for _ in 0..3600 {
            frame_play_packet(&mut client, &punch, &mut wire);
        }
        let _ = client.stream.write_all(&wire).await;

        let forwarded = settled_packet_count(&server).await;
        assert!(
            forwarded <= 3499,
            "the game received {forwarded} packets, over the sliding-window limit"
        );
        let kicks = server.kicks();
        assert_eq!(kicks.len(), 1, "expected one rate kick, got {kicks:?}");
        assert!(
            kicks[0].1.contains("disconnect.exceeded_packet_rate"),
            "unexpected kick reason: {}",
            kicks[0].1
        );

        // The join keep-alive was read above; next is the disconnect, then the close.
        let disconnect = client.read_packet().await;
        assert!(
            String::from_utf8_lossy(&disconnect).contains("exceeded_packet_rate"),
            "no rate disconnect reached the client"
        );
        client.expect_eof().await;
        server.stop();
    }

    #[tokio::test]
    async fn packets_under_the_sliding_rate_limit_reach_the_game() {
        let server = TestServer::start_with(
            settings(TIMEOUT),
            TestLogin::new(true, false),
            TestAuth::new(authenticated_profile(1_000)),
            Arc::new(TestForwarding::default()),
            TestConfiguration::empty(),
            TestGame::new(false),
        )
        .await;

        let mut client =
            TestClient::begin(server.address, Intent::Login, "localhost", "Alex").await;
        let request = encryption_request(client.read_login().await);
        let secret = crypto::random_bytes::<16>().expect("random secret");
        let _ = enter_play(&mut client, request, secret).await;
        let _ = client.read_packet().await;

        // 2000 packets inside 7 seconds is a rate of about 286 per second, under the
        // limit of 500 per second: every packet reaches the game, with no kick.
        let punch = encode_packet(&play::Punch).expect("encode punch");
        let mut wire = Vec::new();
        for _ in 0..2000 {
            frame_play_packet(&mut client, &punch, &mut wire);
        }
        client.stream.write_all(&wire).await.expect("write burst");

        let forwarded = settled_packet_count(&server).await;
        assert_eq!(
            forwarded, 2000,
            "under-limit packets were dropped or kicked"
        );
        assert!(
            server.kicks().is_empty(),
            "an under-limit client was kicked: {:?}",
            server.kicks()
        );
        server.stop();
    }

    #[tokio::test]
    async fn an_unknown_play_packet_id_kicks_the_connection() {
        let server = TestServer::start_with(
            settings(TIMEOUT),
            TestLogin::new(true, false),
            TestAuth::new(authenticated_profile(1_000)),
            Arc::new(TestForwarding::default()),
            TestConfiguration::empty(),
            TestGame::new(false),
        )
        .await;

        let mut client =
            TestClient::begin(server.address, Intent::Login, "localhost", "Alex").await;
        let request = encryption_request(client.read_login().await);
        let secret = crypto::random_bytes::<16>().expect("random secret");
        let _ = enter_play(&mut client, request, secret).await;
        let _ = client.read_packet().await;

        // A packet id the protocol has no entry for, then an ordinary packet.
        let mut bogus = Vec::new();
        VarInt(9999).encode(&mut bogus).expect("packet id");
        bogus.extend_from_slice(&[1, 2, 3]);
        client.send_packet(&bogus).await;
        client.send(&play::Punch).await;

        let _ = settled_packet_count(&server).await;
        let kicks = server.kicks();
        assert_eq!(
            kicks.len(),
            1,
            "expected one unknown-id kick, got {kicks:?}"
        );
        assert!(
            kicks[0].1.contains("disconnect.genericReason"),
            "unexpected kick reason: {}",
            kicks[0].1
        );
        let disconnect = client.read_packet().await;
        assert!(
            String::from_utf8_lossy(&disconnect).contains("Received unknown packet id 9999"),
            "the disconnect packet does not name the unknown id"
        );
        assert!(
            server
                .packets()
                .iter()
                .all(|packet| !matches!(packet, play::Serverbound::Punch(_))),
            "a packet sent after the unknown id still reached the game"
        );
        server.stop();
    }

    #[tokio::test]
    async fn a_closed_writer_stops_the_play_reader() {
        let server = TestServer::start_with(
            settings(TIMEOUT),
            TestLogin::new(true, false),
            TestAuth::new(authenticated_profile(1_000)),
            Arc::new(TestForwarding::default()),
            TestConfiguration::empty(),
            TestGame::new(true),
        )
        .await;

        let mut client =
            TestClient::begin(server.address, Intent::Login, "localhost", "Alex").await;
        let request = encryption_request(client.read_login().await);
        let secret = crypto::random_bytes::<16>().expect("random secret");
        let _ = enter_play(&mut client, request, secret).await;

        // The join's Close flushed and shut the write side down: the reader must have
        // stopped with it, so a packet sent now never reaches the game.
        let _ = client.read_packet().await;
        client.expect_eof().await;
        let punch = encode_packet(&play::Punch).expect("encode punch");
        let mut wire = Vec::new();
        frame_play_packet(&mut client, &punch, &mut wire);
        let _ = client.stream.write_all(&wire).await;

        let forwarded = settled_packet_count(&server).await;
        assert_eq!(
            forwarded, 0,
            "the reader of a closed connection forwarded {forwarded} packets"
        );
        server.stop();
    }

    async fn offline_to_configuration(server: &TestServer) -> TestClient {
        let mut client =
            TestClient::begin(server.address, Intent::Login, "localhost", "Alex").await;
        let login::Clientbound::LoginFinished(_) = client.read_login().await else {
            panic!("expected login_finished");
        };
        client.send(&login::LoginAcknowledged).await;
        client
    }

    /// The latency measured by the configuration keep-alives is carried into play (the
    /// `CommonListenerCookie.latency` of the references).
    #[tokio::test]
    async fn configuration_latency_reaches_the_play_session() {
        let game = TestGame::new(false);
        let finish =
            Bytes::from(encode_packet(&cfg::FinishConfiguration).expect("encode finish marker"));
        let server = TestServer::start_with(
            settings(TIMEOUT),
            TestLogin::new(false, false),
            TestAuth::new(AuthOutcome::Unavailable),
            Arc::new(TestForwarding::default()),
            Arc::new(TestConfiguration {
                finish,
                ..TestConfiguration::default()
            }),
            Arc::clone(&game),
        )
        .await;
        let mut client = offline_to_configuration(&server).await;
        client
            .send(&cfg::SelectKnownPacksResponse { packs: Vec::new() })
            .await;
        // The configuration keep-alive comes 15 seconds after the loop starts; answer it
        // after real time, so the measured round trip is not zero.
        loop {
            let packet = client.read_packet_within(Duration::from_secs(60)).await;
            let (id, body) = split_packet_id(&packet).expect("configuration packet");
            if id == plank_protocol::ids_26_3::configuration::clientbound::KEEP_ALIVE {
                let challenge = decode_exact::<cfg::KeepAlive>(body).expect("keep-alive").id;
                std::thread::sleep(Duration::from_millis(100));
                client.send(&cfg::KeepAlive { id: challenge }).await;
                break;
            }
        }
        client.send(&cfg::FinishConfigurationAck).await;
        // The mock game sends one play packet on the join.
        let _ = client.read_packet().await;
        let latencies = game.join_latencies();
        assert_eq!(latencies.len(), 1, "{latencies:?}");
        assert!(
            latencies[0] > 0,
            "configuration latency was lost: {latencies:?}"
        );
        server.stop();
    }

    #[tokio::test]
    async fn an_oversized_known_packs_answer_closes_the_configuration() {
        let finish =
            Bytes::from(encode_packet(&cfg::FinishConfiguration).expect("encode finish marker"));
        let configuration = Arc::new(TestConfiguration {
            finish,
            ..TestConfiguration::default()
        });
        let server = TestServer::start_with(
            settings(TIMEOUT),
            TestLogin::new(false, false),
            TestAuth::new(AuthOutcome::Unavailable),
            Arc::new(TestForwarding::default()),
            configuration,
            TestGame::new(false),
        )
        .await;
        let mut client = offline_to_configuration(&server).await;

        // 65 packs: one over the 64 the response list may hold.
        let packs = (0..65)
            .map(|_| cfg::KnownPack {
                namespace: String::new(),
                id: String::new(),
                version: String::new(),
            })
            .collect();
        client.send(&cfg::SelectKnownPacksResponse { packs }).await;
        // The connection closes without the finish packet an accepted answer would
        // eventually produce (the spawn gate is ready at once in this harness).
        let mut buffer = [0u8; 64];
        let read = tokio::time::timeout(Duration::from_secs(2), client.stream.read(&mut buffer))
            .await
            .expect("the connection stayed open after the oversized answer")
            .expect("read");
        assert_eq!(read, 0, "the oversized answer was accepted");
        server.stop();
    }

    #[tokio::test]
    async fn a_second_known_packs_answer_is_not_accepted_twice() {
        let marker = Bytes::from(
            encode_packet(&cfg::KeepAlive { id: 555 }).expect("encode registry marker"),
        );
        let finish =
            Bytes::from(encode_packet(&cfg::FinishConfiguration).expect("encode finish marker"));
        let configuration = Arc::new(TestConfiguration {
            registries_with_data: vec![marker],
            finish,
            ..TestConfiguration::default()
        });
        let server = TestServer::start_with(
            settings(TIMEOUT),
            TestLogin::new(false, false),
            TestAuth::new(AuthOutcome::Unavailable),
            Arc::new(TestForwarding::default()),
            configuration,
            TestGame::new(false),
        )
        .await;
        let mut client = offline_to_configuration(&server).await;

        let answer = cfg::SelectKnownPacksResponse {
            packs: vec![cfg::KnownPack {
                namespace: "other".to_owned(),
                id: "pack".to_owned(),
                version: "1".to_owned(),
            }],
        };
        client.send(&answer).await;
        // The registries with data, then the finish packet once the spawn is ready.
        let first = client.read_packet().await;
        let (id, body) = split_packet_id(&first).expect("marker packet");
        assert_eq!(
            (id, decode_exact::<cfg::KeepAlive>(body).expect("marker").id),
            (
                plank_protocol::ids_26_3::configuration::clientbound::KEEP_ALIVE,
                555
            )
        );
        let finish_packet = client.read_packet().await;
        assert_eq!(
            split_packet_id(&finish_packet).expect("finish packet").0,
            plank_protocol::ids_26_3::configuration::clientbound::FINISH_CONFIGURATION
        );

        // The same answer again must not send the registries a second time: the next
        // packet after finishing configuration is the play keep-alive from the join.
        client.send(&answer).await;
        client.send(&cfg::FinishConfigurationAck).await;
        let play_packet = client.read_packet().await;
        let (id, body) = split_packet_id(&play_packet).expect("play packet");
        assert_eq!(
            (
                id,
                decode_exact::<play::KeepAlive>(body)
                    .expect("play keep-alive")
                    .id
            ),
            (plank_protocol::ids_26_3::play::clientbound::KEEP_ALIVE, 77),
            "the second known-packs answer was accepted again"
        );
        server.stop();
    }

    #[tokio::test]
    async fn a_configuration_packet_flood_is_rate_kicked() {
        let server = TestServer::start(
            settings(TIMEOUT),
            TestLogin::new(false, false),
            TestAuth::new(AuthOutcome::Unavailable),
            Arc::new(TestForwarding::default()),
        )
        .await;
        let mut client = offline_to_configuration(&server).await;

        let info = encode_packet(&cfg::ClientInformationPacket(cfg::ClientInformation {
            language: BoundedString::from("en_us"),
            view_distance: 10,
            chat_visibility: VarInt(0),
            chat_colors: true,
            skin_parts: 0,
            main_hand: VarInt(1),
            text_filtering: false,
            allows_listing: true,
            particle_status: VarInt(0),
        }))
        .expect("encode client information");
        let mut wire = Vec::new();
        for _ in 0..3600 {
            frame_play_packet(&mut client, &info, &mut wire);
        }
        let _ = client.stream.write_all(&wire).await;

        let disconnect = tokio::time::timeout(Duration::from_secs(2), client.read_packet())
            .await
            .expect("no configuration disconnect within the deadline");
        assert!(
            String::from_utf8_lossy(&disconnect).contains("exceeded_packet_rate"),
            "no rate disconnect reached the client"
        );
        client.expect_eof().await;
        server.stop();
    }

    #[tokio::test]
    async fn configuration_packets_under_the_sliding_rate_limit_pass() {
        let server = TestServer::start(
            settings(TIMEOUT),
            TestLogin::new(false, false),
            TestAuth::new(AuthOutcome::Unavailable),
            Arc::new(TestForwarding::default()),
        )
        .await;
        let mut client = offline_to_configuration(&server).await;
        await_finish_configuration(&mut client).await;

        let info = encode_packet(&cfg::ClientInformationPacket(cfg::ClientInformation {
            language: BoundedString::from("en_us"),
            view_distance: 10,
            chat_visibility: VarInt(0),
            chat_colors: true,
            skin_parts: 0,
            main_hand: VarInt(1),
            text_filtering: false,
            allows_listing: true,
            particle_status: VarInt(0),
        }))
        .expect("encode client information");
        let mut wire = Vec::new();
        for _ in 0..2000 {
            frame_play_packet(&mut client, &info, &mut wire);
        }
        client.stream.write_all(&wire).await.expect("write burst");
        client.send(&cfg::FinishConfigurationAck).await;

        let play_packet = client.read_packet().await;
        let (id, body) = split_packet_id(&play_packet).expect("play packet");
        assert_eq!(
            (
                id,
                decode_exact::<play::KeepAlive>(body)
                    .expect("play keep-alive")
                    .id
            ),
            (plank_protocol::ids_26_3::play::clientbound::KEEP_ALIVE, 77),
            "an under-limit configuration was rate-kicked"
        );
        server.stop();
    }

    #[tokio::test]
    async fn a_trickled_status_exchange_ends_at_the_deadline() {
        let server = TestServer::start(
            settings(Duration::from_millis(900)),
            TestLogin::new(false, false),
            TestAuth::new(AuthOutcome::Unavailable),
            Arc::new(TestForwarding::default()),
        )
        .await;

        let mut stream = TcpStream::connect(server.address).await.expect("connect");
        let encoder = FrameEncoder::new();
        let mut frame = Vec::new();
        encoder
            .encode(
                &encode_packet(&Intention {
                    protocol_version: VarInt(GameVersion::default().protocol()),
                    host: BoundedString::from("localhost"),
                    port: 25565,
                    intent: Intent::Status,
                })
                .expect("handshake"),
                &mut frame,
            )
            .expect("frame handshake");
        stream.write_all(&frame).await.expect("write handshake");

        // A ping frame sent a few bytes at a time: the exchange makes progress without
        // ever completing, which must not hold the connection open past its deadline.
        let mut frame = Vec::new();
        encoder
            .encode(
                &encode_packet(&plank_protocol::packets::status::PingRequest { payload: 42 })
                    .expect("ping"),
                &mut frame,
            )
            .expect("frame ping");
        let (head, tail) = frame.split_at(3);
        stream.write_all(head).await.expect("write ping head");
        for byte in tail {
            tokio::time::sleep(Duration::from_millis(200)).await;
            let _ = stream.write_all(&[*byte]).await;
        }

        let mut buffer = [0u8; 64];
        let read = tokio::time::timeout(Duration::from_secs(3), stream.read(&mut buffer))
            .await
            .expect("the trickled status connection stayed open past its deadline");
        // The client was still writing when the server closed, so the close may reach it as
        // an end of stream or as an aborted connection (Windows).
        match read {
            Ok(read) => assert_eq!(read, 0, "the trickled status exchange was answered"),
            Err(error) => assert!(
                matches!(
                    error.kind(),
                    std::io::ErrorKind::ConnectionAborted | std::io::ErrorKind::ConnectionReset
                ),
                "not a closed connection: {error}"
            ),
        }
        server.stop();
    }

    #[tokio::test]
    async fn connections_over_the_per_ip_cap_are_refused() {
        let mut net = settings(TIMEOUT);
        net.max_connections_per_ip = 1;
        let server = TestServer::start(
            net,
            TestLogin::new(false, false),
            TestAuth::new(AuthOutcome::Unavailable),
            Arc::new(TestForwarding::default()),
        )
        .await;

        let mut first = TcpStream::connect(server.address).await.expect("connect");
        tokio::time::sleep(Duration::from_millis(100)).await;
        let mut second = TcpStream::connect(server.address).await.expect("connect");
        let mut buffer = [0u8; 16];
        let refused = tokio::time::timeout(Duration::from_secs(2), second.read(&mut buffer))
            .await
            .expect("the over-cap connection was not refused promptly")
            .expect("read");
        assert_eq!(refused, 0, "the over-cap connection stayed open");
        // The first connection is untouched by the refusal.
        assert!(
            tokio::time::timeout(Duration::from_millis(200), first.read(&mut buffer))
                .await
                .is_err(),
            "the under-cap connection was closed too"
        );

        // Once it goes away its slot is free again.
        drop(first);
        let mut accepted = false;
        for _ in 0..40 {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let mut third = TcpStream::connect(server.address).await.expect("connect");
            accepted = tokio::time::timeout(Duration::from_millis(150), third.read(&mut buffer))
                .await
                .is_err();
            if accepted {
                break;
            }
        }
        assert!(accepted, "a freed per-IP slot was never handed out again");
        server.stop();
    }

    // =========================================================================================
    // Limits before play
    // =========================================================================================

    /// Reads and discards until the server closes the connection, within one second.
    async fn expect_closed_within_a_second(client: &mut TestClient) {
        let closed = async {
            let mut buffer = [0u8; 4096];
            while let Ok(read) = client.stream.read(&mut buffer).await {
                if read == 0 {
                    break;
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(1), closed)
            .await
            .expect("the connection stayed open");
    }

    /// Sends only the length header of a frame of `len` bytes.
    async fn send_header(client: &mut TestClient, len: i32) {
        let mut header = Vec::new();
        VarInt(len).encode(&mut header).expect("header");
        if let Some(cipher) = &mut client.cipher {
            cipher.encrypt(&mut header);
        }
        client.write(&header).await;
    }

    async fn plain_server(settings: NetSettings) -> TestServer {
        TestServer::start(
            settings,
            TestLogin::new(false, false),
            TestAuth::new(AuthOutcome::Unavailable),
            Arc::new(TestForwarding::default()),
        )
        .await
    }

    fn intention(intent: Intent, host: &str) -> Intention {
        Intention {
            protocol_version: VarInt(GameVersion::default().protocol()),
            host: BoundedString::from(host),
            port: 25565,
            intent,
        }
    }

    #[tokio::test]
    async fn a_handshake_header_over_the_limit_closes() {
        let server = plain_server(settings(TIMEOUT)).await;
        let mut client = TestClient::connect(server.address).await;
        send_header(&mut client, 200_000).await;
        expect_closed_within_a_second(&mut client).await;
        server.stop();
    }

    #[tokio::test]
    async fn a_status_header_over_the_limit_closes() {
        let server = plain_server(settings(TIMEOUT)).await;
        let mut client = TestClient::connect(server.address).await;
        client.send(&intention(Intent::Status, "localhost")).await;
        send_header(&mut client, 65).await;
        expect_closed_within_a_second(&mut client).await;
        server.stop();
    }

    #[tokio::test]
    async fn a_login_header_over_the_limit_closes() {
        let server = plain_server(settings(TIMEOUT)).await;
        let mut client = TestClient::connect(server.address).await;
        client.send(&intention(Intent::Login, "localhost")).await;
        send_header(&mut client, 10_000).await;
        expect_closed_within_a_second(&mut client).await;
        server.stop();
    }

    #[tokio::test]
    async fn a_configuration_header_over_the_limit_closes() {
        let server = plain_server(settings(TIMEOUT)).await;
        let mut client = offline_to_configuration(&server).await;
        send_header(&mut client, 200_000).await;
        expect_closed_within_a_second(&mut client).await;
        server.stop();
    }

    /// A known-packs answer that compresses to little and is valid, but declares far more than
    /// a configuration packet may measure.
    #[tokio::test]
    async fn a_compressed_packet_over_the_configuration_limit_is_refused() {
        let mut net = settings(TIMEOUT);
        net.compression_threshold = Some(256);
        let server = plain_server(net).await;
        let mut client =
            TestClient::begin(server.address, Intent::Login, "localhost", "Alex").await;
        let login::Clientbound::LoginCompression(_) = client.read_login().await else {
            panic!("expected login_compression");
        };
        client.enable_compression(256);
        let login::Clientbound::LoginFinished(_) = client.read_login().await else {
            panic!("expected login_finished");
        };
        client.send(&login::LoginAcknowledged).await;
        let long = "a".repeat(32_000);
        let packs = (0..4)
            .map(|_| cfg::KnownPack {
                namespace: long.clone(),
                id: long.clone(),
                version: long.clone(),
            })
            .collect();
        client.send(&cfg::SelectKnownPacksResponse { packs }).await;
        expect_closed_within_a_second(&mut client).await;
        server.stop();
    }

    /// Opens a connection from `address` as a PROXY v1 header names it.
    async fn connect_from(server: &TestServer, address: &str, port: u16) -> TestClient {
        let mut client = TestClient::connect(server.address).await;
        let header = format!("PROXY TCP4 {address} 198.51.100.1 {port} 25565\r\n");
        client.write(header.as_bytes()).await;
        client
    }

    async fn stays_open(client: &mut TestClient) -> bool {
        let mut buffer = [0u8; 16];
        tokio::time::timeout(Duration::from_millis(300), client.stream.read(&mut buffer))
            .await
            .is_err()
    }

    #[tokio::test]
    async fn pending_connections_per_address_are_capped() {
        let mut net = settings(TIMEOUT);
        net.proxy_protocol = true;
        let server = plain_server(net).await;
        let mut held = Vec::new();
        for port in 0..32 {
            held.push(connect_from(&server, "192.0.2.10", 50_000 + port).await);
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
        let mut over = connect_from(&server, "192.0.2.10", 51_000).await;
        expect_closed_within_a_second(&mut over).await;
        let mut other = connect_from(&server, "192.0.2.11", 51_001).await;
        assert!(stays_open(&mut other).await, "another address was refused");
        // A closed connection hands its slot back.
        drop(held.pop());
        tokio::time::sleep(Duration::from_millis(300)).await;
        let mut again = connect_from(&server, "192.0.2.10", 51_002).await;
        assert!(stays_open(&mut again).await, "the slot was not handed back");
        server.stop();
    }

    /// Writes a handshake frame of 100 000 bytes up to `sent` bytes of its body.
    async fn send_partial_handshake(client: &mut TestClient, sent: usize) {
        let mut bytes = Vec::new();
        VarInt(100_000).encode(&mut bytes).expect("header");
        bytes.resize(bytes.len() + sent, 0);
        // The server may close while this is still being written.
        let _ = client.stream.write_all(&bytes).await;
    }

    #[tokio::test]
    async fn the_preplay_budget_closes_the_excess() {
        let mut server = NetServer::bind(
            settings(TIMEOUT),
            NetPorts {
                status: Arc::new(TestStatus),
                login: TestLogin::new(false, false),
                configuration: TestConfiguration::empty(),
                game: TestGame::new(false),
                authenticator: TestAuth::new(AuthOutcome::Unavailable),
                forwarding: Arc::new(TestForwarding::default()),
            },
        )
        .await
        .expect("bind");
        let budget = crate::PreplayBudget::new(50_000);
        Arc::get_mut(&mut server.shared)
            .expect("no connection yet")
            .preplay = Arc::clone(&budget);
        let address = server.local_addr().expect("local address");
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        tokio::spawn(server.run(async {
            let _ = stopped.await;
        }));

        let mut first = TestClient::connect(address).await;
        send_partial_handshake(&mut first, 50_000).await;
        assert!(stays_open(&mut first).await, "inside the budget");
        let mut second = TestClient::connect(address).await;
        send_partial_handshake(&mut second, 50_000).await;
        expect_closed_within_a_second(&mut second).await;
        assert!(stays_open(&mut first).await, "the first one was closed too");

        // Closing releases what was held.
        drop(first);
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(budget.take(50_000), "the budget was not released");
        let _ = stop.send(());
    }

    #[tokio::test]
    async fn queued_packet_bytes_stay_inside_the_budget() {
        const DATA: usize = 32_767;
        const SENT: usize = 700;
        let game = TestGame::new(false);
        game.keep_holds
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let server = TestServer::start_with(
            settings(TIMEOUT),
            TestLogin::new(false, false),
            TestAuth::new(AuthOutcome::Unavailable),
            Arc::new(TestForwarding::default()),
            TestConfiguration::empty(),
            Arc::clone(&game),
        )
        .await;
        let mut client = offline_to_configuration(&server).await;
        await_finish_configuration(&mut client).await;
        client.send(&cfg::FinishConfigurationAck).await;
        // The join's keep-alive.
        let _ = client.read_packet().await;

        let payload = encode_packet(&play::ServerboundCustomPayload {
            channel: plank_types::Identifier::parse("test:data").expect("channel"),
            data: BoundedRawBytes(vec![0; DATA]),
        })
        .expect("encode custom payload");
        let mut wire = Vec::new();
        for _ in 0..SENT {
            frame_play_packet(&mut client, &payload, &mut wire);
        }
        let writer = tokio::spawn(async move {
            let _ = client.stream.write_all(&wire).await;
            client
        });

        // Wait for the budget to fill, then see that nothing more comes.
        let deadline = tokio::time::Instant::now() + TIMEOUT;
        while server.packets().len() < 400 {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the packets did not arrive"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
        let queued = server.packets().len();
        assert!(
            queued * payload.len() <= 16 * 1024 * 1024,
            "{queued} packets are queued"
        );

        // The game takes them: the rest follows.
        for _ in 0..100 {
            game.holds
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clear();
            if server.packets().len() == SENT {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(server.packets().len(), SENT);
        drop(writer);
        server.stop();
    }

    #[tokio::test]
    async fn a_large_bungeecord_handshake_still_logs_in() {
        let server = TestServer::start(
            settings(TIMEOUT),
            TestLogin::new(false, true),
            TestAuth::new(AuthOutcome::Unavailable),
            TestForwarding::bungee(Ok(None)),
        )
        .await;
        // 32 767 characters of three bytes each: 98 301 bytes.
        let host = "\u{20ac}".repeat(32_767);
        let mut client = TestClient::begin(server.address, Intent::Login, &host, "Alex").await;
        let login::Clientbound::LoginFinished(_) = client.read_login().await else {
            panic!("expected login_finished");
        };
        server.stop();
    }

    #[tokio::test]
    async fn a_large_velocity_answer_still_logs_in() {
        let forwarding = TestForwarding::velocity(Ok(ForwardedPlayer {
            address: "192.0.2.9".parse().expect("address"),
            uuid: Uuid::from_u128(9),
            name: Some("Alex".to_owned()),
            properties: Vec::new(),
        }));
        let server = TestServer::start(
            settings(TIMEOUT),
            TestLogin::new(false, true),
            TestAuth::new(AuthOutcome::Unavailable),
            Arc::clone(&forwarding),
        )
        .await;
        let mut client =
            TestClient::begin(server.address, Intent::Login, "localhost", "Alex").await;
        let login::Clientbound::CustomQuery(query) = client.read_login().await else {
            panic!("expected the forwarding query");
        };
        client
            .send(&login::CustomQueryAnswer {
                transaction_id: query.transaction_id,
                payload: Some(BoundedRawBytes(vec![1; 20_000])),
            })
            .await;
        let login::Clientbound::LoginFinished(_) = client.read_login().await else {
            panic!("expected login_finished");
        };
        assert_eq!(
            forwarding.calls().last().map(String::as_str),
            Some("velocity:true:20000")
        );
        server.stop();
    }

    #[tokio::test]
    async fn a_full_brand_payload_passes_configuration() {
        let server = plain_server(settings(TIMEOUT)).await;
        let mut client = offline_to_configuration(&server).await;
        client
            .send(&cfg::ServerboundCustomPayload {
                channel: plank_types::Identifier::parse("minecraft:brand").expect("channel"),
                data: BoundedRawBytes(vec![b'a'; 32_767]),
            })
            .await;
        await_finish_configuration(&mut client).await;
        client.send(&cfg::FinishConfigurationAck).await;
        let packet = client.read_packet().await;
        assert_eq!(
            split_packet_id(&packet).expect("play packet").0,
            plank_protocol::ids_26_3::play::clientbound::KEEP_ALIVE
        );
        server.stop();
    }

    // =========================================================================================
    // 26.4 login
    // =========================================================================================

    #[test]
    fn captured_26_4_client_key_signature_verifies() {
        let hex = |text: &str| -> Vec<u8> {
            (0..text.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&text[i..i + 2], 16).expect("valid hex"))
                .collect()
        };
        let server_der = hex(
            "302a300506032b656e032100c09c9059012968359f120ae852a42123859e005f159a2331\
             93482a82bb1c7325",
        );
        let client_der = hex(
            "302a300506032b656e032100132c442be010fbd57e72603328aa76e71fccc1503aae2193\
             27d14d9c9993f472",
        );
        let shared: [u8; 32] =
            hex("a820034936379cda7b9ba5197f471a448d3b440e436071e8ed1e3efa384fe562")
                .try_into()
                .expect("32-byte captured shared secret");
        let keys = SessionKeys::derive(
            &shared,
            SessionCommonInfo {
                protocol_version: 778,
                salt: 6_009_520_470_611_516_363,
                authentication_requested: true,
            },
            PublicPeerInfo::from_der("server", &server_der).expect("server key"),
            PublicPeerInfo::from_der("Ref264Online", &client_der).expect("client key"),
        )
        .expect("derive captured keys");
        let captured: [u8; 32] =
            hex("7fc3278e4d4abd0edab6db44a35566003089848a4fae26995870391cbca431de")
                .try_into()
                .expect("32-byte captured signature");
        assert!(key_signature_matches(&keys.integrity_digest(), &captured));
        let mut altered = captured;
        altered[17] ^= 1;
        assert!(!key_signature_matches(&keys.integrity_digest(), &altered));
        assert_eq!(
            keys.authentication_digest(),
            "9PS4FD3PG2OJ4UI4OT1VP5M117SO1GSVJEJKF0DN"
        );
    }

    #[tokio::test]
    async fn offline_26_4_login_announces_compression_and_enters_play() {
        let mut net = settings_26_4(TIMEOUT);
        net.compression_threshold = Some(256);
        let server = TestServer::start(
            net,
            TestLogin::new(false, false),
            TestAuth::new(AuthOutcome::Unavailable),
            Arc::new(TestForwarding::default()),
        )
        .await;

        let mut client = TestClient::begin_version(
            server.address,
            Intent::Login,
            "localhost",
            "Alex",
            GameVersion::V26_4,
        )
        .await;
        let v26_4::Clientbound::SetupCompression(setup) = client.read_login_26_4().await else {
            panic!("expected setup_compression");
        };
        assert_eq!(setup.threshold.0, 256);
        let v26_4::Clientbound::LoginFinished(finished) = client.read_login_26_4().await else {
            panic!("expected login_finished");
        };
        assert_eq!(finished.profile, GameProfile::offline("Alex"));
        assert_eq!(
            finished.options,
            v26_4::Options(v26_4::Options::COMPRESSION.0)
        );
        assert!(!finished.session_id.is_nil());

        // The acknowledgement is sent before compression is enabled, then both sides turn it on.
        client
            .send_v26_4(&v26_4::Serverbound::LoginAcknowledged(
                login::LoginAcknowledged,
            ))
            .await;
        client.enable_compression(256);
        await_finish_configuration(&mut client).await;
        client.send(&cfg::FinishConfigurationAck).await;
        let packet = client.read_packet().await;
        let (id, body) = split_packet_id(&packet).expect("play packet");
        assert_eq!(id, plank_protocol::ids::play::clientbound::KEEP_ALIVE);
        let keep_alive: play::KeepAlive = decode_exact(body).expect("keep-alive");
        assert_eq!(keep_alive.id, 77);
        server.stop();
    }

    #[tokio::test]
    async fn online_26_4_login_exchanges_x25519_keys_and_authenticates() {
        let auth = TestAuth::new(authenticated_profile(2_000));
        let login = TestLogin::new(true, false);
        let forwarding = Arc::new(TestForwarding::default());
        let server = TestServer::start(
            settings_26_4(TIMEOUT),
            Arc::clone(&login),
            Arc::clone(&auth),
            Arc::clone(&forwarding),
        )
        .await;

        let mut client = TestClient::begin_version(
            server.address,
            Intent::Login,
            "localhost",
            "Alex",
            GameVersion::V26_4,
        )
        .await;
        let v26_4::Clientbound::Key(request) = client.read_login_26_4().await else {
            panic!("expected 26.4 key request");
        };
        assert_eq!(request.server_id.0, "server");
        assert!(request.should_authenticate);
        assert_eq!(request.public_key.0.len(), 44);

        let pair = SessionKeyPair::from_secret([0x42; 32]);
        let server_peer =
            PublicPeerInfo::from_der("server", &request.public_key.0).expect("server key");
        let client_peer = PublicPeerInfo {
            name: "Alex".to_owned(),
            public_key: pair.public_key(),
        };
        let shared = pair.shared_secret(&server_peer.public_key);
        let keys = SessionKeys::derive(
            &shared,
            SessionCommonInfo {
                protocol_version: GameVersion::V26_4.protocol(),
                salt: request.salt,
                authentication_requested: request.should_authenticate,
            },
            server_peer,
            client_peer,
        )
        .expect("derive client keys");
        client
            .send_v26_4(&v26_4::Serverbound::Key(v26_4::KeyResponse {
                client_key: BoundedByteArray(pair.public_key_der()),
                signature: keys.integrity_digest(),
            }))
            .await;

        let v26_4::Clientbound::ApplyOptions(apply) = client.read_login_26_4().await else {
            panic!("expected apply_options");
        };
        assert_eq!(apply.options, v26_4::Options(v26_4::Options::ENCRYPTION.0));
        assert!(
            login.attempts().is_empty(),
            "26.4 checks the admin lists only after options_applied"
        );
        // The acknowledgement goes out in the clear, then the cipher is installed.
        client
            .send_v26_4(&v26_4::Serverbound::OptionsApplied(v26_4::OptionsApplied))
            .await;
        client.enable_session_keys(&keys);
        let v26_4::Clientbound::LoginFinished(finished) = client.read_login_26_4().await else {
            panic!("expected encrypted login_finished");
        };
        assert_eq!(finished.profile.id, Uuid::from_u128(2_000));
        assert_eq!(finished.options, v26_4::Options(0));
        client
            .send_v26_4(&v26_4::Serverbound::LoginAcknowledged(
                login::LoginAcknowledged,
            ))
            .await;
        await_finish_configuration(&mut client).await;
        client.send(&cfg::FinishConfigurationAck).await;
        let packet = client.read_packet().await;
        let (id, body) = split_packet_id(&packet).expect("play packet");
        assert_eq!(id, plank_protocol::ids::play::clientbound::KEEP_ALIVE);
        let keep_alive: play::KeepAlive = decode_exact(body).expect("keep-alive");
        assert_eq!(keep_alive.id, 77);

        let state = auth.state();
        assert_eq!(state.calls, 1);
        assert_eq!(state.queries[0].username, "Alex");
        assert_eq!(state.queries[0].server_hash, keys.authentication_digest());
        assert_eq!(state.queries[0].ip, None);
        let attempts = login.attempts();
        assert_eq!(attempts.len(), 1);
        assert_eq!(
            attempts[0].2.as_ref().map(|profile| profile.id),
            Some(Uuid::from_u128(2_000))
        );
        assert!(forwarding.calls().is_empty());
        server.stop();
    }

    #[tokio::test]
    async fn online_26_4_login_rejects_a_bad_key_signature() {
        let auth = TestAuth::new(authenticated_profile(2_000));
        let server = TestServer::start(
            settings_26_4(TIMEOUT),
            TestLogin::new(true, false),
            Arc::clone(&auth),
            Arc::new(TestForwarding::default()),
        )
        .await;
        let mut client = TestClient::begin_version(
            server.address,
            Intent::Login,
            "localhost",
            "Alex",
            GameVersion::V26_4,
        )
        .await;
        let v26_4::Clientbound::Key(request) = client.read_login_26_4().await else {
            panic!("expected 26.4 key request");
        };
        let pair = SessionKeyPair::from_secret([0x43; 32]);
        client
            .send_v26_4(&v26_4::Serverbound::Key(v26_4::KeyResponse {
                client_key: BoundedByteArray(pair.public_key_der()),
                signature: [0; 32],
            }))
            .await;
        client
            .expect_disconnect_containing("Internal Exception: Protocol error")
            .await;
        let _ = request;
        assert_eq!(
            auth.state().calls,
            0,
            "a bad signature must not reach hasJoined"
        );
        server.stop();
    }

    /// Paper calls a client older than the server outdated (SPIGOT-7546). It sends its
    /// configured sentences in 26.3 and the vanilla translation keys in 26.4 (measured).
    async fn older_client_kick(settings: NetSettings, key: &str) {
        let server = TestServer::start(
            settings,
            TestLogin::new(false, false),
            TestAuth::new(authenticated_profile(1_000)),
            Arc::new(TestForwarding::default()),
        )
        .await;
        let mut client = TestClient::connect(server.address).await;
        client
            .send(&Intention {
                protocol_version: VarInt(GameVersion::V26_3.protocol() - 1),
                host: BoundedString::from("localhost"),
                port: 25565,
                intent: Intent::Login,
            })
            .await;
        client.expect_disconnect_containing(key).await;
        server.stop();
    }

    #[tokio::test]
    async fn an_older_client_is_outdated_on_26_3() {
        older_client_kick(settings(TIMEOUT), "Outdated client! Please use 26.3").await;
    }

    #[tokio::test]
    async fn an_older_client_is_outdated_on_26_4() {
        older_client_kick(
            settings_26_4(TIMEOUT),
            "multiplayer.disconnect.outdated_client",
        )
        .await;
    }

    /// A connection id outside `allowed-connection-ids` is refused in the handshake in 26.4
    /// (the connection ends without a byte); 26.3 has no such key and ignores it.
    #[tokio::test]
    async fn a_connection_id_outside_the_allow_list_is_rejected_only_in_26_4() {
        for version in [GameVersion::V26_3, GameVersion::V26_4] {
            let mut settings = settings(TIMEOUT);
            settings.game_version = version;
            settings.allowed_connection_ids = "abc".to_owned();
            let server = TestServer::start(
                settings,
                TestLogin::new(false, false),
                TestAuth::new(authenticated_profile(1_000)),
                Arc::new(TestForwarding::default()),
            )
            .await;
            if version == GameVersion::V26_3 {
                let mut client = TestClient::begin_version(
                    server.address,
                    Intent::Login,
                    "localhost",
                    "Alex",
                    version,
                )
                .await;
                assert!(
                    matches!(
                        client.read_login().await,
                        login::Clientbound::LoginFinished(_)
                    ),
                    "26.3 ignores the key"
                );
            } else {
                for intent in [Intent::Login, Intent::Status] {
                    let mut client = TestClient::connect(server.address).await;
                    client
                        .send(&Intention {
                            protocol_version: VarInt(version.protocol()),
                            host: BoundedString::from("localhost"),
                            port: 25565,
                            intent,
                        })
                        .await;
                    client.expect_eof().await;
                }
            }
            server.stop();
        }
    }

    /// Only the server's `finish_configuration` may be answered (`finishCurrentTask`).
    #[tokio::test]
    async fn an_early_finish_configuration_disconnects() {
        let game = TestGame::new(false);
        let server = TestServer::start_with(
            settings(TIMEOUT),
            TestLogin::new(false, false),
            TestAuth::new(AuthOutcome::Unavailable),
            Arc::new(TestForwarding::default()),
            TestConfiguration::empty(),
            Arc::clone(&game),
        )
        .await;
        let mut client = offline_to_configuration(&server).await;
        client.send(&cfg::FinishConfigurationAck).await;
        client
            .expect_disconnect_containing("Unexpected request for task finish")
            .await;
        assert!(game.join_latencies().is_empty());
        server.stop();
    }

    /// A second `login_acknowledged` is read by the configuration state, where its id is
    /// `finish_configuration`'s.
    #[tokio::test]
    async fn a_second_login_acknowledgement_disconnects() {
        let server = TestServer::start(
            settings(TIMEOUT),
            TestLogin::new(false, false),
            TestAuth::new(AuthOutcome::Unavailable),
            Arc::new(TestForwarding::default()),
        )
        .await;
        let mut client = offline_to_configuration(&server).await;
        client.send(&login::LoginAcknowledged).await;
        client
            .expect_disconnect_containing("Unexpected request for task finish")
            .await;
        server.stop();
    }

    /// A login packet out of turn ends the login with the official listener's reason.
    #[tokio::test]
    async fn a_login_packet_out_of_turn_disconnects() {
        let server = TestServer::start(
            settings(TIMEOUT),
            TestLogin::new(false, false),
            TestAuth::new(AuthOutcome::Unavailable),
            Arc::new(TestForwarding::default()),
        )
        .await;
        let unexpected = "multiplayer.disconnect.unexpected_query_response";
        let cases: [(&[u8], &str); 4] = [
            // A query answer and a cookie answer nobody asked for.
            (&[0x02, 0x00, 0x00], unexpected),
            (&[0x04, 0x01, b'a', 0x00], unexpected),
            (
                &[
                    0x00, 0x01, b'a', 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                ],
                "Unexpected hello packet",
            ),
            (&[0x01, 0x00, 0x00], "Unexpected key packet"),
        ];
        for (packet, reason) in cases {
            let mut client =
                TestClient::begin(server.address, Intent::Login, "localhost", "Alex").await;
            let login::Clientbound::LoginFinished(_) = client.read_login().await else {
                panic!("expected login_finished");
            };
            client.send_packet(packet).await;
            client.expect_disconnect_containing(reason).await;
        }
        server.stop();
    }

    /// The 26.4 login steps refuse a packet out of turn too: here before `options_applied`
    /// is awaited (the key exchange) and while the acknowledgement is awaited.
    #[tokio::test]
    async fn a_26_4_login_packet_out_of_turn_disconnects() {
        let unexpected = "multiplayer.disconnect.unexpected_query_response";
        // A readable 26.4 `key`: an empty client key and a 32 byte digest.
        let mut key = [0u8; 34];
        key[0] = 0x01;
        let cases: [(&[u8], &str); 5] = [
            (&[0x05], "Unexpected options applied packet"),
            (&key, "Unexpected key packet"),
            (&[0x02, 0x00, 0x00], unexpected),
            (&[0x04, 0x01, b'a', 0x00], unexpected),
            (
                &[
                    0x00, 0x01, b'a', 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                ],
                "Unexpected hello packet",
            ),
        ];
        for (packet, reason) in cases {
            let server = TestServer::start(
                NetSettings {
                    game_version: GameVersion::V26_4,
                    ..settings(TIMEOUT)
                },
                TestLogin::new(false, false),
                TestAuth::new(AuthOutcome::Unavailable),
                Arc::new(TestForwarding::default()),
            )
            .await;
            let mut client = TestClient::begin_version(
                server.address,
                Intent::Login,
                "localhost",
                "Alex",
                GameVersion::V26_4,
            )
            .await;
            let v26_4::Clientbound::LoginFinished(_) = client.read_login_26_4().await else {
                panic!("expected login_finished");
            };
            client.send_packet(packet).await;
            client.expect_disconnect_containing(reason).await;
            server.stop();
        }
        // Waiting for the key: an early acknowledgement.
        let server = TestServer::start(
            NetSettings {
                game_version: GameVersion::V26_4,
                ..settings(TIMEOUT)
            },
            TestLogin::new(true, false),
            TestAuth::new(AuthOutcome::Unavailable),
            Arc::new(TestForwarding::default()),
        )
        .await;
        let mut client = TestClient::begin_version(
            server.address,
            Intent::Login,
            "localhost",
            "Alex",
            GameVersion::V26_4,
        )
        .await;
        let v26_4::Clientbound::Key(_) = client.read_login_26_4().await else {
            panic!("expected a key request");
        };
        client.send_packet(&[0x03]).await;
        client
            .expect_disconnect_containing("Unexpected login acknowledgement packet")
            .await;
        server.stop();
    }

    // =========================================================================================
    // What the log tells
    // =========================================================================================

    #[derive(Clone, Default)]
    struct Logs(Arc<Mutex<Vec<u8>>>);

    impl Logs {
        /// Captures this thread's info lines and worse, which holds the server's tasks too:
        /// the test runtime runs them here.
        fn capture() -> (Self, tracing::subscriber::DefaultGuard) {
            plank_mojang::testing::install_lang().expect("official server jar");
            let logs = Self::default();
            let subscriber = tracing_subscriber::fmt()
                .with_writer(logs.clone())
                .with_max_level(tracing::Level::INFO)
                .with_ansi(false)
                .without_time()
                .with_level(false)
                .with_target(false)
                .finish();
            let guard = tracing::subscriber::set_default(subscriber);
            (logs, guard)
        }

        /// The lines about connections.
        fn connection_lines(&self) -> Vec<String> {
            let bytes = self.0.lock().expect("logs").clone();
            String::from_utf8(bytes)
                .expect("UTF-8")
                .lines()
                .map(|line| line.trim().to_owned())
                .filter(|line| {
                    line.starts_with("Disconnecting ") || line.contains(" lost connection: ")
                })
                .collect()
        }

        /// The connection lines once there is one.
        async fn wait_for_line(&self) -> Vec<String> {
            let deadline = tokio::time::Instant::now() + TIMEOUT;
            loop {
                let lines = self.connection_lines();
                if !lines.is_empty() {
                    return lines;
                }
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "no line about the connection was logged"
                );
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }
    }

    impl std::io::Write for Logs {
        fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
            self.0.lock().expect("logs").extend_from_slice(data);
            Ok(data.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl tracing_subscriber::fmt::MakeWriter<'_> for Logs {
        type Writer = Self;

        fn make_writer(&self) -> Self {
            self.clone()
        }
    }

    /// Asserts one line `<start> (127.0.0.1:<port>)<end>`.
    fn assert_one_line(lines: &[String], start: &str, end: &str) {
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(
            lines[0].starts_with(&format!("{start} (127.0.0.1:")) && lines[0].ends_with(end),
            "{lines:?}"
        );
    }

    async fn scripted_server(
        settings: NetSettings,
        login: Arc<TestLogin>,
        forwarding: Arc<TestForwarding>,
    ) -> TestServer {
        TestServer::start(
            settings,
            login,
            TestAuth::new(AuthOutcome::Unavailable),
            forwarding,
        )
        .await
    }

    #[tokio::test]
    async fn a_refused_velocity_login_is_logged_with_its_reason() {
        for (error, reason) in [
            (ForwardingError::Required, VELOCITY_REQUIRED),
            (ForwardingError::BadSignature, VELOCITY_BAD_SIGNATURE),
            (
                ForwardingError::BadPayload("too many profile properties"),
                "Internal Exception: too many profile properties",
            ),
        ] {
            let (logs, _guard) = Logs::capture();
            let server = scripted_server(
                settings(TIMEOUT),
                TestLogin::new(false, true),
                TestForwarding::velocity(Err(error)),
            )
            .await;
            let mut client =
                TestClient::begin(server.address, Intent::Login, "localhost", "Alex").await;
            let login::Clientbound::CustomQuery(query) = client.read_login().await else {
                panic!("expected a custom query");
            };
            client
                .send(&login::CustomQueryAnswer {
                    transaction_id: query.transaction_id,
                    payload: Some(BoundedRawBytes(b"signature-and-data".to_vec())),
                })
                .await;
            let lines = logs.wait_for_line().await;
            assert_one_line(&lines, "Disconnecting Alex", &format!("): {reason}"));
            server.stop();
        }
    }

    #[tokio::test]
    async fn a_refusal_of_the_login_lists_is_one_line() {
        let (logs, _guard) = Logs::capture();
        let login = Arc::new(TestLogin {
            online: false,
            proxy_online: false,
            attempts: Mutex::new(Vec::new()),
            reject: true,
        });
        let server = scripted_server(settings(TIMEOUT), login, Arc::default()).await;
        let mut client =
            TestClient::begin(server.address, Intent::Login, "localhost", "A\nx").await;
        client.expect_disconnect_containing("griefing").await;
        assert_one_line(
            &logs.wait_for_line().await,
            "Disconnecting A x",
            "): Banned for griefing",
        );
        server.stop();
    }

    #[tokio::test]
    async fn a_refused_client_version_is_logged_with_its_protocol() {
        let (logs, _guard) = Logs::capture();
        let server = scripted_server(
            settings(TIMEOUT),
            TestLogin::new(false, false),
            Arc::default(),
        )
        .await;
        let mut client = TestClient::connect(server.address).await;
        client
            .send(&Intention {
                protocol_version: VarInt(5),
                host: BoundedString::from("localhost"),
                port: 25565,
                intent: Intent::Login,
            })
            .await;
        let _ = client.read_login().await;
        let lines = logs.wait_for_line().await;
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(
            lines[0].starts_with("Disconnecting 127.0.0.1:")
                && lines[0].ends_with("(client protocol 5)"),
            "{lines:?}"
        );
        server.stop();
    }

    #[tokio::test]
    async fn leaving_during_the_login_is_logged() {
        let (logs, _guard) = Logs::capture();
        let server = scripted_server(
            settings(TIMEOUT),
            TestLogin::new(false, true),
            TestForwarding::velocity(Err(ForwardingError::Required)),
        )
        .await;
        let mut client =
            TestClient::begin(server.address, Intent::Login, "localhost", "Alex").await;
        let _ = client.read_login().await;
        drop(client);
        assert_one_line(
            &logs.wait_for_line().await,
            "Alex",
            "lost connection: Disconnected",
        );
        server.stop();
    }

    #[tokio::test]
    async fn leaving_during_the_configuration_is_logged() {
        let (logs, _guard) = Logs::capture();
        let server = scripted_server(
            settings(TIMEOUT),
            TestLogin::new(false, false),
            Arc::default(),
        )
        .await;
        drop(offline_to_configuration(&server).await);
        let lines = logs.wait_for_line().await;
        let id = GameProfile::offline("Alex").id;
        assert_eq!(
            lines,
            [format!("Alex ({id}) lost connection: Disconnected")]
        );
        server.stop();
    }

    /// Status pings and connections that never name a player leave the log alone.
    #[tokio::test]
    async fn pings_and_port_scans_log_nothing() {
        let (logs, _guard) = Logs::capture();
        let server = scripted_server(
            settings(Duration::from_millis(200)),
            TestLogin::new(false, false),
            Arc::default(),
        )
        .await;
        drop(TestClient::connect(server.address).await);
        let mut garbage = TestClient::connect(server.address).await;
        garbage.write(b"GET / HTTP/1.1\r\n\r\n").await;
        garbage.expect_eof().await;
        // A silent one runs into the login deadline.
        TestClient::connect(server.address).await.expect_eof().await;
        assert!(
            logs.connection_lines().is_empty(),
            "{:?}",
            logs.connection_lines()
        );
        server.stop();
    }

    /// A refusal before the login start is logged once for one address, however often it
    /// is repeated.
    #[tokio::test]
    async fn refusals_without_a_name_are_limited() {
        for proxy_protocol in [false, true] {
            let (logs, _guard) = Logs::capture();
            let settings = NetSettings {
                proxy_protocol,
                ..settings(TIMEOUT)
            };
            let server =
                scripted_server(settings, TestLogin::new(false, false), Arc::default()).await;
            for _ in 0..3 {
                let mut client = TestClient::connect(server.address).await;
                if proxy_protocol {
                    client.write(b"not a proxy header").await;
                } else {
                    client
                        .send(&Intention {
                            protocol_version: VarInt(GameVersion::default().protocol()),
                            host: BoundedString::from("localhost"),
                            port: 25565,
                            intent: Intent::Transfer,
                        })
                        .await;
                    let _ = client.read_login().await;
                }
                client.expect_eof().await;
            }
            let lines = logs.connection_lines();
            assert_eq!(lines.len(), 1, "{lines:?}");
            assert!(
                lines[0].starts_with("Disconnecting 127.0.0.1:"),
                "{lines:?}"
            );
            if proxy_protocol {
                assert!(lines[0].contains("malformed PROXY header"), "{lines:?}");
            }
            server.stop();
        }
    }

    #[test]
    fn a_held_back_line_is_counted_in_the_next_one() {
        let quiet = QuietLog::default();
        let ip = IpAddr::from([192, 0, 2, 1]);
        let start = Instant::now();
        assert_eq!(quiet.allow(ip, start), Some(0));
        assert_eq!(quiet.allow(ip, start + Duration::from_secs(1)), None);
        assert_eq!(quiet.allow(ip, start + Duration::from_secs(9)), None);
        assert_eq!(quiet.allow(ip, start + QUIET_INTERVAL), Some(2));
    }

    #[test]
    fn many_addresses_at_once_stay_bounded() {
        let quiet = QuietLog::default();
        let now = Instant::now();
        let address = |i: u32| IpAddr::from(i.to_be_bytes());
        let lines = (0..5000)
            .filter(|i| quiet.allow(address(*i), now).is_some())
            .count();
        assert_eq!(lines, QUIET_ADDRESSES);
        assert_eq!(quiet.allow(address(9000), now + QUIET_INTERVAL), Some(0));
    }

    /// A packet that does not decode ends the connection with that reason.
    #[tokio::test]
    async fn a_protocol_error_in_play_reaches_the_game_with_its_reason() {
        let game = TestGame::new(false);
        let server = TestServer::start_with(
            settings(TIMEOUT),
            TestLogin::new(true, false),
            TestAuth::new(authenticated_profile(1_000)),
            Arc::new(TestForwarding::default()),
            TestConfiguration::empty(),
            Arc::clone(&game),
        )
        .await;
        let mut client =
            TestClient::begin(server.address, Intent::Login, "localhost", "Alex").await;
        let request = encryption_request(client.read_login().await);
        let secret = crypto::random_bytes::<16>().expect("random secret");
        let _ = enter_play(&mut client, request, secret).await;
        let _ = client.read_packet().await;

        // A keep-alive answer without its number.
        let mut cut = encode_packet(&play::KeepAliveResponse { id: 77 }).expect("encode");
        cut.truncate(cut.len() - 4);
        client.send_packet(&cut).await;

        let deadline = tokio::time::Instant::now() + TIMEOUT;
        loop {
            let lost = game.lost.lock().expect("lost").clone();
            if let Some(reason) = lost.first() {
                assert!(reason.starts_with("Internal Exception: "), "{reason}");
                break;
            }
            assert!(tokio::time::Instant::now() < deadline, "no reason arrived");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        server.stop();
    }
}
