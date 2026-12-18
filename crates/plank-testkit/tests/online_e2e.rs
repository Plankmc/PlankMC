//! Online-mode and signed-chat end-to-end tests against a real in-process Plank server.
//!
//! Plank runs with `online-mode=true` and its discovery URL pointed at [`FakeServices`], so the
//! real `AuthClient`, `ServicesKeys`, network login state machine, CFB8 framing and the app's
//! signed-chat relay are exercised over loopback TCP. Nothing talks to Mojang and no Docker is
//! needed.
//!
//! What is covered (design D4, D6, D15, D18 and flow 3.4):
//!
//! - login: encrypted happy path with a strict server-hash check, `hasJoined` with and without
//!   `ip` (prevent-proxy-connections), the online UUID differing from the offline one, the signed
//!   `textures` property reaching `login_finished` and the tab list; unverified (204), services
//!   down (500 and closed), slow answers (inside the deadline, past the deadline, past the HTTP
//!   budget) and a wrong challenge;
//! - signed chat: a session accepted with the fake services key, `INITIALIZE_CHAT` before the
//!   first signed message, the signed relay, a second message carrying a non-empty last-seen
//!   acknowledgement (packed for the receiver), a tampered signature (red message, no relay, then
//!   a broken chain), acknowledgement and last-seen failures (kicks), expired and replaced keys,
//!   an invalid services signature, unavailable services keys (signature stripped, no kick) and
//!   the `enforcesSecureChat` flag in the status and the play login.
//!
//! The hash check here is a wiring test (the observer registers the hash the client computed,
//! the fake only answers that hash): it proves Plank sent the same value the client computed, not
//! that the SHA-1 algorithm is right. The W0-2 vectors pin the algorithm.
//!
//! The fake handles one connection at a time; every test starts its own fake and server.

// Test code: panicking on failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::net::SocketAddr;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::Result;
use plank_config::PlankConfig;
use plank_protocol::State;
use plank_protocol::ids_26_3::login::clientbound as login_cb;
use plank_protocol::ids_26_3::play::clientbound as cb;
use plank_protocol::packets::login::LoginFinished;
use plank_protocol::packets::play::{
    self, Chat, ChatAck, ChatSessionUpdate, LastSeenUpdate, MessageSignature, PackedSignature,
    PlayerChat, PlayerInfoUpdate, SystemChat, player_info_action,
};
use plank_protocol::types::{BoundedString, FixedBitSet, VarInt};
use plank_server::{RunningServer, launch};
use plank_testkit::auth_server::{FakeMode, FakeRequest, FakeServices};
use plank_testkit::client::{
    ChatSigner, JoinTrace, Kicked, KnownPacks, LoginObservation, LoginOptions, Session, TestClient,
    decode,
};
use plank_testkit::harness::{TempWorld, launch_config_with, reference_settings, reference_world};
use plank_types::text::{NamedColor, TextColor};
use plank_types::{GameProfile, TextComponent, offline_uuid};
use uuid::Uuid;

/// How long a test waits for something the server should do promptly.
const WAIT: Duration = Duration::from_secs(30);

/// How long a test listens to prove that something did **not** happen.
const QUIET: Duration = Duration::from_millis(1500);

/// The `hasJoined` path the fake serves.
const HAS_JOINED: &str = "/session/minecraft/hasJoined";

/// One hour, the lifetime of a test profile key.
const HOUR_MS: i64 = 60 * 60 * 1000;

// -------------------------------------------------------------------------------------------------
// Server under test
// -------------------------------------------------------------------------------------------------

/// The knobs an online test changes.
#[derive(Debug, Clone, Copy)]
struct Options {
    enforce_secure_profile: bool,
    prevent_proxy_connections: bool,
    login_timeout: Duration,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            enforce_secure_profile: true,
            prevent_proxy_connections: false,
            login_timeout: plank_net::DEFAULT_LOGIN_TIMEOUT,
        }
    }
}

/// An online-mode Plank on a temporary world. Fields drop in order: the server stops before the
/// world folder is removed.
struct OnlinePlank {
    server: RunningServer,
    _world: TempWorld,
}

impl OnlinePlank {
    fn start(fake: &FakeServices, options: Options) -> Self {
        let world = TempWorld::empty().unwrap();
        let mut settings = reference_settings();
        settings.online_mode = true;
        // `LaunchConfig::from_parts` derives this in production; the harness stores settings
        // verbatim (see proxy_e2e.rs).
        settings.proxy_online_mode = true;
        settings.enforce_secure_profile = options.enforce_secure_profile;
        let mut plank = PlankConfig::default();
        plank.auth.discovery_url = Some(fake.discovery_url());
        let config = reference_world(world.path());
        let mut launch_config = launch_config_with(&world, settings, config, None, plank).unwrap();
        launch_config.net.prevent_proxy_connections = options.prevent_proxy_connections;
        launch_config.net.login_timeout = options.login_timeout;
        let server = launch(launch_config).unwrap();
        Self {
            server,
            _world: world,
        }
    }

