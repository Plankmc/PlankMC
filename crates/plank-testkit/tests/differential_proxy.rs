//! M5 W2-2: Velocity modern forwarding and `BungeeCord` legacy forwarding on Plank and on a
//! throwaway Paper 26.3 configured the same way (M5 design D9-D13).
//!
//! The test client impersonates the proxy: it answers Velocity's `velocity:player_info` query
//! with precomputed bodies (the same vectors as `proxy_e2e.rs`, HMAC-SHA256 with the shared test
//! secret) or writes the `BungeeCord` suffix into the handshake host. Every case runs against
//! one Paper and one in-process Plank per proxy and the outcomes are compared: the
//! `login_finished` profile, or the exact login kick text. The forwarded address is compared
//! through each server's `logged in` line. The Paper build is printed.

#![cfg(feature = "docker")]
// Test code: panicking on failure is the point, and the HMAC vectors are fixed.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]

use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use plank_config::{EffectiveSettings, PlankConfig, ignored_settings};
use plank_data::game_version::GameVersion;
use plank_protocol::State;
use plank_protocol::ids_26_3::login::clientbound as login_cb;
use plank_protocol::packets::login;
use plank_testkit::client::{
    JoinTrace, Kicked, LoginOptions, TestClient, VelocityAnswer, decode, proxy_v1_header,
    proxy_v2_header, proxy_v2_local_header,
};
use plank_testkit::harness::{
    PAPER_26_4_CONTAINER, PlankUnderTest, TempWorld, ensure_paper, ensure_paper_26_4,
    reference_settings, reference_world, start_plank_with,
};
use plank_testkit::paper::{
    PaperProps, REFERENCE_CONTAINER, ThrowawayExtras, ThrowawayPaper, docker,
};
use plank_types::{GameProfile, ProfileProperty, offline_uuid};
use tracing_subscriber::fmt::MakeWriter;
use uuid::Uuid;

const VIEW_DISTANCE: u8 = 4;
/// How long a `logged in` line may take to reach a server's log (Paper writes it
/// asynchronously).
const LOG_WAIT: Duration = Duration::from_secs(30);
const VELOCITY_SECRET: &str = "plank-proxy-e2e-secret";
const VELOCITY_NAME: &str = "VelocityUser";
const VELOCITY_ADDRESS: &str = "203.0.113.7";
const BUNGEE_ADDRESS: &str = "203.0.113.9";
const BUNGEE_HELLO: &str = "BungeeHello";
const BUNGEE_UUID: &str = "22222222222242228222222222222222";
/// A UUID no earlier case used: Paper reuses the properties it saw for a UUID in an earlier
/// login, so the three-part case needs a fresh one to show what a three-part host carries.
/// The case whose result differs on purpose (see [`compare`]).
const HOSTNAME_CASE: &str = "hostname instead of an address";
const BUNGEE_THREE_UUID: &str = "33333333333343338333333333333333";
/// One valid property and one whose name fails Spigot's `\w{0,16}` filter.
const BUNGEE_PROPERTIES_JSON: &str = concat!(
    r#"[{"name":"textures","value":"bungee-textures-value","#,
    r#""signature":"bungee-textures-signature"},{"name":"bad-name","value":"dropped"}]"#
);

// Velocity bodies (copied from `proxy_e2e.rs`; the testkit has no HMAC dependency). Layout:
//   VarInt(version) || String("203.0.113.7") || UUID(11111111-1111-4111-8111-111111111111)
//   || String("VelocityUser") || VarInt(1)
//   || String("textures") || String("velocity-textures-value")
//   || true || String("velocity-textures-signature")
// The prefix is HMAC-SHA256(key = "plank-proxy-e2e-secret", body).
const VELOCITY_V1_PAYLOAD: &[u8] = &[
    0xa2, 0xa7, 0xea, 0xb6, 0x67, 0x63, 0x5c, 0xb5, 0xcd, 0x8d, 0x51, 0x75, 0x80, 0x12, 0x63, 0x2b,
    0x15, 0xe4, 0x96, 0x83, 0x03, 0xd9, 0xce, 0x1d, 0x49, 0x06, 0x9a, 0x7c, 0x4c, 0x3d, 0xe7, 0xd6,
    0x01, 0x0b, 0x32, 0x30, 0x33, 0x2e, 0x30, 0x2e, 0x31, 0x31, 0x33, 0x2e, 0x37, 0x11, 0x11, 0x11,
    0x11, 0x11, 0x11, 0x41, 0x11, 0x81, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0c, 0x56, 0x65,
    0x6c, 0x6f, 0x63, 0x69, 0x74, 0x79, 0x55, 0x73, 0x65, 0x72, 0x01, 0x08, 0x74, 0x65, 0x78, 0x74,
    0x75, 0x72, 0x65, 0x73, 0x17, 0x76, 0x65, 0x6c, 0x6f, 0x63, 0x69, 0x74, 0x79, 0x2d, 0x74, 0x65,
    0x78, 0x74, 0x75, 0x72, 0x65, 0x73, 0x2d, 0x76, 0x61, 0x6c, 0x75, 0x65, 0x01, 0x1b, 0x76, 0x65,
    0x6c, 0x6f, 0x63, 0x69, 0x74, 0x79, 0x2d, 0x74, 0x65, 0x78, 0x74, 0x75, 0x72, 0x65, 0x73, 0x2d,
    0x73, 0x69, 0x67, 0x6e, 0x61, 0x74, 0x75, 0x72, 0x65,
];

