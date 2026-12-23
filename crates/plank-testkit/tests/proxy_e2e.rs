//! Proxy-forwarding end-to-end tests against a real in-process Plank server over TCP.
//!
//! These cover the W1-B adapter through the integrated server, network port and test client:
//! Velocity modern forwarding (HMAC, identity, properties, versions, bad payloads and the
//! proxy-online hello-name gate) and `BungeeCord` legacy forwarding (identity, address, name,
//! property filter and the Paper kick texts). No fake services are needed: both proxies run in
//! the offline login branch.
//!
//! `plank-testkit` does not depend on `hmac`/`sha2` (the D0 seam is byte-level), so the Velocity
//! answers are precomputed vectors: Python's `hmac` produced the signature over the exact body
//! below, independently of the Rust adapter. The body layout is documented next to the vectors.

// Test code: panicking on failure is the point, and the test HMAC vectors are fixed.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use anyhow::Result;
use plank_config::PlankConfig;
use plank_data::GameVersion;
use plank_protocol::State;
use plank_protocol::ids_26_3::login::clientbound as login_cb;
use plank_protocol::packets::login;
use plank_server::LaunchConfig;
use plank_testkit::client::{JoinTrace, LoginOptions, TestClient, VelocityAnswer, decode};
use plank_testkit::harness::{
    PlankUnderTest, TempWorld, reference_settings, reference_world, start_plank_launch,
    start_plank_with,
};
use plank_types::{GameProfile, ProfileProperty, offline_uuid};
use tracing_subscriber::fmt::MakeWriter;
use uuid::Uuid;

const VELOCITY_SECRET: &str = "plank-proxy-e2e-secret";
const VELOCITY_NAME: &str = "VelocityUser";
const BUNGEE_ADDRESS: &str = "203.0.113.9";
const BUNGEE_HELLO: &str = "BungeeHello";
const BUNGEE_PROPERTIES_JSON: &str = r#"[
    {"name":"textures","value":"bungee-textures-value","signature":"bungee-textures-signature"},
    {"name":"bad-name","value":"dropped"}
]"#;

// Velocity bodies, precomputed because the testkit has no HMAC dependency. Body layout:
//   VarInt(version) || String("203.0.113.7") || UUID(1111...4111-8111-1111...)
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

fn velocity_uuid() -> Uuid {
    Uuid::parse_str("11111111-1111-4111-8111-111111111111").expect("velocity uuid")
}

fn bungee_uuid() -> Uuid {
    Uuid::parse_str("22222222-2222-4222-8222-222222222222").expect("bungee uuid")
}

fn undashed_bungee_uuid() -> &'static str {
    "22222222222242228222222222222222"
}

fn velocity_property() -> ProfileProperty {
    ProfileProperty {
        name: "textures".to_owned(),
        value: "velocity-textures-value".to_owned(),
        signature: Some("velocity-textures-signature".to_owned()),
    }
}

fn bungee_property() -> ProfileProperty {
    ProfileProperty {
        name: "textures".to_owned(),
        value: "bungee-textures-value".to_owned(),
        signature: Some("bungee-textures-signature".to_owned()),
    }
}

fn velocity_config(online_mode: bool) -> PlankConfig {
    let mut plank = PlankConfig::default();
    plank.proxies.velocity.enabled = true;
    plank.proxies.velocity.online_mode = online_mode;
    VELOCITY_SECRET.clone_into(&mut plank.proxies.velocity.secret);
    plank
}

fn bungee_config(online_mode: bool) -> PlankConfig {
    let mut plank = PlankConfig::default();
    plank.proxies.bungee_cord.enabled = true;
    plank.proxies.bungee_cord.online_mode = online_mode;
    plank
}

fn velocity_login(answer: VelocityAnswer) -> LoginOptions {
    LoginOptions {
        host: "proxy.example.org".to_owned(),
        velocity: Some(answer),
        ..LoginOptions::default()
    }
}