    fn start_26_4(fake: &FakeServices, options: Options) -> Self {
        let world = TempWorld::empty().unwrap();
        let mut settings = reference_settings();
        settings.online_mode = true;
        settings.proxy_online_mode = true;
        settings.enforce_secure_profile = options.enforce_secure_profile;
        let mut plank = PlankConfig::default();
        plank.auth.discovery_url = Some(fake.discovery_url());
        plank.world.game_version = plank_data::GameVersion::V26_4;
        let config = reference_world(world.path());
        let mut launch_config = launch_config_with(&world, settings, config, None, plank).unwrap();
        launch_config.net.prevent_proxy_connections = options.prevent_proxy_connections;
        launch_config.net.login_timeout = options.login_timeout;
        let server = launch(launch_config).unwrap();
        Self {
            server,
            _world: world,
        }
    }

    fn addr(&self) -> SocketAddr {
        self.server.local_addr()
    }

    fn shutdown(self) {
        let Self { server, _world } = self;
        server.shutdown();
    }
}

fn loopback() -> SocketAddr {
    "127.0.0.1:0".parse().unwrap()
}

fn fake(mode: FakeMode) -> FakeServices {
    FakeServices::start(loopback(), mode).unwrap()
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn encrypted() -> LoginOptions {
    LoginOptions::encrypted("localhost")
}

fn now_ms() -> i64 {
    i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis(),
    )
    .unwrap()
}

// -------------------------------------------------------------------------------------------------
// Login helpers
// -------------------------------------------------------------------------------------------------

/// Logs in once (no chunks), registering the observed hash with the fake (strict `hasJoined`).
fn login(addr: SocketAddr, fake: &FakeServices, name: &str) -> (Result<JoinTrace>, Vec<String>) {
    let mut hashes = Vec::new();
    let result = runtime().block_on(TestClient::join_with_login_observed(
        addr,
        name,
        0,
        KnownPacks::Echo,
        &encrypted(),
        |observation: &LoginObservation| {
            fake.expect_server_hash(observation.server_hash.clone());
            hashes.push(observation.server_hash.clone());
        },
    ));
    (result, hashes)
}

fn expect_login_kick(result: Result<JoinTrace>, key: &str) {
    let error = result.expect_err("the login should have been kicked");
    assert_eq!(error.to_string(), format!("login refused: {key}"));
}

fn has_joined_requests(fake: &FakeServices) -> Vec<FakeRequest> {
    fake.requests()
        .into_iter()
        .filter(|request| request.path == HAS_JOINED)
        .collect()
}

fn login_profile(trace: &JoinTrace) -> GameProfile {
    let packet = trace
        .first(State::Login, login_cb::LOGIN_FINISHED)
        .expect("login_finished");
    decode::<LoginFinished>(packet).unwrap().profile
}

/// Runs a login against `mode` and returns the kick result plus the `hasJoined` log.
fn kicked_login(
    mode: FakeMode,
    options: Options,
    name: &str,
) -> (Result<JoinTrace>, Vec<FakeRequest>) {
    let fake = fake(mode);
    let server = OnlinePlank::start(&fake, options);
    let (result, _) = login(server.addr(), &fake, name);
    server.shutdown();
    (result, has_joined_requests(&fake))
}

// -------------------------------------------------------------------------------------------------
// Online login
// -------------------------------------------------------------------------------------------------