const VELOCITY_V4_PAYLOAD: &[u8] = &[
    0xc1, 0xcb, 0x20, 0x40, 0x1e, 0xd0, 0x27, 0xac, 0xa0, 0xae, 0x60, 0x25, 0x4e, 0x92, 0xfd, 0x9c,
    0x72, 0xca, 0x21, 0xef, 0x1b, 0x50, 0x08, 0x80, 0xd9, 0xa6, 0xd3, 0x98, 0x9e, 0xe2, 0x30, 0xc4,
    0x04, 0x0b, 0x32, 0x30, 0x33, 0x2e, 0x30, 0x2e, 0x31, 0x31, 0x33, 0x2e, 0x37, 0x11, 0x11, 0x11,
    0x11, 0x11, 0x11, 0x41, 0x11, 0x81, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0c, 0x56, 0x65,
    0x6c, 0x6f, 0x63, 0x69, 0x74, 0x79, 0x55, 0x73, 0x65, 0x72, 0x01, 0x08, 0x74, 0x65, 0x78, 0x74,
    0x75, 0x72, 0x65, 0x73, 0x17, 0x76, 0x65, 0x6c, 0x6f, 0x63, 0x69, 0x74, 0x79, 0x2d, 0x74, 0x65,
    0x78, 0x74, 0x75, 0x72, 0x65, 0x73, 0x2d, 0x76, 0x61, 0x6c, 0x75, 0x65, 0x01, 0x1b, 0x76, 0x65,
    0x6c, 0x6f, 0x63, 0x69, 0x74, 0x79, 0x2d, 0x74, 0x65, 0x78, 0x74, 0x75, 0x72, 0x65, 0x73, 0x2d,
    0x73, 0x69, 0x67, 0x6e, 0x61, 0x74, 0x75, 0x72, 0x65,
];

const VELOCITY_V5_PAYLOAD: &[u8] = &[
    0xa6, 0xbe, 0x45, 0x51, 0xf4, 0x3a, 0x5c, 0x30, 0xfa, 0x1c, 0x1d, 0x1f, 0x17, 0x1e, 0x54, 0x8d,
    0xd2, 0x4a, 0x20, 0x42, 0x49, 0xb1, 0xd5, 0xd4, 0xfc, 0x02, 0xd3, 0x94, 0x95, 0x3e, 0x36, 0x41,
    0x05, 0x0b, 0x32, 0x30, 0x33, 0x2e, 0x30, 0x2e, 0x31, 0x31, 0x33, 0x2e, 0x37, 0x11, 0x11, 0x11,
    0x11, 0x11, 0x11, 0x41, 0x11, 0x81, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0c, 0x56, 0x65,
    0x6c, 0x6f, 0x63, 0x69, 0x74, 0x79, 0x55, 0x73, 0x65, 0x72, 0x01, 0x08, 0x74, 0x65, 0x78, 0x74,
    0x75, 0x72, 0x65, 0x73, 0x17, 0x76, 0x65, 0x6c, 0x6f, 0x63, 0x69, 0x74, 0x79, 0x2d, 0x74, 0x65,
    0x78, 0x74, 0x75, 0x72, 0x65, 0x73, 0x2d, 0x76, 0x61, 0x6c, 0x75, 0x65, 0x01, 0x1b, 0x76, 0x65,
    0x6c, 0x6f, 0x63, 0x69, 0x74, 0x79, 0x2d, 0x74, 0x65, 0x78, 0x74, 0x75, 0x72, 0x65, 0x73, 0x2d,
    0x73, 0x69, 0x67, 0x6e, 0x61, 0x74, 0x75, 0x72, 0x65,
];

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

