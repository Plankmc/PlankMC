//! M5 W2-2: online-mode login on Plank and on a throwaway Paper 26.3, both pointed at the same
//! fake Minecraft services (M5 design D15, D18).
//!
//! One [`FakeServices`] is bound on `0.0.0.0` at a fixed port for the whole test: Paper's
//! throwaway shares the host's network ([`PaperProps::with_discovery`]) and reaches it as
//! `127.0.0.1:<port>` (discovery URL through `JVM_DD_OPTS` with the colon separator), as Plank
//! does. Each case restarts the
//! fake on that port with the case's [`FakeMode`] before each server's login, so a delayed fault
//! answer for one server never stalls the other, and the discovery URL both servers hold stays
//! valid. Paper fetches discovery lazily at the first login, so the fake only has to run before
//! that login.
//!
//! Compared per case: the `login_finished` profile (UUID, name, properties) or the exact kick
//! text, and the `hasJoined` query (`username`, `serverId` equal to the hash the client computed,
//! `ip` present only with `prevent-proxy-connections`). The Paper build is printed.

#![cfg(feature = "docker")]
// Test code: panicking on failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]

use std::net::SocketAddr;
use std::path::Path;
use std::time::{Duration, Instant};

use plank_app::ServerSettings;
use plank_config::PlankConfig;
use plank_protocol::State;
use plank_protocol::ids_26_3::login::clientbound as login_cb;
use plank_protocol::packets::login;
use plank_server::RunningServer;
use plank_testkit::auth_server::{FakeMode, FakeRequest, FakeServices};
use plank_testkit::client::{JoinTrace, KnownPacks, LoginOptions, TestClient, decode};
use plank_testkit::harness::{TempWorld, launch_config_with, reference_settings, reference_world};
use plank_testkit::paper::{DOCKER_HOST, PaperProps, ThrowawayPaper};
use plank_types::GameProfile;

const VIEW_DISTANCE: u8 = 4;
const HAS_JOINED: &str = "/session/minecraft/hasJoined";

/// Longer than both servers' session read timeout (authlib and Plank: 5 s), shorter than the
/// 30 s login deadline: the "slow services" case ends in `authservers_down`, not `slow_login`.
const SLOW_SERVICES: Duration = Duration::from_secs(20);

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

// ---------------------------------------------------------------------------------------------
// Fake services on a fixed port
// ---------------------------------------------------------------------------------------------

/// The fake services, restartable on the same port with another mode.
struct FakeSlot {
    port: u16,
    fake: Option<FakeServices>,
}

impl FakeSlot {
    fn new() -> Self {
        let fake = FakeServices::start(SocketAddr::from(([0, 0, 0, 0], 0)), FakeMode::Online)
            .expect("starting the fake services on 0.0.0.0");
        Self {
            port: fake.address().port(),
            fake: Some(fake),
        }
    }

    /// Stops the current fake (interrupting a pending fault) and serves `mode` on the same port.
    fn restart(&mut self, mode: FakeMode) -> &FakeServices {
        drop(self.fake.take());
        let bind = SocketAddr::from(([0, 0, 0, 0], self.port));
        let deadline = Instant::now() + Duration::from_secs(10);
        let fake = loop {
            match FakeServices::start(bind, mode) {
                Ok(fake) => break fake,
                Err(_) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(100));
                }
                Err(e) => panic!("rebinding the fake services on {bind}: {e:#}"),
            }
        };
        self.fake.insert(fake)
    }

    fn fake(&self) -> &FakeServices {
        self.fake.as_ref().expect("fake services running")
    }

    /// The discovery URL a Paper container uses.
    fn paper_discovery(&self) -> String {
        self.fake()
            .url_for_host(&format!("{DOCKER_HOST}:{}", self.port), "/minecraft/client")
    }

    /// The discovery URL the in-process Plank uses.
    fn plank_discovery(&self) -> String {
        self.fake().discovery_url()
    }
}

// ---------------------------------------------------------------------------------------------
// Servers
// ---------------------------------------------------------------------------------------------

fn start_paper(slot: &FakeSlot, prevent_proxy_connections: bool) -> ThrowawayPaper {
    let empty = tempfile::tempdir().unwrap();
    let mut props = PaperProps::flat(VIEW_DISTANCE)
        .with_env("ONLINE_MODE", "TRUE")
        .with_discovery(&slot.paper_discovery());
    if prevent_proxy_connections {
        props = props.with("prevent-proxy-connections", "true");
    }
    let paper = ThrowawayPaper::start(&empty.path().join("new"), &props).unwrap();
    println!("Paper build: {}", paper.build());
    paper.rcon("gamerule spawn_monsters false").unwrap();
    paper
}