#[test]
fn online_login_uses_the_session_profile_over_an_encrypted_connection() {
    let fake = fake(FakeMode::Online);
    let server = OnlinePlank::start(&fake, Options::default());
    let addr = server.addr();
    let name = "OnlineUser";
    let mut observations = Vec::new();
    runtime().block_on(async {
        let mut session = Session::join_with_login_observed(
            addr,
            name,
            KnownPacks::Echo,
            &encrypted(),
            |observation: &LoginObservation| {
                fake.expect_server_hash(observation.server_hash.clone());
                observations.push(observation.clone());
            },
        )
        .await
        .expect("the online login should succeed");

        // The encryption request arrived (vanilla server id) and the strict fake confirmed the
        // hash the client computed.
        assert_eq!(observations.len(), 1);
        assert_eq!(observations[0].server_id, "");
        assert!(observations[0].public_key_len > 0);

        let expected_id = FakeServices::profile_uuid(name);
        let profile = login_profile(session.trace());
        assert_eq!(profile.id, expected_id);
        assert_ne!(profile.id, offline_uuid(name), "not the offline fallback");
        assert_eq!(profile.name, name);
        assert_eq!(profile.properties, vec![FakeServices::textures_property()]);
        assert_eq!(session.trace().uuid, Some(expected_id));

        let play_login: play::Login =
            decode(session.trace().first(State::Play, cb::LOGIN).unwrap()).unwrap();
        assert!(play_login.online_mode);

        // The signed skin reaches the tab list entry.
        assert!(
            session
                .pump_until(WAIT, &mut |t| count(t, cb::PLAYER_INFO_UPDATE) >= 1)
                .await
                .unwrap()
        );
        let info: PlayerInfoUpdate =
            decode(packets(session.trace(), cb::PLAYER_INFO_UPDATE)[0]).unwrap();
        let own = info
            .entries
            .iter()
            .find(|entry| entry.profile.id == expected_id)
            .expect("own tab list entry");
        assert_eq!(
            own.profile.properties,
            vec![FakeServices::textures_property()]
        );
    });
    server.shutdown();

    let requests = has_joined_requests(&fake);
    assert_eq!(requests.len(), 1, "{requests:?}");
    let request = &requests[0];
    assert_eq!(request.status, 200);
    assert_eq!(request.parameter("username").as_deref(), Some(name));
    assert_eq!(
        request.parameter("serverId"),
        Some(observations[0].server_hash.clone())
    );
    assert_eq!(
        request.parameter("ip"),
        None,
        "prevent-proxy-connections is off"
    );
}

#[test]
fn online_26_4_login_exchanges_x25519_and_uses_the_session_profile() {
    let fake = fake(FakeMode::Online);
    let server = OnlinePlank::start_26_4(&fake, Options::default());
    let addr = server.addr();
    let name = "Online264";
    let mut observations = Vec::new();
    let login = LoginOptions::encrypted("localhost")
        .with_version(plank_data::GameVersion::V26_4)
        .with_client_key([0x42; 32]);
    let trace = runtime()
        .block_on(TestClient::join_with_login_observed(
            addr,
            name,
            0,
            KnownPacks::Echo,
            &login,
            |observation: &LoginObservation| {
                fake.expect_server_hash(observation.server_hash.clone());
                observations.push(observation.clone());
            },
        ))
        .expect("the 26.4 online login should succeed");
    assert_eq!(trace.version, plank_data::GameVersion::V26_4);
    assert_eq!(observations.len(), 1);
    assert_eq!(observations[0].server_id, "server");
    assert_eq!(observations[0].public_key_len, 44);
    assert_eq!(observations[0].server_hash.len(), 40);
    let expected_id = FakeServices::profile_uuid(name);
    assert_eq!(trace.uuid, Some(expected_id));
    assert_ne!(expected_id, offline_uuid(name), "not the offline fallback");
    server.shutdown();

    let requests = has_joined_requests(&fake);
    assert_eq!(requests.len(), 1, "{requests:?}");
    assert_eq!(requests[0].status, 200);
    assert_eq!(requests[0].parameter("username").as_deref(), Some(name));
    assert_eq!(
        requests[0].parameter("serverId"),
        Some(observations[0].server_hash.clone())
    );
}

#[test]
fn prevent_proxy_connections_sends_the_client_address() {
    let fake = fake(FakeMode::Online);
    let options = Options {
        prevent_proxy_connections: true,
        ..Options::default()
    };
    let server = OnlinePlank::start(&fake, options);
    let (result, hashes) = login(server.addr(), &fake, "ProxyCheck");
    server.shutdown();
    let trace = result.expect("the online login should succeed");
    assert_eq!(
        login_profile(&trace).id,
        FakeServices::profile_uuid("ProxyCheck")
    );

    let requests = has_joined_requests(&fake);
    assert_eq!(requests.len(), 1, "{requests:?}");
    assert_eq!(requests[0].status, 200);
    assert_eq!(requests[0].parameter("serverId"), Some(hashes[0].clone()));
    assert_eq!(requests[0].parameter("ip").as_deref(), Some("127.0.0.1"));
}

#[test]
fn an_unverified_session_is_kicked() {
    let (result, requests) = kicked_login(FakeMode::Unverified, Options::default(), "Unverified");
    expect_login_kick(result, "multiplayer.disconnect.unverified_username");
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].status, 204);
}

#[test]
fn a_failing_session_server_is_authservers_down() {
    let (result, requests) = kicked_login(FakeMode::ServerError, Options::default(), "Down500");
    expect_login_kick(result, "multiplayer.disconnect.authservers_down");
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].status, 500);
}

#[test]
fn a_closed_session_connection_is_authservers_down() {
    let (result, requests) = kicked_login(FakeMode::Closed, Options::default(), "DownClosed");
    expect_login_kick(result, "multiplayer.disconnect.authservers_down");
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].status, 0, "the fake closed without answering");
}