// ---------------------------------------------------------------------------------------------
// Cases
// ---------------------------------------------------------------------------------------------

/// One login: a label, the hello name and the client's login options.
struct Case {
    label: &'static str,
    name: &'static str,
    login: LoginOptions,
}

fn velocity(label: &'static str, name: &'static str, answer: VelocityAnswer) -> Case {
    Case {
        label,
        name,
        login: LoginOptions {
            host: "proxy.example.org".to_owned(),
            velocity: Some(answer),
            ..LoginOptions::default()
        },
    }
}

fn bungee(label: &'static str, name: &'static str, suffix: Option<String>) -> Case {
    Case {
        label,
        name,
        login: LoginOptions {
            host: "play.example.org".to_owned(),
            bungee: suffix,
            ..LoginOptions::default()
        },
    }
}

fn velocity_cases() -> Vec<Case> {
    let mut bad_hmac = VELOCITY_V4_PAYLOAD.to_vec();
    bad_hmac[0] ^= 0x01;
    vec![
        velocity(
            "v4",
            "HelloVelocity",
            VelocityAnswer::Payload(VELOCITY_V4_PAYLOAD.to_vec()),
        ),
        velocity(
            "v1",
            "HelloVelocity",
            VelocityAnswer::Payload(VELOCITY_V1_PAYLOAD.to_vec()),
        ),
        // Paper throws `IllegalStateException("Unsupported forwarding version 5, wanted upto
        // 4")`; the client sees the `disconnect.genericReason` key, and the class name inside
        // the argument is a known difference.
        velocity(
            "v5",
            "HelloVelocity",
            VelocityAnswer::Payload(VELOCITY_V5_PAYLOAD.to_vec()),
        ),
        velocity(
            "bad hmac",
            "HelloVelocity",
            VelocityAnswer::Payload(bad_hmac),
        ),
        velocity(
            "missing payload",
            "HelloVelocity",
            VelocityAnswer::NoPayload,
        ),
        velocity(
            "wrong transaction",
            "HelloVelocity",
            VelocityAnswer::WrongTransaction {
                payload: Some(VELOCITY_V4_PAYLOAD.to_vec()),
            },
        ),
        // `proxies.velocity.online-mode: true` validates the hello name.
        velocity(
            "invalid hello name",
            "Bad-Name",
            VelocityAnswer::Payload(VELOCITY_V4_PAYLOAD.to_vec()),
        ),
    ]
}

fn bungee_cases() -> Vec<Case> {
    vec![
        bungee(
            "four parts",
            BUNGEE_HELLO,
            Some(format!(
                "{BUNGEE_ADDRESS}\0{BUNGEE_UUID}\0{BUNGEE_PROPERTIES_JSON}"
            )),
        ),
        bungee(
            "three parts",
            "BungeeThree",
            Some(format!("{BUNGEE_ADDRESS}\0{BUNGEE_THREE_UUID}")),
        ),
        bungee("plain host", BUNGEE_HELLO, None),
        bungee(
            HOSTNAME_CASE,
            BUNGEE_HELLO,
            Some(format!("abc\0{BUNGEE_UUID}")),
        ),
        // `proxies.bungee-cord.online-mode: true` validates the hello name.
        bungee(
            "invalid hello name",
            "Bad-Name",
            Some(format!("{BUNGEE_ADDRESS}\0{BUNGEE_UUID}")),
        ),
    ]
}

/// The `login_finished` profile, or the error text (`login refused: <reason>` for a kick).
fn outcome(result: anyhow::Result<JoinTrace>) -> Result<GameProfile, String> {
    let trace = result.map_err(|e| format!("{e}"))?;
    let packet = trace
        .first(State::Login, login_cb::LOGIN_FINISHED)
        .ok_or("no login_finished")?;
    Ok(decode::<login::LoginFinished>(packet)
        .map_err(|e| format!("{e}"))?
        .profile)
}