/// An online-mode Plank pointed at the fake, with Paper's `prevent-proxy-connections` switch.
struct OnlinePlank {
    server: Option<RunningServer>,
    _world: TempWorld,
}

impl OnlinePlank {
    fn start(slot: &FakeSlot, prevent_proxy_connections: bool) -> Self {
        let world = TempWorld::empty().unwrap();
        let settings = ServerSettings {
            online_mode: true,
            proxy_online_mode: true,
            view_distance: VIEW_DISTANCE,
            simulation_distance: VIEW_DISTANCE,
            ..reference_settings()
        };
        let mut plank = PlankConfig::default();
        plank.auth.discovery_url = Some(slot.plank_discovery());
        let mut config = launch_config_with(
            &world,
            settings,
            reference_world(Path::new("unused")),
            None,
            plank,
        )
        .unwrap();
        config.net.prevent_proxy_connections = prevent_proxy_connections;
        let server = plank_server::launch(config).unwrap();
        Self {
            server: Some(server),
            _world: world,
        }
    }

    fn addr(&self) -> SocketAddr {
        self.server.as_ref().unwrap().local_addr()
    }
}

impl Drop for OnlinePlank {
    fn drop(&mut self) {
        if let Some(server) = self.server.take() {
            server.shutdown();
        }
    }
}

// ---------------------------------------------------------------------------------------------
// One login and what it shows
// ---------------------------------------------------------------------------------------------

/// What one encrypted login showed, comparable between the servers.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Observed {
    /// The `login_finished` profile, or the error (`login refused: <reason>` for a kick).
    outcome: Result<GameProfile, String>,
    /// Whether the client computed a server hash (an encryption request arrived).
    encrypted: bool,
    /// `hasJoined` requests: (`username`, `serverId` equals the client's hash, `ip` present).
    has_joined: Vec<(Option<String>, bool, bool)>,
}

fn profile_of(trace: &JoinTrace) -> GameProfile {
    let packet = trace
        .first(State::Login, login_cb::LOGIN_FINISHED)
        .expect("login_finished");
    decode::<login::LoginFinished>(packet)
        .expect("decode login_finished")
        .profile
}

/// Restarts the fake with `mode`, logs in as `name` with encryption and records the outcome and
/// the fake's `hasJoined` log. In `Online` mode the fake is strict: it only confirms the hash the
/// client computed from the server's encryption request.
fn login(slot: &mut FakeSlot, mode: FakeMode, addr: SocketAddr, name: &str) -> Observed {
    let fake = slot.restart(mode);
    let options = LoginOptions::encrypted(addr.ip().to_string());
    let mut hash: Option<String> = None;
    let result = runtime().block_on(TestClient::join_with_login_observed(
        addr,
        name,
        1,
        KnownPacks::Echo,
        &options,
        |observation| {
            fake.expect_server_hash(observation.server_hash.clone());
            hash = Some(observation.server_hash.clone());
        },
    ));
    let mut requests: Vec<FakeRequest> = fake
        .requests()
        .into_iter()
        .filter(|r| r.path == HAS_JOINED)
        .collect();
    // The JVM's HTTP client silently retries an idempotent GET once when the server closes the
    // connection, so Paper sends the same `hasJoined` twice in the "closed" case; Plank sends
    // it once (known difference). Identical consecutive requests count once.
    requests.dedup_by(|a, b| a.query == b.query);
    Observed {
        outcome: result
            .map(|trace| profile_of(&trace))
            .map_err(|e| format!("{e}")),
        encrypted: hash.is_some(),
        has_joined: requests
            .iter()
            .map(|r| {
                (
                    r.parameter("username"),
                    hash.is_some() && r.parameter("serverId") == hash,
                    r.parameter("ip").is_some(),
                )
            })
            .collect(),
    }
}

/// Runs `cases` (mode, name) against `addr`, one login each.
fn run_cases(slot: &mut FakeSlot, addr: SocketAddr, cases: &[(FakeMode, &str)]) -> Vec<Observed> {
    cases
        .iter()
        .map(|&(mode, name)| login(slot, mode, addr, name))
        .collect()
}