#[test]
fn a_slow_session_server_inside_the_deadline_still_logs_in() {
    let fake = fake(FakeMode::Timeout(Duration::from_millis(500)));
    let server = OnlinePlank::start(&fake, Options::default());
    let (result, _) = login(server.addr(), &fake, "SlowButFine");
    server.shutdown();
    let trace = result.expect("a 0.5 s answer is inside every budget");
    assert_eq!(
        login_profile(&trace).id,
        FakeServices::profile_uuid("SlowButFine")
    );
}

#[test]
fn a_session_answer_past_the_login_deadline_is_slow_login() {
    // login_timeout < fake delay < the 5 s HTTP budget: the deadline is the cause (D4/D15).
    let options = Options {
        login_timeout: Duration::from_secs(1),
        ..Options::default()
    };
    let started = Instant::now();
    let (result, _) = kicked_login(
        FakeMode::Timeout(Duration::from_secs(3)),
        options,
        "TooSlow",
    );
    expect_login_kick(result, "multiplayer.disconnect.slow_login");
    assert!(
        started.elapsed() < WAIT,
        "the kick must come from the 1 s deadline"
    );
}

#[test]
fn a_session_answer_past_the_http_budget_is_authservers_down() {
    // The 30 s deadline is not reached; ureq's 5 s per-call budget expires first (D16).
    let (result, _) = kicked_login(
        FakeMode::Timeout(Duration::from_secs(8)),
        Options::default(),
        "HttpTimeout",
    );
    expect_login_kick(result, "multiplayer.disconnect.authservers_down");
}

#[test]
fn a_wrong_challenge_is_a_plaintext_protocol_error() {
    let fake = fake(FakeMode::Online);
    let server = OnlinePlank::start(&fake, Options::default());
    let kicked = runtime()
        .block_on(TestClient::bad_challenge_login(server.addr(), "BadChallenge"))
        // `Err` means the server kicked before the encryption request (W1-D F1 guard); `Ok`
        // proves the request arrived and the client sent `key` with a wrong challenge.
        .expect("the encryption request must arrive before the kick");
    server.shutdown();
    assert_eq!(kicked.state, State::Login);
    assert_eq!(
        kicked.reason,
        "disconnect.genericReason[Internal Exception: Protocol error]"
    );
    assert!(
        has_joined_requests(&fake).is_empty(),
        "the challenge is checked before the session server"
    );
}

// -------------------------------------------------------------------------------------------------
// Signed chat helpers
// -------------------------------------------------------------------------------------------------

fn count(trace: &JoinTrace, id: i32) -> usize {
    trace.in_state(State::Play).filter(|p| p.id == id).count()
}

fn packets(trace: &JoinTrace, id: i32) -> Vec<&plank_testkit::client::Captured> {
    trace.in_state(State::Play).filter(|p| p.id == id).collect()
}

fn player_chats(trace: &JoinTrace) -> Vec<PlayerChat> {
    packets(trace, cb::PLAYER_CHAT)
        .into_iter()
        .map(|packet| decode(packet).unwrap())
        .collect()
}

fn system_chats(trace: &JoinTrace) -> Vec<TextComponent> {
    packets(trace, cb::SYSTEM_CHAT)
        .into_iter()
        .map(|packet| decode::<SystemChat>(packet).unwrap().content)
        .collect()
}

/// Whether a `player_info_update` is an `INITIALIZE_CHAT`-only update.
fn is_initialize_chat(packet: &plank_testkit::client::Captured) -> bool {
    packet.id == cb::PLAYER_INFO_UPDATE
        && packet.body.first() == Some(&(1 << player_info_action::INITIALIZE_CHAT))
}

fn initialize_chats(trace: &JoinTrace) -> Vec<PlayerInfoUpdate> {
    trace
        .in_state(State::Play)
        .filter(|p| is_initialize_chat(p))
        .map(|packet| decode(packet).unwrap())
        .collect()
}

/// The red system message vanilla sends for a dropped chat.
fn red(key: &str) -> TextComponent {
    TextComponent::translatable(key, vec![]).color(TextColor::Named(NamedColor::Red))
}

/// Joins `name` with an encrypted online login (permissive fake: no hash registration).
async fn join(addr: SocketAddr, name: &str) -> Session {
    Session::join_login(addr, name, &encrypted())
        .await
        .unwrap_or_else(|e| panic!("{name} could not join: {e:#}"))
}