fn run_cases(addr: SocketAddr, cases: &[Case]) -> Vec<Result<GameProfile, String>> {
    cases
        .iter()
        .map(|case| {
            outcome(runtime().block_on(TestClient::join_login(addr, case.name, 1, &case.login)))
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------
// Servers
// ---------------------------------------------------------------------------------------------

/// A player whose `logged in` line a test reads, with the address it must show (`None`:
/// whatever the socket's address is).
type Expected<'a> = (&'a str, Option<&'a str>);

/// Reads the log until it has every expected `logged in` line.
fn wait_for_log(server: &str, expected: &[Expected<'_>], read: impl Fn() -> String) -> String {
    let deadline = Instant::now() + LOG_WAIT;
    loop {
        let log = read();
        let missing = expected.iter().find(|(name, ip)| match ip {
            Some(ip) => !logged_in_from(&log, name, ip),
            None => !log.contains(&format!("{name}[/")),
        });
        let Some((name, ip)) = missing else {
            return log;
        };
        assert!(
            Instant::now() < deadline,
            "{server}: waiting for the `logged in` line of {name} from {ip:?}: \
             none within {LOG_WAIT:?}\n{log}"
        );
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Runs `cases` on a throwaway Paper with `props`, returning the outcomes and `latest.log`.
fn on_paper(
    props: &PaperProps,
    cases: &[Case],
    expected: &[Expected<'_>],
) -> (Vec<Result<GameProfile, String>>, String) {
    let empty = tempfile::tempdir().unwrap();
    let paper = ThrowawayPaper::start(&empty.path().join("new"), props).unwrap();
    println!("Paper build: {}", paper.build());
    paper.rcon("gamerule spawn_monsters false").unwrap();
    let outcomes = run_cases(paper.addr(), cases);
    let log = wait_for_log("Paper", expected, || paper.log().unwrap());
    (outcomes, log)
}

/// Runs `cases` on an in-process Plank with `plank`, returning the outcomes and its log.
fn on_plank(
    plank: PlankConfig,
    cases: &[Case],
    expected: &[Expected<'_>],
) -> (Vec<Result<GameProfile, String>>, String) {
    capture(|logs| {
        let server = start(plank);
        let outcomes = run_cases(server.local_addr(), cases);
        wait_for_log("Plank", expected, || logs.text());
        server.shutdown();
        outcomes
    })
}

fn start(plank: PlankConfig) -> PlankUnderTest {
    // `LaunchConfig::from_parts` computes this in production; the harness stores the settings
    // verbatim.
    let mut settings = reference_settings();
    settings.view_distance = VIEW_DISTANCE;
    settings.simulation_distance = VIEW_DISTANCE;
    settings.proxy_online_mode = plank.proxy_online_mode(settings.online_mode);
    start_plank_with(
        TempWorld::empty().unwrap(),
        settings,
        reference_world(Path::new("unused")),
        None,
        plank,
    )
    .unwrap()
}

fn compare(
    cases: &[Case],
    paper: &[Result<GameProfile, String>],
    plank: &[Result<GameProfile, String>],
) {
    for ((case, paper), plank) in cases.iter().zip(paper).zip(plank) {
        if case.label == HOSTNAME_CASE {
            // Known difference: Paper accepts a hostname as the forwarded address (it logs
            // `abc/<unresolved>` and fills properties it saw for that UUID earlier); Plank
            // requires an IP literal, so IP bans and logs always see an address.
            assert!(paper.is_ok(), "Paper accepts a hostname: {paper:?}");
            assert_eq!(plank, &kick("disconnect.genericReason"));
            continue;
        }
        assert_eq!(paper, plank, "case {:?}: Paper vs Plank", case.label);
    }
}

fn kick(reason: &str) -> Result<GameProfile, String> {
    Err(format!("login refused: {reason}"))
}

/// Whether a server log has the `logged in` line of `name` with the forwarded address,
/// however the address is spelled (Java writes an IPv6 one in full and in brackets).
fn logged_in_from(log: &str, name: &str, ip: &str) -> bool {
    let wanted: IpAddr = ip.parse().unwrap();
    log.split(&format!("{name}[/")).skip(1).any(|rest| {
        rest.split_once("] logged in")
            .and_then(|(address, _)| address.rsplit_once(':'))
            .is_some_and(|(host, _)| {
                let host = host.trim_start_matches('[').trim_end_matches(']');
                host.parse() == Ok(wanted)
            })
    })
}

#[test]
fn the_logged_address_is_read_however_it_is_spelled() {
    let log = "A[/[2001:db8:0:0:0:0:0:61]:5] logged in\nB[/203.0.113.6:7] logged in";
    assert!(logged_in_from(log, "A", "2001:db8::61"));
    assert!(logged_in_from(log, "B", "203.0.113.6"));
    assert!(!logged_in_from(log, "A", "2001:db8::60"));
    assert!(!logged_in_from(log, "B", "203.0.113.60"));
}

// ---------------------------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------------------------

#[test]
#[ignore = "starts a throwaway Paper in Docker; run with --run-ignored all"]
fn velocity_forwarding_matches_paper() {
    let cases = velocity_cases();
    let expected = [(VELOCITY_NAME, Some(VELOCITY_ADDRESS))];
    let (paper, paper_log) = on_paper(
        &PaperProps::flat(VIEW_DISTANCE).with_velocity(VELOCITY_SECRET, true),
        &cases,
        &expected,
    );
    let mut config = PlankConfig::default();
    config.proxies.velocity.enabled = true;
    config.proxies.velocity.online_mode = true;
    VELOCITY_SECRET.clone_into(&mut config.proxies.velocity.secret);
    let (plank, plank_log) = on_plank(config, &cases, &expected);

    compare(&cases, &paper, &plank);

    let forwarded = GameProfile {
        id: Uuid::parse_str("11111111-1111-4111-8111-111111111111").unwrap(),
        name: VELOCITY_NAME.to_owned(),
        properties: vec![ProfileProperty {
            name: "textures".to_owned(),
            value: "velocity-textures-value".to_owned(),
            signature: Some("velocity-textures-signature".to_owned()),
        }],
    };
    assert_eq!(
        paper,
        [
            Ok(forwarded.clone()),
            Ok(forwarded),
            kick("disconnect.genericReason"),
            kick("Unable to verify player details"),
            kick("This server requires you to connect with Velocity."),
            kick("multiplayer.disconnect.unexpected_query_response"),
            kick("disconnect.genericReason"),
        ]
    );
    for (server, log) in [("Paper", &paper_log), ("Plank", &plank_log)] {
        assert!(
            logged_in_from(log, VELOCITY_NAME, VELOCITY_ADDRESS),
            "{server} did not log the forwarded Velocity address:\n{log}"
        );
    }
}

#[test]
#[ignore = "starts a throwaway Paper in Docker; run with --run-ignored all"]
fn bungee_forwarding_matches_paper() {
    let cases = bungee_cases();
    let expected = [(BUNGEE_HELLO, Some(BUNGEE_ADDRESS))];
    let (paper, paper_log) = on_paper(
        &PaperProps::flat(VIEW_DISTANCE).with_bungee(true),
        &cases,
        &expected,
    );
    let mut config = PlankConfig::default();
    config.proxies.bungee_cord.enabled = true;
    config.proxies.bungee_cord.online_mode = true;
    let (plank, plank_log) = on_plank(config, &cases, &expected);

    compare(&cases, &paper, &plank);

    let uuid = Uuid::parse_str(BUNGEE_UUID).unwrap();
    assert_eq!(
        paper[..3],
        [
            // The name comes from hello; `bad-name` fails the property filter.
            Ok(GameProfile {
                id: uuid,
                name: BUNGEE_HELLO.to_owned(),
                properties: vec![ProfileProperty {
                    name: "textures".to_owned(),
                    value: "bungee-textures-value".to_owned(),
                    signature: Some("bungee-textures-signature".to_owned()),
                }],
            }),
            Ok(GameProfile {
                id: Uuid::parse_str(BUNGEE_THREE_UUID).unwrap(),
                name: "BungeeThree".to_owned(),
                properties: Vec::new(),
            }),
            kick(
                "If you wish to use IP forwarding, please enable it in your BungeeCord config \
                 as well!"
            ),
        ]
    );
    assert_eq!(paper[4], kick("disconnect.genericReason"));
    assert_ne!(uuid, offline_uuid(BUNGEE_HELLO));
    for (server, log) in [("Paper", &paper_log), ("Plank", &plank_log)] {
        assert!(
            logged_in_from(log, BUNGEE_HELLO, BUNGEE_ADDRESS),
            "{server} did not log the forwarded BungeeCord address:\n{log}"
        );
    }
}

// ---------------------------------------------------------------------------------------------
// PROXY protocol
// ---------------------------------------------------------------------------------------------

const PROXY_BANNED_IP: &str = "203.0.113.99";

const BANNED_IPS_JSON: &str = r#"[{"ip":"203.0.113.99","created":"2026-01-01 00:00:00 +0000",
"source":"Server","expires":"forever","reason":"Banned by an operator."}]"#;

/// What a PROXY protocol case should do on both servers.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ProxyExpect {
    /// The login succeeds.
    Login,
    /// The forwarded address is banned and the login is refused.
    Banned,
    /// The connection is closed (malformed header or no forwarded address).
    Closed,
    /// A known difference (`docs/known-differences.md`): Paper keeps the connection open
    /// without an answer until the client gives up, Plank closes it at once.
    HeldByPaper,
}

struct ProxyCase {
    label: &'static str,
    name: &'static str,
    header: Option<Vec<u8>>,
    expect: ProxyExpect,
    /// The forwarded address the server's `logged in` line must show.
    logged_ip: Option<&'static str>,
}

fn forwarded(ip: &str, port: u16) -> SocketAddr {
    SocketAddr::new(ip.parse().unwrap(), port)
}

fn proxy_destination() -> SocketAddr {
    "127.0.0.1:25565".parse().unwrap()
}

fn v1_header(ip: &str, port: u16) -> Vec<u8> {
    proxy_v1_header(forwarded(ip, port), proxy_destination()).unwrap()
}

fn v2_header(ip: &str, port: u16, tlvs: &[u8]) -> Vec<u8> {
    proxy_v2_header(forwarded(ip, port), proxy_destination(), tlvs).unwrap()
}

fn proxy_cases() -> Vec<ProxyCase> {
    let mut cases = accepted_cases();
    cases.extend(closed_cases());
    cases
}

/// Headers both servers accept; the login then shows the forwarded address.
fn accepted_cases() -> Vec<ProxyCase> {
    let v6 = proxy_v2_header(
        forwarded("2001:db8::61", 51002),
        forwarded("2001:db8::1", 25565),
        &[],
    )
    .unwrap();
    let v1_v6 = proxy_v1_header(
        forwarded("2001:db8::60", 51005),
        forwarded("2001:db8::1", 25565),
    )
    .unwrap();
    vec![
        ProxyCase {
            label: "v1 TCP4",
            name: "ProxyV1",
            header: Some(v1_header("203.0.113.60", 51000)),
            expect: ProxyExpect::Login,
            logged_ip: Some("203.0.113.60"),
        },
        ProxyCase {
            label: "v1 TCP6",
            name: "ProxyV1V6",
            header: Some(v1_v6),
            expect: ProxyExpect::Login,
            logged_ip: Some("2001:db8::60"),
        },
        ProxyCase {
            label: "v2 IPv4",
            name: "ProxyV2",
            header: Some(v2_header("203.0.113.61", 51001, &[])),
            expect: ProxyExpect::Login,
            logged_ip: Some("203.0.113.61"),
        },
        ProxyCase {
            label: "v2 IPv6",
            name: "ProxyV6",
            header: Some(v6),
            expect: ProxyExpect::Login,
            logged_ip: Some("2001:db8::61"),
        },
        ProxyCase {
            label: "v2 LOCAL",
            name: "ProxyLocal",
            header: Some(proxy_v2_local_header()),
            expect: ProxyExpect::Login,
            // The socket peer: the Docker bridge address on Paper, loopback on in-process
            // Plank, so it is checked per server below instead of in the shared log loop.
            logged_ip: None,
        },
        ProxyCase {
            label: "v2 TLV",
            name: "ProxyTlv",
            header: Some(v2_header(
                "203.0.113.62",
                51003,
                &[0x04, 0x00, 0x03, b'a', b'b', b'c'],
            )),
            expect: ProxyExpect::Login,
            logged_ip: Some("203.0.113.62"),
        },
        ProxyCase {
            label: "banned forwarded IPv4",
            name: "ProxyBanned",
            header: Some(v1_header(PROXY_BANNED_IP, 51004)),
            expect: ProxyExpect::Banned,
            logged_ip: None,
        },
    ]
}

/// Headers both servers close the connection on, and the missing one.
fn closed_cases() -> Vec<ProxyCase> {
    // A PROXY command with no address family: Netty builds no source address from it.
    let v2_unspec = b"\r\n\r\n\0\r\nQUIT\n\x21\x00\x00\x00".to_vec();
    vec![
        ProxyCase {
            label: "v2 PROXY without a family",
            name: "ProxyUnspec",
            header: Some(v2_unspec),
            expect: ProxyExpect::Closed,
            logged_ip: None,
        },
        ProxyCase {
            label: "no header",
            name: "ProxyMissing",
            header: None,
            expect: ProxyExpect::HeldByPaper,
            logged_ip: None,
        },
        ProxyCase {
            label: "garbage header",
            name: "ProxyGarbage",
            header: Some(b"GARBAGE\r\n".to_vec()),
            expect: ProxyExpect::Closed,
            logged_ip: None,
        },
        ProxyCase {
            label: "overlong v1 header",
            name: "ProxyLong",
            header: Some(vec![b'x'; 120]),
            expect: ProxyExpect::Closed,
            logged_ip: None,
        },
        ProxyCase {
            label: "v1 UNKNOWN",
            name: "ProxyUnknown",
            header: Some(b"PROXY UNKNOWN\r\n".to_vec()),
            expect: ProxyExpect::Closed,
            logged_ip: None,
        },
    ]
}

fn run_proxy_cases(addr: SocketAddr, cases: &[ProxyCase]) -> Vec<Result<GameProfile, String>> {
    cases
        .iter()
        .map(|case| {
            let login = LoginOptions {
                host: "play.example.org".to_owned(),
                proxy_header: case.header.clone(),
                ..LoginOptions::default()
            };
            match runtime().block_on(TestClient::join_login(addr, case.name, 1, &login)) {
                Ok(trace) => outcome(Ok(trace)),
                Err(error) => Err(ending(&error)),
            }
        })
        .collect()
}

/// How a login that failed ended: `kicked: ...` with the server's text, `closed` without
/// one, `timeout` when the server neither answered nor closed, or anything else in full.
fn ending(error: &anyhow::Error) -> String {
    if error.downcast_ref::<Kicked>().is_some() {
        return format!("kicked: {error}");
    }
    if error
        .chain()
        .any(<dyn std::error::Error>::is::<tokio::time::error::Elapsed>)
    {
        return "timeout".to_owned();
    }
    let closed = error.chain().any(|cause| {
        use std::io::ErrorKind;
        cause.to_string() == "server closed the connection"
            || cause.downcast_ref::<std::io::Error>().is_some_and(|io| {
                matches!(
                    io.kind(),
                    ErrorKind::ConnectionReset
                        | ErrorKind::ConnectionAborted
                        | ErrorKind::BrokenPipe
                        | ErrorKind::UnexpectedEof
                )
            })
    });
    if closed {
        "closed".to_owned()
    } else {
        format!("other: {error:#}")
    }
}

fn on_paper_proxy(
    props: &PaperProps,
    cases: &[ProxyCase],
    expected: &[Expected<'_>],
) -> (Vec<Result<GameProfile, String>>, String) {
    let empty = tempfile::tempdir().unwrap();
    let extras = ThrowawayExtras::default().file("banned-ips.json", BANNED_IPS_JSON);
    let paper = ThrowawayPaper::start_with(&empty.path().join("new"), props, &extras).unwrap();
    println!("Paper build: {}", paper.build());
    let outcomes = run_proxy_cases(paper.addr(), cases);
    let log = wait_for_log("Paper", expected, || paper.log().unwrap());
    (outcomes, log)
}

fn on_plank_proxy(
    plank: PlankConfig,
    cases: &[ProxyCase],
    expected: &[Expected<'_>],
) -> (Vec<Result<GameProfile, String>>, String) {
    capture(|logs| {
        let world = TempWorld::empty().unwrap();
        std::fs::write(world.server_dir().join("banned-ips.json"), BANNED_IPS_JSON).unwrap();
        let mut settings = reference_settings();
        settings.view_distance = VIEW_DISTANCE;
        settings.simulation_distance = VIEW_DISTANCE;
        settings.proxy_online_mode = plank.proxy_online_mode(settings.online_mode);
        let server = start_plank_with(
            world,
            settings,
            reference_world(Path::new("unused")),
            None,
            plank,
        )
        .unwrap();
        let outcomes = run_proxy_cases(server.local_addr(), cases);
        wait_for_log("Plank", expected, || logs.text());
        server.shutdown();
        outcomes
    })
}

#[test]
#[ignore = "starts a throwaway Paper in Docker; run with --run-ignored all"]
fn proxy_protocol_matches_paper() {
    let cases = proxy_cases();
    let paper_props = PaperProps::flat(VIEW_DISTANCE).with_proxy_protocol();
    let expected: Vec<Expected<'_>> = cases
        .iter()
        .filter_map(|case| case.logged_ip.map(|ip| (case.name, Some(ip))))
        .chain([("ProxyLocal", None)])
        .collect();
    let (paper, paper_log) = on_paper_proxy(&paper_props, &cases, &expected);
    let mut config = PlankConfig::default();
    config.proxies.proxy_protocol = true;
    let (plank, plank_log) = on_plank_proxy(config, &cases, &expected);

    // Every case is judged before the test fails, so one difference hides no other.
    let mut problems = Vec::new();
    for ((case, paper), plank) in cases.iter().zip(&paper).zip(&plank) {
        let as_expected = match case.expect {
            ProxyExpect::Login => paper.is_ok() && paper == plank,
            ProxyExpect::Banned => [paper, plank].iter().all(|result| {
                result
                    .as_ref()
                    .is_err_and(|error| error.contains("banned_ip"))
            }),
            ProxyExpect::Closed => paper == plank && paper == &Err("closed".to_owned()),
            ProxyExpect::HeldByPaper => {
                paper == &Err("timeout".to_owned()) && plank == &Err("closed".to_owned())
            }
        };
        if !as_expected {
            problems.push(format!("{}: Paper {paper:?}, Plank {plank:?}", case.label));
        }
        if let Some(ip) = case.logged_ip {
            for (server, log) in [("Paper", &paper_log), ("Plank", &plank_log)] {
                if !logged_in_from(log, case.name, ip) {
                    problems.push(format!(
                        "{} on {server}: no `logged in` line for {ip}",
                        case.label
                    ));
                }
            }
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
    // A v2 LOCAL header keeps the socket address; the test client reaches Paper through the
    // Docker bridge and Plank over loopback.
    assert!(
        paper_log.contains("ProxyLocal[/"),
        "Paper logged no address for the LOCAL connection:\n{paper_log}"
    );
    assert!(
        plank_log.contains("ProxyLocal[/127.0.0.1:"),
        "Plank did not keep the socket address for the LOCAL connection:\n{plank_log}"
    );
}

// ---------------------------------------------------------------------------------------------
// Log capture
// ---------------------------------------------------------------------------------------------

/// Log output shared between the capturing subscriber and the test.
#[derive(Clone, Default)]
struct Logs(Arc<Mutex<Vec<u8>>>);

impl Logs {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap_or_else(PoisonError::into_inner)).into_owned()
    }
}

impl std::io::Write for Logs {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for Logs {
    type Writer = Self;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

/// Runs `f` with a subscriber capturing INFO and above on this thread (and on the server
/// threads that inherit its dispatcher). Returns `f`'s result and the captured text.
fn capture<T>(f: impl FnOnce(&Logs) -> T) -> (T, String) {
    let logs = Logs::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(logs.clone())
        .with_ansi(false)
        .with_max_level(tracing::Level::INFO)
        .finish();
    let out = tracing::subscriber::with_default(subscriber, || f(&logs));
    (out, logs.text())
}

/// The files a fresh Paper writes are all defaults, so the start reports nothing about them,
/// save the connection throttle the reference containers switch off.
#[test]
fn the_files_a_fresh_paper_writes_report_only_the_throttle() {
    ensure_paper().unwrap();
    ensure_paper_26_4().unwrap();
    let world = "world/dimensions/minecraft/overworld/paper-world.yml";
    for (version, container, files, throttle) in [
        (
            GameVersion::V26_3,
            REFERENCE_CONTAINER,
            &[
                "config",
                "spigot.yml",
                "bukkit.yml",
                "server.properties",
                "commands.yml",
                "help.yml",
                world,
            ][..],
            ("bukkit.yml", "settings.connection-throttle"),
        ),
        (
            GameVersion::V26_4,
            PAPER_26_4_CONTAINER,
            &[
                "config",
                "server.properties",
                "commands.yml",
                "help.yml",
                world,
            ][..],
            ("config/paper-global.yml", "misc.connection-throttle"),
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        for file in files {
            let target = dir.path().join(file);
            std::fs::create_dir_all(target.parent().unwrap()).unwrap();
            let source = format!("{container}:/data/{file}");
            docker(["cp", &source, target.to_str().unwrap()]).unwrap();
        }
        let config = PlankConfig::load_for(dir.path(), Some(version), |_| None).unwrap();
        let report = ignored_settings(
            dir.path(),
            &dir.path().join("world"),
            &config,
            &EffectiveSettings {
                allow_nether: true,
                allow_end: true,
                view_distance: 10,
                simulation_distance: 10,
                max_tick_time_ms: 60_000,
            },
        );
        assert_eq!(report.warnings, Vec::<String>::new(), "{version:?}");
        assert!(report.unread.is_empty(), "{:?}", report.unread);
        let listed: Vec<(String, &str)> = report
            .settings
            .iter()
            .map(|setting| (setting.file.replace('\\', "/"), setting.key.as_str()))
            .collect();
        assert_eq!(listed, [(throttle.0.to_owned(), throttle.1)], "{version:?}");
    }
}