fn bungee_login() -> LoginOptions {
    LoginOptions {
        host: "play.example.org".to_owned(),
        bungee: Some(format!(
            "{BUNGEE_ADDRESS}\0{}\0{BUNGEE_PROPERTIES_JSON}",
            undashed_bungee_uuid()
        )),
        ..LoginOptions::default()
    }
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn start(plank: PlankConfig) -> PlankUnderTest {
    // `LaunchConfig::from_parts` computes this in production; the harness stores the passed
    // settings verbatim, so mirror that mapping here for the proxy-online flag tests.
    let mut settings = reference_settings();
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

/// Runs one login against a fresh server, returning the client result and the captured server
/// logs (INFO and above, including the app's spawn line with the forwarded address).
fn run_join(
    plank: PlankConfig,
    name: &str,
    login: &LoginOptions,
    chunks: usize,
) -> (Result<JoinTrace>, String) {
    let login = login.clone();
    capture(|| {
        let server = start(plank);
        let addr = server.local_addr();
        let result = runtime().block_on(TestClient::join_login(addr, name, chunks, &login));
        server.shutdown();
        result
    })
}

fn expect_kick(result: Result<JoinTrace>, expected: &str) {
    let error = result.expect_err("the login should have been kicked");
    assert_eq!(error.to_string(), format!("login refused: {expected}"));
}

fn login_profile(trace: &JoinTrace) -> GameProfile {
    let packet = trace
        .first(State::Login, login_cb::LOGIN_FINISHED)
        .expect("login_finished");
    decode::<login::LoginFinished>(packet)
        .expect("decode login_finished")
        .profile
}

fn assert_spawn_address(logs: &str, name: &str, ip: &str) {
    let needle = format!("{name}[/{ip}:");
    assert!(
        logs.contains(&needle),
        "logs do not contain the forwarded address {needle:?}:\n{logs}"
    );
}

// -------------------------------------------------------------------------------------------------
// Velocity modern forwarding
// -------------------------------------------------------------------------------------------------

#[test]
fn velocity_forwarding_carries_identity_and_properties() {
    let login = velocity_login(VelocityAnswer::Payload(VELOCITY_V4_PAYLOAD.to_vec()));
    let (result, _logs) = run_join(velocity_config(true), "HelloVelocity", &login, 1);
    let trace = result.expect("velocity login should succeed");
    let profile = login_profile(&trace);

    assert_eq!(profile.id, velocity_uuid());
    assert_eq!(profile.name, VELOCITY_NAME);
    assert_eq!(profile.properties, vec![velocity_property()]);
    assert_eq!(trace.uuid, Some(velocity_uuid()));
    assert_ne!(
        profile.id,
        offline_uuid("HelloVelocity"),
        "the forwarded UUID must not be the offline UUID"
    );
}

#[test]
fn velocity_version_one_is_accepted() {
    let login = velocity_login(VelocityAnswer::Payload(VELOCITY_V1_PAYLOAD.to_vec()));
    let (result, _) = run_join(velocity_config(true), "HelloVelocity", &login, 0);
    let trace = result.expect("version 1 should be accepted");
    assert_eq!(login_profile(&trace).id, velocity_uuid());
    assert_eq!(login_profile(&trace).name, VELOCITY_NAME);
}

#[test]
fn velocity_version_five_is_rejected() {
    let login = velocity_login(VelocityAnswer::Payload(VELOCITY_V5_PAYLOAD.to_vec()));
    let (result, _) = run_join(velocity_config(true), "HelloVelocity", &login, 0);
    // The internal-exception class; net's unit test pins the exact argument text
    // "Unsupported forwarding version 5, wanted upto 4". Login reasons are translatable.
    expect_kick(result, "disconnect.genericReason");
}

#[test]
fn velocity_bad_signature_is_rejected() {
    let mut payload = VELOCITY_V4_PAYLOAD.to_vec();
    payload[0] ^= 0x01;
    let login = velocity_login(VelocityAnswer::Payload(payload));
    let (result, _) = run_join(velocity_config(true), "HelloVelocity", &login, 0);
    expect_kick(result, "Unable to verify player details");
}

#[test]
fn velocity_missing_answer_is_rejected() {
    let login = velocity_login(VelocityAnswer::NoPayload);
    let (result, _) = run_join(velocity_config(true), "HelloVelocity", &login, 0);
    expect_kick(result, "This server requires you to connect with Velocity.");
}

#[test]
fn velocity_wrong_transaction_is_rejected() {
    let login = velocity_login(VelocityAnswer::WrongTransaction {
        payload: Some(VELOCITY_V4_PAYLOAD.to_vec()),
    });
    let (result, _) = run_join(velocity_config(true), "HelloVelocity", &login, 0);
    // The vanilla translatable key whose English text is "Unexpected custom data from client"
    // (design D13). The test client exposes the key for translatable login reasons.
    expect_kick(result, "multiplayer.disconnect.unexpected_query_response");
}

#[test]
fn velocity_online_flag_validates_the_hello_name() {
    let login = velocity_login(VelocityAnswer::Payload(VELOCITY_V4_PAYLOAD.to_vec()));
    let (result, _) = run_join(velocity_config(true), "Bad-Name", &login, 0);
    expect_kick(result, "disconnect.genericReason");
}

#[test]
fn velocity_offline_flag_skips_hello_validation() {
    let login = velocity_login(VelocityAnswer::Payload(VELOCITY_V4_PAYLOAD.to_vec()));
    let (result, _) = run_join(velocity_config(false), "Bad-Name", &login, 0);
    let trace = result.expect("proxy offline mode must not validate the hello name");
    // Velocity forwards the profile name, so the invalid hello name is irrelevant.
    assert_eq!(login_profile(&trace).name, VELOCITY_NAME);
}

// -------------------------------------------------------------------------------------------------
// BungeeCord legacy forwarding
// -------------------------------------------------------------------------------------------------

#[test]
fn bungee_forwarding_carries_identity_name_and_properties() {
    let (result, _logs) = run_join(bungee_config(true), BUNGEE_HELLO, &bungee_login(), 1);
    let trace = result.expect("bungee login should succeed");
    let profile = login_profile(&trace);

    assert_eq!(profile.id, bungee_uuid());
    // BungeeCord only forwards a UUID; the profile name comes from hello.
    assert_eq!(profile.name, BUNGEE_HELLO);
    assert_eq!(profile.properties, vec![bungee_property()]);
    assert_ne!(
        profile.id,
        offline_uuid(BUNGEE_HELLO),
        "the forwarded UUID must not be the offline UUID"
    );
}

#[test]
fn bungee_forwarded_address_replaces_the_socket_address() {
    // Known integration failure at this BASE: net computes the forwarded address for
    // `LoginAttempt` but builds `JoinRequest` with the socket peer, so the spawn line shows
    // 127.0.0.1 instead of 203.0.113.9. Kept as executable evidence; production is not changed
    // here (see W1-PROXY-E2E-REPORT.md).
    let (result, logs) = run_join(bungee_config(true), BUNGEE_HELLO, &bungee_login(), 1);
    let _trace = result.expect("bungee login should succeed");
    assert_spawn_address(&logs, BUNGEE_HELLO, BUNGEE_ADDRESS);
}

#[test]
fn bungee_missing_forwarding_is_rejected() {
    let (result, _) = run_join(
        bungee_config(true),
        BUNGEE_HELLO,
        &LoginOptions::offline("play.example.org"),
        0,
    );
    expect_kick(
        result,
        "If you wish to use IP forwarding, please enable it in your BungeeCord config as well!",
    );
}

#[test]
fn bungee_disallowed_host_is_rejected_when_disabled() {
    let (result, _) = run_join(PlankConfig::default(), BUNGEE_HELLO, &bungee_login(), 0);
    expect_kick(
        result,
        "Unknown data in login hostname, did you forget to enable BungeeCord forwarding in plank.toml?",
    );
}

#[test]
fn bungee_malformed_ip_is_rejected() {
    let login = LoginOptions {
        host: "play.example.org".to_owned(),
        bungee: Some(format!("abc\0{}", undashed_bungee_uuid())),
        ..LoginOptions::default()
    };
    let (result, _) = run_join(bungee_config(true), BUNGEE_HELLO, &login, 0);
    // Pattern-valid but not an IP literal: the internal-exception class, not Required.
    expect_kick(result, "disconnect.genericReason");
}

#[test]
fn bungee_online_flag_validates_the_hello_name() {
    let (result, _) = run_join(bungee_config(true), "Bad-Name", &bungee_login(), 0);
    expect_kick(result, "disconnect.genericReason");
}

#[test]
fn bungee_offline_flag_skips_hello_validation() {
    let (result, _) = run_join(bungee_config(false), "Bad-Name", &bungee_login(), 0);
    let trace = result.expect("proxy offline mode must not validate the hello name");
    let profile = login_profile(&trace);
    // BungeeCord takes the name from hello; the forwarded UUID is still applied.
    assert_eq!(profile.id, bungee_uuid());
    assert_eq!(profile.name, "Bad-Name");
}

// -------------------------------------------------------------------------------------------------
// The files of a Paper server, loaded the way the binary loads them
// -------------------------------------------------------------------------------------------------

const BOTH: [GameVersion; 2] = [GameVersion::V26_3, GameVersion::V26_4];
const BUNGEE_REQUIRED: &str =
    "If you wish to use IP forwarding, please enable it in your BungeeCord config as well!";
const VELOCITY_REQUIRED: &str = "This server requires you to connect with Velocity.";

fn velocity_yml() -> String {
    format!(
        "_version: 31\nproxies:\n  bungee-cord:\n    online-mode: true\n  proxy-protocol: false\n  \
         velocity:\n    enabled: true\n    online-mode: true\n    secret: {VELOCITY_SECRET}\n"
    )
}

/// An offline server folder for `version` holding `files`.
fn server_folder(version: GameVersion, files: &[(&str, &str)]) -> TempWorld {
    let world = TempWorld::empty().unwrap();
    let write = |name: &str, text: &str| {
        let path = world.server_dir().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    write(
        "server.properties",
        "online-mode=false\nenforce-secure-profile=false\nwhite-list=false\n\
         level-type=minecraft\\:flat\nview-distance=2\nsimulation-distance=2\n",
    );
    for (name, text) in files {
        write(name, text);
    }
    if version == GameVersion::V26_4 && !files.iter().any(|(name, _)| *name == "plank.toml") {
        write("plank.toml", "[world]\ngame-version = \"26.4\"\n");
    }
    world
}

/// Starts the server folder as `plank --dir` does, on a free port.
fn boot(world: TempWorld) -> PlankUnderTest {
    let mut config = LaunchConfig::load(world.server_dir()).unwrap();
    config.net.bind = "127.0.0.1:0".parse().unwrap();
    config.mojang_cache = Some(plank_mojang::testing::cache_dir());
    start_plank_launch(world, config).unwrap()
}

fn join(server: &PlankUnderTest, version: GameVersion, login: &LoginOptions) -> Result<JoinTrace> {
    let login = login.clone().with_version(version);
    let addr = server.local_addr();
    runtime().block_on(TestClient::join_login(addr, BUNGEE_HELLO, 0, &login))
}

fn direct() -> LoginOptions {
    LoginOptions::offline("play.example.org")
}

fn signed_velocity() -> LoginOptions {
    velocity_login(VelocityAnswer::Payload(VELOCITY_V4_PAYLOAD.to_vec()))
}

#[test]
fn a_direct_join_works_without_paper_files() {
    for version in BOTH {
        let server = boot(server_folder(version, &[]));
        let trace = join(&server, version, &direct()).expect("no proxy configured");
        assert_eq!(trace.uuid, Some(offline_uuid(BUNGEE_HELLO)));
        server.shutdown();
    }
}

#[test]
fn a_paper_velocity_server_stays_behind_velocity_on_every_start() {
    for version in BOTH {
        let global = velocity_yml();
        let ((), logs) = capture(|| {
            let mut world = server_folder(version, &[("config/paper-global.yml", &global)]);
            for _start in 0..2 {
                let server = boot(world);
                expect_kick(join(&server, version, &direct()), VELOCITY_REQUIRED);
                let trace =
                    join(&server, version, &signed_velocity()).expect("signed by the proxy");
                assert_eq!(trace.uuid, Some(velocity_uuid()));
                world = server.shutdown();
            }
            let kept = world.server_dir().join("config/paper-global.yml");
            assert_eq!(std::fs::read_to_string(kept).unwrap(), global);
        });
        assert!(
            logs.contains(
                "Proxy forwarding settings read from config/paper-global.yml: Velocity on, \
                 BungeeCord off"
            ),
            "{logs}"
        );
        assert!(!logs.contains(VELOCITY_SECRET), "the log shows the secret");
    }
}

#[test]
fn a_paper_bungeecord_server_stays_behind_bungeecord() {
    let spigot = "config-version: 12\nsettings:\n  bungeecord: true\n";
    let moved = "_version: 32\nproxies:\n  bungee-cord:\n    enabled: true\n";
    let cases = [
        (GameVersion::V26_3, "spigot.yml", spigot),
        (GameVersion::V26_4, "spigot.yml", spigot),
        (GameVersion::V26_4, "config/paper-global.yml", moved),
    ];
    for (version, file, text) in cases {
        let mut world = server_folder(version, &[(file, text)]);
        for _start in 0..2 {
            let server = boot(world);
            expect_kick(join(&server, version, &direct()), BUNGEE_REQUIRED);
            let trace = join(&server, version, &bungee_login()).expect("forwarded by the proxy");
            assert_eq!(trace.uuid, Some(bungee_uuid()), "{file}");
            world = server.shutdown();
        }
    }
}

#[test]
fn a_key_written_in_plank_toml_wins_and_the_difference_is_reported() {
    let global = velocity_yml();
    let toml = "[proxies.velocity]\nenabled = false\n";
    let ((), logs) = capture(|| {
        let files = [
            ("config/paper-global.yml", global.as_str()),
            ("plank.toml", toml),
        ];
        let server = boot(server_folder(GameVersion::V26_3, &files));
        join(&server, GameVersion::V26_3, &direct()).expect("plank.toml switched Velocity off");
        server.shutdown();
    });
    assert!(
        logs.contains("plank.toml and the Paper files disagree; plank.toml is used for"),
        "{logs}"
    );
    assert!(logs.contains("proxies.velocity.enabled"), "{logs}");
    assert!(!logs.contains(VELOCITY_SECRET), "the log shows the secret");
}

#[test]
fn with_both_forwardings_each_release_does_what_paper_does() {
    let global = velocity_yml();
    let spigot = "config-version: 12\nsettings:\n  bungeecord: true\n";
    let files = [
        ("config/paper-global.yml", global.as_str()),
        ("spigot.yml", spigot),
    ];
    // 26.3 asks for both: a login Velocity signed still needs the BungeeCord handshake.
    let server = boot(server_folder(GameVersion::V26_3, &files));
    expect_kick(
        join(&server, GameVersion::V26_3, &signed_velocity()),
        BUNGEE_REQUIRED,
    );
    server.shutdown();
    // 26.4 keeps only Velocity.
    let server = boot(server_folder(GameVersion::V26_4, &files));
    let trace = join(&server, GameVersion::V26_4, &signed_velocity()).expect("Velocity only");
    assert_eq!(trace.uuid, Some(velocity_uuid()));
    server.shutdown();
}

// -------------------------------------------------------------------------------------------------
// Log capture
// -------------------------------------------------------------------------------------------------

/// Log output shared between the capturing subscriber and the test.
#[derive(Clone, Default)]
struct Logs(Arc<Mutex<Vec<u8>>>);

impl Logs {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap_or_else(PoisonError::into_inner)).into_owned()
    }
}

impl Write for Logs {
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
fn capture<T>(f: impl FnOnce() -> T) -> (T, String) {
    let logs = Logs::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(logs.clone())
        .with_ansi(false)
        .with_max_level(tracing::Level::INFO)
        .finish();
    let out = tracing::subscriber::with_default(subscriber, f);
    (out, logs.text())
}