/// Polls the status ping until `enforcesSecureChat` is true, which needs
/// `enforce-secure-profile`, proxy online mode and a loaded services key set (D6).
async fn wait_for_services_keys(addr: SocketAddr) {
    let deadline = Instant::now() + WAIT;
    while !enforces_secure_chat(addr).await {
        assert!(
            Instant::now() < deadline,
            "the services key set did not load within {WAIT:?}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn enforces_secure_chat(addr: SocketAddr) -> bool {
    let status = TestClient::status(addr).await.unwrap();
    status.json["enforcesSecureChat"].as_bool().unwrap_or(false)
}

fn play_login_enforces(session: &Session) -> bool {
    let packet = session.trace().first(State::Play, cb::LOGIN).unwrap();
    decode::<play::Login>(packet).unwrap().enforces_secure_chat
}

/// A `chat_session_update` for `name` signed by the fake services key.
fn session_update(name: &str, session_id: Uuid, expires_at: i64) -> ChatSessionUpdate {
    let signer = ChatSigner::fixture();
    let player = FakeServices::profile_uuid(name);
    let signature =
        FakeServices::profile_key_signature(player, expires_at, signer.public_der()).unwrap();
    signer.session_update(session_id, expires_at, &signature)
}

/// Vanilla's last-seen checksum: Java `Arrays.hashCode` per signature, the same reduction over
/// the list, the low byte, 0 mapped to 1. Independent of the server's implementation.
fn last_seen_checksum(signatures: &[MessageSignature]) -> i8 {
    let mut list = 1i32;
    for signature in signatures {
        let mut hash = 1i32;
        for &byte in signature.0.as_slice() {
            hash = hash
                .wrapping_mul(31)
                .wrapping_add(i32::from(i8::from_ne_bytes([byte])));
        }
        list = list.wrapping_mul(31).wrapping_add(hash);
    }
    let low = i8::from_ne_bytes([list.to_le_bytes()[0]]);
    if low == 0 { 1 } else { low }
}

/// A last-seen update: `offset`, the acknowledged window slots and the checksum to send.
fn last_seen_update(offset: i32, bits: &[usize], checksum: i8) -> LastSeenUpdate {
    let mut acknowledged = FixedBitSet::default();
    for &bit in bits {
        acknowledged.set(bit);
    }
    LastSeenUpdate {
        offset: VarInt(offset),
        acknowledged,
        checksum,
    }
}

/// Reads until the session is kicked; returns the kick.
async fn expect_play_kick(session: &mut Session) -> Kicked {
    let error = session
        .pump_until(WAIT, &mut |_| false)
        .await
        .expect_err("the player should have been kicked");
    error
        .downcast_ref::<Kicked>()
        .unwrap_or_else(|| panic!("not a kick: {error:#}"))
        .clone()
}

/// Two online players on a server whose services keys are loaded; each has seen the other's
/// tab list entry.
async fn two_players(addr: SocketAddr, first: &str, second: &str) -> (Session, Session) {
    wait_for_services_keys(addr).await;
    let mut alpha = join(addr, first).await;
    let mut bravo = join(addr, second).await;
    for session in [&mut alpha, &mut bravo] {
        assert!(
            session
                .pump_until(WAIT, &mut |t| count(t, cb::PLAYER_INFO_UPDATE) >= 2)
                .await
                .unwrap()
        );
    }
    (alpha, bravo)
}

/// Sends a session for `name` and waits until both players saw its `INITIALIZE_CHAT`.
async fn start_chat_session(
    sender: &mut Session,
    other: &mut Session,
    name: &str,
    session_id: Uuid,
    expires_at: i64,
) {
    sender
        .send(&session_update(name, session_id, expires_at))
        .await
        .unwrap();
    for session in [sender, other] {
        assert!(
            session
                .pump_until(WAIT, &mut |t| !initialize_chats(t).is_empty())
                .await
                .unwrap(),
            "no INITIALIZE_CHAT for {name}"
        );
    }
}

fn signature_of(chat: &Chat) -> MessageSignature {
    chat.signature.clone().expect("a signed chat")
}

// -------------------------------------------------------------------------------------------------
// Signed chat
// -------------------------------------------------------------------------------------------------

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one ordered scenario: session, first message, acknowledged second message"
)]
fn signed_chat_is_relayed_with_its_signature_and_acknowledgements() {
    let fake = fake(FakeMode::Online);
    let server = OnlinePlank::start(&fake, Options::default());
    let addr = server.addr();
    let alpha_id = FakeServices::profile_uuid("Alpha");
    let signer = ChatSigner::fixture();
    runtime().block_on(async {
        let (mut alpha, mut bravo) = two_players(addr, "Alpha", "Bravo").await;
        assert!(play_login_enforces(&alpha));

        // The session is accepted and announced to everyone, the sender included.
        let session_id = Uuid::from_u128(0x5e55_1011);
        let expires_at = now_ms() + HOUR_MS;
        let update = session_update("Alpha", session_id, expires_at);
        start_chat_session(&mut alpha, &mut bravo, "Alpha", session_id, expires_at).await;
        for session in [&alpha, &bravo] {
            let init = initialize_chats(session.trace());
            assert_eq!(init.len(), 1);
            assert_eq!(init[0].entries.len(), 1);
            assert_eq!(init[0].entries[0].profile.id, alpha_id);
            assert_eq!(init[0].entries[0].chat_session, Some(update.0.clone()));
        }

        // First signed message (no acknowledgements).
        let first_ts = now_ms();
        let first = signer
            .signed_chat(alpha_id, session_id, 0, "first signed", first_ts, 11)
            .unwrap();
        let first_signature = signature_of(&first);
        alpha.send(&first).await.unwrap();
        for session in [&mut alpha, &mut bravo] {
            assert!(
                session
                    .pump_until(WAIT, &mut |t| count(t, cb::PLAYER_CHAT) >= 1)
                    .await
                    .unwrap()
            );
        }
        let relayed = &player_chats(bravo.trace())[0];
        assert_eq!(relayed.sender, alpha_id);
        assert_eq!(relayed.index.0, 0);
        assert_eq!(relayed.signature, Some(first_signature.clone()));
        assert_eq!(relayed.body.content, "first signed");
        assert_eq!(relayed.body.timestamp, first_ts);
        assert_eq!(relayed.body.salt, 11);
        assert!(relayed.body.last_seen.is_empty());
        // INITIALIZE_CHAT reached the receiver before the sender's first signed message.
        let position = |pred: &dyn Fn(&plank_testkit::client::Captured) -> bool| {
            bravo.trace().packets.iter().position(pred).unwrap()
        };
        assert!(
            position(&is_initialize_chat)
                < position(&|p| p.state == State::Play && p.id == cb::PLAYER_CHAT)
        );

        // Second message: Alpha acknowledges the first one (it received its own message, so it
        // is tracked): one new message since the last update (offset 1), the newest window slot
        // (bit 19) and the checksum of the reconstructed list.
        let seen = vec![first_signature.clone()];
        let ack = last_seen_update(1, &[19], last_seen_checksum(&seen));
        let second = signer
            .signed_chat_with_last_seen(
                alpha_id,
                session_id,
                1,
                "second signed",
                now_ms(),
                22,
                &seen,
                ack,
            )
            .unwrap();
        let second_signature = signature_of(&second);
        alpha.send(&second).await.unwrap();
        for session in [&mut alpha, &mut bravo] {
            assert!(
                session
                    .pump_until(WAIT, &mut |t| count(t, cb::PLAYER_CHAT) >= 2)
                    .await
                    .unwrap(),
                "the acknowledged message was not relayed"
            );
        }
        let relayed = &player_chats(bravo.trace())[1];
        assert_eq!(relayed.index.0, 1);
        assert_eq!(relayed.signature, Some(second_signature));
        assert_eq!(relayed.body.content, "second signed");
        // Bravo's cache holds the first signature, so it is packed as cache id 0.
        assert_eq!(relayed.body.last_seen, vec![PackedSignature::Id(0)]);

        // No red message for anyone.
        for session in [&alpha, &bravo] {
            assert!(
                !system_chats(session.trace())
                    .iter()
                    .any(|text| text.to_plain_string().starts_with("chat.disabled")),
                "{:?}",
                system_chats(session.trace())
            );
        }
    });
    server.shutdown();
}