fn expected_profile(name: &str) -> GameProfile {
    GameProfile {
        id: FakeServices::profile_uuid(name),
        name: name.to_owned(),
        properties: vec![FakeServices::textures_property()],
    }
}

fn kick(reason: &str) -> Result<GameProfile, String> {
    Err(format!("login refused: {reason}"))
}

// ---------------------------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------------------------

#[test]
#[ignore = "starts a throwaway Paper in Docker; run with --run-ignored all"]
fn online_login_matches_paper() {
    let cases: [(FakeMode, &str); 5] = [
        (FakeMode::Online, "OnlineUser"),
        (FakeMode::Unverified, "Unverified"),
        (FakeMode::ServerError, "ServicesDown"),
        (FakeMode::Closed, "ServicesGone"),
        (FakeMode::Timeout(SLOW_SERVICES), "SlowServices"),
    ];
    let mut slot = FakeSlot::new();

    let paper = start_paper(&slot, false);
    let on_paper = run_cases(&mut slot, paper.addr(), &cases);
    let bad_challenge_paper = runtime()
        .block_on(TestClient::bad_challenge_login(
            paper.addr(),
            "BadChallenge",
        ))
        .map(|kick| translation_key(&kick.reason))
        .map_err(|e| format!("{e}"));
    drop(paper);

    let plank = OnlinePlank::start(&slot, false);
    let on_plank = run_cases(&mut slot, plank.addr(), &cases);
    let bad_challenge_plank = runtime()
        .block_on(TestClient::bad_challenge_login(
            plank.addr(),
            "BadChallenge",
        ))
        .map(|kick| translation_key(&kick.reason))
        .map_err(|e| format!("{e}"));
    drop(plank);

    for ((case, paper), plank) in cases.iter().zip(&on_paper).zip(&on_plank) {
        assert_eq!(paper, plank, "case {case:?}: Paper vs Plank");
    }

    // What both showed, pinned so a shared regression is caught too.
    let [online, unverified, down, closed, slow] = &on_paper[..] else {
        unreachable!()
    };
    assert_eq!(online.outcome, Ok(expected_profile("OnlineUser")));
    assert_eq!(
        unverified.outcome,
        kick("multiplayer.disconnect.unverified_username")
    );
    for case in [down, closed, slow] {
        assert_eq!(
            case.outcome,
            kick("multiplayer.disconnect.authservers_down")
        );
    }
    for (observed, (_, name)) in on_paper.iter().zip(&cases) {
        assert!(observed.encrypted, "{name}: no encryption request");
        if *name == "SlowServices" {
            // The fake logs a request only once it answers, which can be after the client gave
            // up; at most one request then.
            assert!(
                observed.has_joined.len() <= 1,
                "{name}: {:?}",
                observed.has_joined
            );
            continue;
        }
        // Exactly one session check per login, with the client's hash and without `ip`.
        assert_eq!(
            observed.has_joined,
            [(Some((*name).to_owned()), true, false)],
            "{name}: hasJoined query"
        );
    }

    // The challenge check: the class name inside `Internal Exception: ...` is a known
    // difference; the client compares the translation key only.
    assert_eq!(bad_challenge_paper, bad_challenge_plank);
    assert_eq!(
        bad_challenge_paper.as_deref(),
        Ok("disconnect.genericReason")
    );
}

#[test]
#[ignore = "starts a throwaway Paper in Docker; run with --run-ignored all"]
fn prevent_proxy_connections_sends_the_ip() {
    let mut slot = FakeSlot::new();

    let paper = start_paper(&slot, true);
    let on_paper = login(&mut slot, FakeMode::Online, paper.addr(), "ProxyCheck");
    drop(paper);

    let plank = OnlinePlank::start(&slot, true);
    let on_plank = login(&mut slot, FakeMode::Online, plank.addr(), "ProxyCheck");
    drop(plank);

    // The `ip` value differs by construction when Paper is not on the host network; here both
    // name 127.0.0.1, and only its presence is compared.
    assert_eq!(on_paper, on_plank);
    assert_eq!(on_paper.outcome, Ok(expected_profile("ProxyCheck")));
    assert_eq!(
        on_paper.has_joined,
        [(Some("ProxyCheck".to_owned()), true, true)]
    );
}

/// The translation key of a rendered kick reason (`key[args]` → `key`): the Java exception text
/// inside `Internal Exception: ...` is a known difference.
fn translation_key(reason: &str) -> String {
    reason.split('[').next().unwrap_or(reason).to_owned()
}