#[test]
fn a_tampered_signature_is_dropped_with_a_red_message_and_breaks_the_chain() {
    let fake = fake(FakeMode::Online);
    let server = OnlinePlank::start(&fake, Options::default());
    let addr = server.addr();
    let alpha_id = FakeServices::profile_uuid("Tamper");
    let signer = ChatSigner::fixture();
    runtime().block_on(async {
        let (mut alpha, mut bravo) = two_players(addr, "Tamper", "Witness").await;
        let session_id = Uuid::from_u128(0x7a3e);
        start_chat_session(
            &mut alpha,
            &mut bravo,
            "Tamper",
            session_id,
            now_ms() + HOUR_MS,
        )
        .await;

        let mut tampered = signer
            .signed_chat(alpha_id, session_id, 0, "tampered", now_ms(), 1)
            .unwrap();
        if let Some(signature) = tampered.signature.as_mut() {
            signature.0[0] ^= 0x01;
        }
        alpha.send(&tampered).await.unwrap();
        let invalid = red("chat.disabled.invalid_signature");
        assert!(
            alpha
                .pump_until(WAIT, &mut |t| system_chats(t).contains(&invalid))
                .await
                .unwrap()
        );

        // The chain is broken now: even a correctly signed next message is refused.
        let valid = signer
            .signed_chat(alpha_id, session_id, 0, "after tamper", now_ms(), 2)
            .unwrap();
        alpha.send(&valid).await.unwrap();
        let broken = red("chat.disabled.chain_broken");
        assert!(
            alpha
                .pump_until(WAIT, &mut |t| system_chats(t).contains(&broken))
                .await
                .unwrap()
        );

        // Neither message reached anyone, and nobody was kicked (pump_for errors on a kick).
        bravo.pump_for(QUIET).await.unwrap();
        alpha.pump_for(QUIET).await.unwrap();
        assert_eq!(count(bravo.trace(), cb::PLAYER_CHAT), 0);
        assert_eq!(count(alpha.trace(), cb::PLAYER_CHAT), 0);
    });
    server.shutdown();
}

#[test]
fn acknowledgement_and_last_seen_failures_kick() {
    let fake = fake(FakeMode::Online);
    let server = OnlinePlank::start(&fake, Options::default());
    let addr = server.addr();
    runtime().block_on(async {
        wait_for_services_keys(addr).await;
        let kick = "multiplayer.disconnect.chat_validation_failed";

        // chat_ack skipping a message that was never sent.
        let mut ack = join(addr, "AckOffset").await;
        ack.send(&ChatAck { offset: VarInt(1) }).await.unwrap();
        assert_eq!(expect_play_kick(&mut ack).await.reason, kick);

        // A chat acknowledging an empty window slot.
        let mut bit = join(addr, "AckEmptySlot").await;
        bit.send(&unsigned_chat("hi", last_seen_update(0, &[0], 0)))
            .await
            .unwrap();
        assert_eq!(expect_play_kick(&mut bit).await.reason, kick);

        // A chat whose checksum does not match the (empty) reconstructed list.
        let mut sum = join(addr, "AckChecksum").await;
        sum.send(&unsigned_chat("hi", last_seen_update(0, &[], 2)))
            .await
            .unwrap();
        assert_eq!(expect_play_kick(&mut sum).await.reason, kick);
    });
    server.shutdown();
}

fn unsigned_chat(text: &str, last_seen: LastSeenUpdate) -> Chat {
    Chat {
        message: BoundedString(text.to_owned()),
        timestamp: now_ms(),
        salt: 0,
        signature: None,
        last_seen,
    }
}

#[test]
fn an_expired_profile_key_is_announced_without_a_session_and_refuses_signed_chat() {
    let fake = fake(FakeMode::Online);
    let server = OnlinePlank::start(&fake, Options::default());
    let addr = server.addr();
    let alpha_id = FakeServices::profile_uuid("Expired");
    let signer = ChatSigner::fixture();
    runtime().block_on(async {
        let (mut alpha, mut bravo) = two_players(addr, "Expired", "Observer").await;
        // Vanilla does not check expiry when the session arrives; the entry just carries no
        // session, and signed messages from it are refused.
        let session_id = Uuid::from_u128(0xe1);
        start_chat_session(
            &mut alpha,
            &mut bravo,
            "Expired",
            session_id,
            now_ms() - 60_000,
        )
        .await;
        let init = initialize_chats(bravo.trace());
        assert_eq!(init[0].entries[0].profile.id, alpha_id);
        assert_eq!(init[0].entries[0].chat_session, None);

        let chat = signer
            .signed_chat(alpha_id, session_id, 0, "too late", now_ms(), 3)
            .unwrap();
        alpha.send(&chat).await.unwrap();
        let expired = red("chat.disabled.expiredProfileKey");
        assert!(
            alpha
                .pump_until(WAIT, &mut |t| system_chats(t).contains(&expired))
                .await
                .unwrap()
        );
        bravo.pump_for(QUIET).await.unwrap();
        assert_eq!(count(bravo.trace(), cb::PLAYER_CHAT), 0);
    });
    server.shutdown();
}

#[test]
fn a_replacement_key_that_expires_earlier_is_kicked() {
    let fake = fake(FakeMode::Online);
    let server = OnlinePlank::start(&fake, Options::default());
    let addr = server.addr();
    runtime().block_on(async {
        let (mut alpha, mut bravo) = two_players(addr, "Shorter", "Viewer").await;
        let first = now_ms() + 2 * HOUR_MS;
        start_chat_session(&mut alpha, &mut bravo, "Shorter", Uuid::from_u128(1), first).await;
        alpha
            .send(&session_update(
                "Shorter",
                Uuid::from_u128(2),
                first - HOUR_MS,
            ))
            .await
            .unwrap();
        assert_eq!(
            expect_play_kick(&mut alpha).await.reason,
            "multiplayer.disconnect.expired_public_key"
        );
    });
    server.shutdown();
}

#[test]
fn a_session_with_an_invalid_services_signature_is_kicked() {
    let fake = fake(FakeMode::Online);
    let server = OnlinePlank::start(&fake, Options::default());
    let addr = server.addr();
    runtime().block_on(async {
        wait_for_services_keys(addr).await;
        let mut player = join(addr, "Forger").await;
        // Signed for another player's UUID: the services signature does not cover this one.
        let signer = ChatSigner::fixture();
        let expires_at = now_ms() + HOUR_MS;
        let signature = FakeServices::profile_key_signature(
            FakeServices::profile_uuid("Somebody"),
            expires_at,
            signer.public_der(),
        )
        .unwrap();
        player
            .send(&signer.session_update(Uuid::from_u128(9), expires_at, &signature))
            .await
            .unwrap();
        assert_eq!(
            expect_play_kick(&mut player).await.reason,
            "multiplayer.disconnect.invalid_public_key_signature"
        );
    });
    server.shutdown();
}

#[test]
fn unavailable_services_keys_strip_signatures_without_kicking() {
    let fake = fake(FakeMode::KeysUnavailable);
    let server = OnlinePlank::start(&fake, Options::default());
    let addr = server.addr();
    let alpha_id = FakeServices::profile_uuid("NoKeys");
    let signer = ChatSigner::fixture();
    runtime().block_on(async {
        // Online logins still work; wait until the key fetch has failed at least once.
        let deadline = Instant::now() + WAIT;
        while fake.requests_for("/publickeys") == 0 {
            assert!(Instant::now() < deadline, "the key set was never fetched");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let mut alpha = join(addr, "NoKeys").await;
        let mut bravo = join(addr, "Listener").await;
        assert!(!enforces_secure_chat(addr).await, "no keys, no enforcement");
        assert!(!play_login_enforces(&alpha));
        assert!(
            bravo
                .pump_until(WAIT, &mut |t| count(t, cb::PLAYER_INFO_UPDATE) >= 2)
                .await
                .unwrap()
        );

        // The session is ignored (vanilla warns), so no INITIALIZE_CHAT and no kick.
        let session_id = Uuid::from_u128(0x0c);
        alpha
            .send(&session_update("NoKeys", session_id, now_ms() + HOUR_MS))
            .await
            .unwrap();
        let chat = signer
            .signed_chat(alpha_id, session_id, 0, "unsigned now", now_ms(), 4)
            .unwrap();
        alpha.send(&chat).await.unwrap();
        assert!(
            bravo
                .pump_until(WAIT, &mut |t| count(t, cb::PLAYER_CHAT) >= 1)
                .await
                .unwrap()
        );
        let relayed = &player_chats(bravo.trace())[0];
        assert_eq!(relayed.sender, alpha_id);
        assert_eq!(relayed.signature, None, "the signature is stripped");
        assert_eq!(relayed.body.content, "unsigned now");
        alpha.pump_for(QUIET).await.unwrap();
        assert!(initialize_chats(alpha.trace()).is_empty());
        assert!(initialize_chats(bravo.trace()).is_empty());
    });
    server.shutdown();
}

#[test]
fn enforced_secure_chat_is_advertised_and_refuses_unsigned_chat() {
    let fake = fake(FakeMode::Online);
    let server = OnlinePlank::start(&fake, Options::default());
    let addr = server.addr();
    runtime().block_on(async {
        wait_for_services_keys(addr).await;
        let mut player = join(addr, "Unsigned").await;
        assert!(play_login_enforces(&player));
        player
            .send(&unsigned_chat("plain", LastSeenUpdate::default()))
            .await
            .unwrap();
        let missing = red("chat.disabled.missingProfileKey");
        assert!(
            player
                .pump_until(WAIT, &mut |t| system_chats(t).contains(&missing))
                .await
                .unwrap()
        );
        assert_eq!(count(player.trace(), cb::PLAYER_CHAT), 0);
    });
    server.shutdown();
}

#[test]
fn without_enforce_secure_profile_the_flag_stays_false() {
    let fake = fake(FakeMode::Online);
    let options = Options {
        enforce_secure_profile: false,
        ..Options::default()
    };
    let server = OnlinePlank::start(&fake, options);
    let addr = server.addr();
    runtime().block_on(async {
        // Let the key set load (the flag would be true with enforcement on).
        let deadline = Instant::now() + WAIT;
        while !fake
            .requests()
            .iter()
            .any(|r| r.path == "/publickeys" && r.status == 200)
        {
            assert!(Instant::now() < deadline, "the key set was never fetched");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(!enforces_secure_chat(addr).await);
        let mut player = join(addr, "Relaxed").await;
        assert!(!play_login_enforces(&player));
        // Unsigned chat is relayed (no red message).
        player
            .send(&unsigned_chat("plain", LastSeenUpdate::default()))
            .await
            .unwrap();
        assert!(
            player
                .pump_until(WAIT, &mut |t| count(t, cb::PLAYER_CHAT) >= 1)
                .await
                .unwrap()
        );
        assert_eq!(player_chats(player.trace())[0].signature, None);
    });
    server.shutdown();
}
