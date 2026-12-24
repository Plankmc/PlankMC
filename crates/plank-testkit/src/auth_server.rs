//! Fake Minecraft services for online-mode and signed-chat tests.
//!
//! [`FakeServices`] is a hand-rolled HTTP/1.1 server on a dedicated thread. It serves the
//! discovery document, the profile-key set, the session `join` endpoint and `hasJoined`, so one
//! fake drives both Plank and a Paper throwaway (W2 points Paper at
//! [`FakeServices::url_for_host`]). The tests use a real loopback socket; nothing here talks to
//! Mojang.
//!
//! Faults are selected when the server starts ([`FakeMode`]) and apply to `hasJoined`, the
//! endpoint whose failure modes the login state machine maps (`204`, `500`, closed, timeout).
//! `KeysUnavailable` keeps logins working while `/publickeys` fails, which is the "services keys
//! missing, chat unsigned" scenario.
//!
//! Test keys are fixed, synthetic DER decoded once through a [`OnceLock`]; RSA-4096 generation in
//! a debug build is too slow to repeat and Paper expects a 4096-bit services key. The key is
//! test-only and is never printed: [`FakeServices`], its request log and [`FakeRequest`] carry no
//! key material, headers or request bodies. The HTTP log stores the request line only, so an
//! access token posted to `join` is not retained.
//!
//! The server handles one connection at a time: fault delays deliberately stall it, which keeps
//! the fake's ordering deterministic for a single login flow.
//!
//! Profiles use [`FakeServices::profile_uuid`], a deterministic online UUID distinct from the
//! offline fallback. [`FakeServices::expect_server_hash`] switches `hasJoined` to strict after the
//! client's encrypted-login observer registers the hash.

use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use anyhow::{Context, Result};
use plank_protocol::crypto::sign_sha1;
use plank_types::ProfileProperty;
use rsa::pkcs8::{DecodePrivateKey, EncodePublicKey};
use rsa::{RsaPrivateKey, RsaPublicKey};
use serde_json::{Value, json};
use uuid::Uuid;

/// Largest request head (request line plus headers) accepted by the fake.
const MAX_REQUEST_HEAD: usize = 16 * 1024;
/// Largest request body accepted; the `join` document is a few hundred bytes.
const MAX_REQUEST_BODY: usize = 64 * 1024;

/// How long the fake waits for a client to finish sending a request.
const READ_TIMEOUT: Duration = Duration::from_secs(1);
/// How long the fake waits to write a response.
const WRITE_TIMEOUT: Duration = Duration::from_secs(1);
/// Poll interval of the accept loop and of the fault timeout sleep.
const POLL_INTERVAL: Duration = Duration::from_millis(1);
/// Poll interval of the interruptible fault sleep (coarser, it only bounds `Drop`).
const FAULT_POLL_INTERVAL: Duration = Duration::from_millis(10);

/// The fixed `textures` payload signed by the fake services key.
///
/// It is a synthetic profile property, not a Mojang document: `value` is the base64 of these
/// JSON bytes and `signature` is the base64 `SHA1withRSA` signature over them. The `profileId`,
/// `profileName` and skin URL are fixed placeholders, not the profile returned by `hasJoined`;
/// only the signature is meaningful.
const TEXTURES_JSON: &str = concat!(
    r#"{"timestamp":1700000000000,"profileId":"0123456789abcdef0123456789abcdef","#,
    r#""profileName":"FakePlayer","textures":{"SKIN":{"url":"#,
    r#""http://textures.minecraft.net/texture/"#,
    r#"0000000000000000000000000000000000000000000000000000000000000000","#,
    r#""metadata":{"model":"slim"}}}}"#
);

/// A throwaway RSA-4096 PKCS#8 DER key for the fake services.
///
/// Generated once for the M5 spikes (the same fixture `plank-app` tests use), committed here as
/// source so tests never pay RSA-4096 key generation in a debug build. It protects nothing and
/// must never be used outside tests.
const SERVICES_PRIVATE_KEY_DER: &str = concat!(
    "MIIJQgIBADANBgkqhkiG9w0BAQEFAASCCSwwggkoAgEAAoICAQCzgFktSde1NVTdk9ONcIyXFzvFR+rb5TX7G2VC",
    "fCo/IBlMXCiyfOpxtHNepe3pJkvMphjW9566rPU3RboMFvlAqM1IynxLcFWWxUodCabf6s+zZP7ZELSe612v9OGk",
    "aZ/+qbeTJZEJIV8iU3TtI7CfiJ3+vlJ9mFK2abo7DzRNf4gJkZsp5VBmSx0sb44TVvHbPNXZeHP/K8ooenATTzmH",
    "PS3yO6y4J2nTS7HycfzK/sutC/UaTz91Eemgknt3YSXbKkZ1Zkn/4vABhu1AzOqy6IVKemaUDrXfb4DsyMDclugt",
    "tv5F6RCIu9I/CBCCe+WKcbH2BRDoBaKPlO2xmXumIxI1S/zIbUqRgmKgsZT+Ny5ONSkqgttbSAGBrFak0dlRHxLb",
    "vFAQkZG85djf6IzFYsCaqHeDH2E5XR8LtYqNq/AI+HxxCHMSpATy/WCiyg3UzL3fJGQCDngD17+9aGUbEsewDHOT",
    "VO8JB23nY93qhgvfB4O+F6bZbReY38oj7oQ70XvdrtMFq83HEnCJrIVf82iMPyNwxycT+XcV1CghGZTElp+9nsEy",
    "Rg0/J2TjRSDoDSnMSipP3EJFBSwe91XiLSQlVQVYGf4jDXEnkiA2yWq9ZPiJtdK3lgEbRrUM3laaDnMVdXJGq9ed",
    "2t0kvkT9HY+V7YsooZKKp4FlTEy6ewIDAQABAoICADOvtn3y8FjuZWR0J4tnqCPtfbl9zuPIqXWH2u19AVEx9fbl",
    "5pYWoA9jrYDIeKwU6eigvzBPFvabzPRAcKUAjH8Q3COkoou6afrDDmc0G0gIvgvi/fsU8117WnvLIJoODBLxXbnS",
    "LGQbpuAkddu+1iHp3cy3kts1XEPIR+avpxjVqx9OPQagUDlUUa805A0vkO7XIqC/LW+BdXGYZ+M3gdIuTKeehUp1",
    "luRPvIqaRfdRzOYkNkyAGz6jjMk+xKyIXbUxBB7T+GTlPMTDzFdHaiFgENl0S0tAvR/8ZHxKBja+gVaAhdEtniQx",
    "KQYbVV2tPVhTCrJTnR2iWb/MW3EzR8X/1qYG7uf/XL5cpjN5qIHDa0ksnn/lu7CW51nEs/4WYDjJBB8J1EBLhuC0",
    "bISy6Hf0PGw2rVFPH1oasxpzOOwJ5A0u4M+W7ssUdB8eNTLqSMcx/zx/uNYxq/Hyae8i3yzqbWbQYpUGTGRwADqM",
    "toDkZg/71qg1fpEYRQcwc6lOjtP+AVFFfB5P7Dd62f8vwAAfG2YlfMokF5U5cchFcp283BfobTxavQYq084wp/O0",
    "kIy1ltDY8xzu8PUjyhbhzaIi3NqN0r/d5ZHt5X4SRP/ztusNEJcDJN+vq0b6GKJOPcgJwu1POA5pJyaaHnz0SOob",
    "zJnFl6yte3MWiAYmT2PpAoIBAQDAvXSyuu0IHKMN/C4DamidJVthbLSKAEkQeIgE1XFUtmB1wxJA6kftb84aG2ds",
    "FJpF2DZ2wtThowei0Axlo5TMGjcUqpDmMvifzc8E/zBgSlA7oRsfRiyfKQTYS1Elk6FqhUsUuf8qNOSsFC2OGPYc",
    "4jXBSsAcMiJEMCnLnSkZbSd8JdX+a8NryLoGEOhJr5pJJ8sDYMsIWIPdpYmK0s5h+qELU5FjXQCYE/fx10s01Z6X",
    "QFF7JWR57mz+KiGYnP/wxXcB60Uh2gpy/4IQTLH5Zt5yZUWA3AaidTtHEu47IS/d7dc9Z6Ez45jxFESoqAFpikEx",
    "PPIjPIEcm593eLe1AoIBAQDuaopzH+4O4Jw2qw/h8nvvrNQrcYQzDv8iqHq7aLDKf3vUXumC8yayHdUxcJd29Zz2",
    "BesCdmZ44X1GYtePWClcbBZNmx4ejii0ciFf7IyB1WeUbhzuRGcEFSuY6Z+0gkfxrFAUSgIXlIOcR+gU4+dVrtFc",
    "0IV2M8SeiAT84qEGHXYhofQ5j89HiqQyio1TYY5GRBolKR1pJ/90z14lZifetu24ujivjNMrMy087lOk9Uaw+Gjk",
    "NaLEBChFvxZ0YTjxDX9kMM0OV58PohAxFOqdNodafnuLnCDZImDvsuGssKEKzt0V/Ir/tkVjQ9ydWrIIArR+bQfa",
    "KUMvEbd5ZqdvAoIBAEWuuVg8+KFsKQ9PUxttBzF5ZhZNBOC3xbKswRBuUrD71tf8lMbfbO3M9EjAC54pvLTvvJEn",
    "U2vYU1Rrv2+nuo4oFC3mlMiFORodgHEgCc9mTqegUXv3FP7eB6Bjao0ZWMx4MHLn4/bQdLQ5/1ZWc/RxXFnrupT3",
    "Eyhv+UxiH4/PxOy/iSSYtWhsg8TZrAGn+THlryIjhoQX7GTgCmAkYvVNdZfwuKmh4CsbXRMUcV5CtTmdyVeqZy8m",
    "IkWp2cehS28zFRmeg7n/aLO26MEX2Wh/5oCZWI2D/uoRVEMX9wVttC6aZK0QoFlwOcU/PKt1Qj1z/KnejPRsVYmQ",
    "QhEhldkCggEAEfp6wj+wJfMOFJlFs1Yjvmkb/sKqo2cIGkb2Kle0rTB72AHoPfWz/058myPQaCoRUgQUOrVO+OKY",
    "HcyqUKbnR47nB6cg2FEEBMdueNtPpSLAktLS36zMz+QAy6EiZ+xDHJhP2ZfTHJAYdJp/h8O/2Bg8tXEL/2Pb+dBr",
    "/93fIqTqGZMq5YRQryZnR2BnU9hRcD8GcbLuAtX/T4GrqcpQS10kBAAW8jX+Xo2XZbbbG99bG1FAJ6VbxshBeTD1",
    "soT6VEMeTiHX9LLqzbT835aiMoTAJDTRgC+f0n/jK3Aj0G/pVPVQeq32lV3bUab2Ze9G6Y+6qKX0J6Fg7ZW6bi8t",
    "hQKCAQEAhcMfyo7ih763VRO1vSAHj3r8wVOwuUKCywqVQVasljJdjWQdGjG/QG423LzQt0kKtm6kBydyljiWRZWg",
    "ux/pi/TY2Lle3yJA9a82d+BC8XZ27aHH9cxsw4uZRkuXbeXR2HeVd6YTuHUsJDJr2s3IPww3nYNUlG4sKPjZP1Kn",
    "bK/ODLmYyMFRRtlXifNapwGb8vUSQJru6DzjUbz5fXOGcX2tr+WRJJQD6gB0Fu8TScMjLxTny+zOEBSFi/u4fAj4",
    "rspAV0LXq29uthABzP7c4VcbrnZ9T4NdiT9bBAZPUKyxAGziEkK9j7B5qP4Zcp6t11yrYxz3dO6JPN/aaexuRA==",
);

/// How the fake answers `hasJoined`, or whether `/publickeys` fails.
///
/// Discovery and `join` behave the same in every mode, so a login can reach the point a test is
/// interested in. Only `KeysUnavailable` changes a different endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FakeMode {
    /// The happy path: `hasJoined` confirms every name with a signed profile.
    ///
    /// The fake does not require a preceding `join`: the W1-D0 client does not post one, and a
    /// permissive answer keeps online logins testable. [`FakeServices::joins`] and the direct
    /// `join` test cover the endpoint itself.
    Online,
    /// `hasJoined` answers `204 No Content` (unverified username).
    Unverified,
    /// `hasJoined` answers `500 Internal Server Error` (authentication servers down).
    ServerError,
    /// `hasJoined` accepts the connection and closes it without a response.
    Closed,
    /// `hasJoined` waits for the duration before answering, to exercise a login deadline.
    Timeout(Duration),
    /// Logins work, but `/publickeys` answers `500` so the services key set stays empty.
    KeysUnavailable,
}

/// One request the fake served, with the request line only.
///
/// Headers and bodies are deliberately not stored: a `join` body carries an access token and the
/// fake must never retain or print it. Query parameters (a username, the server hash and the
/// optional address) stay in [`FakeRequest::query`] for assertions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeRequest {
    /// The HTTP method.
    pub method: String,
    /// The path, without the query string.
    pub path: String,
    /// The raw query string, without the leading `?`.
    pub query: String,
    /// The status the fake answered with; `0` when it closed without responding.
    pub status: u16,
}

impl FakeRequest {
    /// Returns one query parameter, percent-decoded.
    pub fn parameter(&self, name: &str) -> Option<String> {
        query_parameter(&self.query, name)
    }
}

/// A session `join` document the fake accepted.
///
/// The access token is not kept; only the selected profile and the server id are recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeJoin {
    /// The `selectedProfile` UUID from the request.
    pub selected_profile: Uuid,
    /// The `serverId` from the request.
    pub server_id: String,
}

/// A fake Minecraft services server on a dedicated thread.
///
/// The listener is bound in [`FakeServices::start`]; dropping the value stops and joins the
/// thread. The accept loop polls a shutdown flag, and [`FakeMode::Timeout`] sleeps in short
/// slices, so `Drop` is bounded even while a fault is in progress.
pub struct FakeServices {
    address: SocketAddr,
    state: Arc<State>,
    thread: Option<JoinHandle<()>>,
}

impl FakeServices {
    /// Binds `bind` and starts serving `mode` on a background thread.
    ///
    /// Port `0` selects an ephemeral port ([`FakeServices::address`]). Binding `0.0.0.0` is
    /// supported for the W2 Docker runs: the discovery document is built from the request's
    /// `Host` header, so the endpoints Paper receives point back at the host name it used.
    pub fn start(bind: SocketAddr, mode: FakeMode) -> Result<Self> {
        // Decode the fixed test key here so a broken fixture fails at start, not in the thread.
        let _ = fake_keys();
        let listener = TcpListener::bind(bind)
            .with_context(|| format!("binding the fake services on {bind}"))?;
        listener
            .set_nonblocking(true)
            .context("making the fake services listener non-blocking")?;
        let address = listener.local_addr().context("fake services address")?;
        let state = Arc::new(State {
            mode,
            log: Mutex::new(Vec::new()),
            joins: Mutex::new(Vec::new()),
            expected_hashes: Mutex::new(BTreeSet::new()),
            shutdown: AtomicBool::new(false),
        });

        let thread_state = Arc::clone(&state);
        let thread = thread::Builder::new()
            .name("plank-testkit-fake-services".to_owned())
            .spawn(move || serve(&listener, address, &thread_state))
            .context("spawning the fake services thread")?;

        Ok(Self {
            address,
            state,
            thread: Some(thread),
        })
    }

    /// The address the fake is bound to (`0.0.0.0` when requested).
    pub fn address(&self) -> SocketAddr {
        self.address
    }

    /// A loopback URL for `path` on this fake.
    ///
    /// An unspecified bind address is replaced by `127.0.0.1`, which is what an in-process test
    /// can connect to.
    pub fn url(&self, path: &str) -> String {
        format!(
            "http://{}{}",
            connect_host(self.address),
            path_with_slash(path)
        )
    }

    /// A URL for `path` using an explicit `host:port` (for example `host.docker.internal:18080`
    /// when Paper runs in a container).
    pub fn url_for_host(&self, host: &str, path: &str) -> String {
        format!("http://{host}{}", path_with_slash(path))
    }

    /// The discovery document URL for an in-process client.
    pub fn discovery_url(&self) -> String {
        self.url("/minecraft/client")
    }

    /// The deterministic **online** profile UUID the fake returns for `name`.
    ///
    /// It is derived from the offline formula with a fixed prefix, so it is stable per name and
    /// deliberately **not** [`plank_types::offline_uuid`]`(name)`. An e2e can therefore tell a
    /// profile taken from `hasJoined` apart from an offline fallback.
    pub fn profile_uuid(name: &str) -> Uuid {
        plank_types::offline_uuid(&format!("FakeOnline:{name}"))
    }

    /// Requires `hasJoined` to carry one of the registered server hashes.
    ///
    /// Registering any hash moves `Online`/`KeysUnavailable` from permissive to strict: a
    /// **different** `serverId` is answered with `204` (the unknown-pair answer), not with a
    /// profile. A **missing** `serverId` stays `400`, and fault modes (including `Timeout`) keep
    /// their fault instead of consulting the registry; use `Online` for a strict negative case.
    /// Call this from the encrypted-login observer
    /// ([`crate::client::LoginObservation::server_hash`]) **before** the client sends `key`; the
    /// server can only call `hasJoined` after receiving that packet, so the registration is
    /// visible in time.
    ///
    /// This validates the hash the server actually sent. It does not build a registry from the
    /// client `join` endpoint (the D0 client does not post `join`); that endpoint is covered by
    /// its own test and [`FakeServices::joins`].
    pub fn expect_server_hash(&self, hash: impl Into<String>) {
        lock(&self.state.expected_hashes).insert(hash.into());
    }

    /// Every request the fake served so far, in order.
    pub fn requests(&self) -> Vec<FakeRequest> {
        lock(&self.state.log).clone()
    }

    /// How many requests reached exactly `path`.
    pub fn requests_for(&self, path: &str) -> usize {
        lock(&self.state.log)
            .iter()
            .filter(|request| request.path == path)
            .count()
    }

    /// The `join` documents the fake accepted, in order.
    pub fn joins(&self) -> Vec<FakeJoin> {
        lock(&self.state.joins).clone()
    }

    /// The public half of the fake services key as X.509 SPKI DER.
    ///
    /// The key is process-wide and fixed, so this is associated with the type rather than one
    /// server instance.
    pub fn services_key_der() -> Vec<u8> {
        fake_keys().public_der.clone()
    }

    /// The signed `textures` profile property the fake returns from `hasJoined`.
    pub fn textures_property() -> ProfileProperty {
        let keys = fake_keys();
        ProfileProperty {
            name: "textures".to_owned(),
            value: keys.textures_value.clone(),
            signature: Some(keys.textures_signature_b64.clone()),
        }
    }

    /// Builds the exact payload Mojang signs for a profile key:
    /// `player UUID || expiry (epoch millis, i64 BE) || SPKI DER`.
    ///
    /// This is the "verification payload" of `chat_session_update`; a test client signs it with
    /// [`FakeServices::profile_key_signature`] and a receiver verifies it with the services key.
    pub fn profile_key_payload(player: Uuid, expires_at: i64, player_key_der: &[u8]) -> Vec<u8> {
        let mut payload = Vec::with_capacity(16 + 8 + player_key_der.len());
        payload.extend_from_slice(player.as_bytes());
        payload.extend_from_slice(&expires_at.to_be_bytes());
        payload.extend_from_slice(player_key_der);
        payload
    }

    /// Signs a profile-key payload with the fake services key (`SHA1withRSA`).
    ///
    /// The signature is what Mojang would issue in `chat_session_update`; Plank verifies it
    /// against the `/publickeys` set. The key is a fixed test key, not a Mojang key.
    pub fn profile_key_signature(
        player: Uuid,
        expires_at: i64,
        player_key_der: &[u8],
    ) -> Result<Vec<u8>> {
        let payload = Self::profile_key_payload(player, expires_at, player_key_der);
        sign_sha1(&fake_keys().private_der, &payload).context("signing the profile-key payload")
    }
}

impl Drop for FakeServices {
    fn drop(&mut self) {
        self.state.shutdown.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// What the fake remembers between requests.
struct State {
    mode: FakeMode,
    log: Mutex<Vec<FakeRequest>>,
    joins: Mutex<Vec<FakeJoin>>,
    expected_hashes: Mutex<BTreeSet<String>>,
    shutdown: AtomicBool,
}

impl State {
    /// A permissive fake accepts any hash; once a hash is registered, only that set is accepted.
    fn accepts_server_hash(&self, server_id: &str) -> bool {
        let expected = lock(&self.expected_hashes);
        expected.is_empty() || expected.contains(server_id)
    }
}

/// The fixed services key and the bytes derived from it.
struct FakeKeys {
    private_der: Vec<u8>,
    public_der: Vec<u8>,
    public_key_b64: String,
    textures_value: String,
    textures_signature_b64: String,
}

fn fake_keys() -> &'static FakeKeys {
    static KEYS: OnceLock<FakeKeys> = OnceLock::new();
    KEYS.get_or_init(|| {
        FakeKeys::load()
            .unwrap_or_else(|error| panic!("loading the fake services test key: {error}"))
    })
}

impl FakeKeys {
    fn load() -> Result<Self> {
        let private_der = base64_decode(SERVICES_PRIVATE_KEY_DER)
            .context("decoding the fake services test key")?;
        let private = RsaPrivateKey::from_pkcs8_der(&private_der)
            .context("parsing the fake services test key")?;
        let public_der = RsaPublicKey::from(&private)
            .to_public_key_der()
            .context("encoding the fake services public key")?
            .as_bytes()
            .to_vec();
        let textures_signature = sign_sha1(&private_der, TEXTURES_JSON.as_bytes())
            .context("signing the fixed textures property")?;

        Ok(Self {
            private_der,
            public_key_b64: base64_encode(&public_der),
            public_der,
            textures_value: base64_encode(TEXTURES_JSON.as_bytes()),
            textures_signature_b64: base64_encode(&textures_signature),
        })
    }
}

/// One parsed request line plus the routing headers this fake needs.
struct HttpRequest {
    method: String,
    path: String,
    query: String,
    host: Option<String>,
    body: Vec<u8>,
}

enum Reply {
    Status {
        status: u16,
        body: Vec<u8>,
        content_type: &'static str,
    },
    Close,
}

fn serve(listener: &TcpListener, address: SocketAddr, state: &State) {
    let fallback_host = connect_host(address);
    while !state.shutdown.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((stream, _)) => serve_connection(stream, &fallback_host, state),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(POLL_INTERVAL);
            }
            Err(_) => break,
        }
    }
}

fn serve_connection(mut stream: TcpStream, fallback_host: &str, state: &State) {
    // On Windows an accepted stream takes over the listener's non-blocking mode.
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(READ_TIMEOUT));
    let _ = stream.set_write_timeout(Some(WRITE_TIMEOUT));
    let _ = stream.set_nodelay(true);
    let Some(request) = read_request(&mut stream) else {
        return;
    };

    let reply = respond(&request, fallback_host, state);
    let status = match &reply {
        Reply::Status { status, .. } => *status,
        Reply::Close => 0,
    };
    lock(&state.log).push(FakeRequest {
        method: request.method,
        path: request.path,
        query: request.query,
        status,
    });

    if state.shutdown.load(Ordering::Relaxed) {
        return;
    }
    if let Reply::Status {
        status,
        body,
        content_type,
    } = reply
    {
        write_response(&mut stream, status, &body, content_type);
    }
}

fn respond(request: &HttpRequest, fallback_host: &str, state: &State) -> Reply {
    let base = request
        .host
        .as_deref()
        .and_then(sanitized_host)
        .unwrap_or_else(|| fallback_host.to_owned());

    match (request.method.as_str(), request.path.as_str()) {
        ("GET", "/minecraft/client") => Reply::Status {
            status: 200,
            body: discovery_document(&base).into_bytes(),
            content_type: JSON,
        },
        ("GET", "/publickeys") => match state.mode {
            FakeMode::KeysUnavailable => empty(500),
            _ => Reply::Status {
                status: 200,
                body: keys_document().into_bytes(),
                content_type: JSON,
            },
        },
        ("GET", "/session/minecraft/hasJoined") => has_joined(request, state),
        ("POST", "/session/minecraft/join") => join(request, state),
        _ => empty(404),
    }
}

fn has_joined(request: &HttpRequest, state: &State) -> Reply {
    let Some(username) = query_parameter(&request.query, "username") else {
        return empty(400);
    };
    if username.is_empty() {
        return empty(400);
    }
    let Some(server_id) = query_parameter(&request.query, "serverId") else {
        return empty(400);
    };
    match state.mode {
        FakeMode::Online | FakeMode::KeysUnavailable => {
            if state.accepts_server_hash(&server_id) {
                profile_reply(&username)
            } else {
                empty(204)
            }
        }
        FakeMode::Unverified => empty(204),
        FakeMode::ServerError => empty(500),
        FakeMode::Closed => Reply::Close,
        FakeMode::Timeout(delay) => {
            sleep_unless_stopped(state, delay);
            if state.shutdown.load(Ordering::Relaxed) {
                Reply::Close
            } else {
                profile_reply(&username)
            }
        }
    }
}

fn join(request: &HttpRequest, state: &State) -> Reply {
    let Ok(document) = serde_json::from_slice::<Value>(&request.body) else {
        return empty(400);
    };
    let Some(selected_profile) = document
        .get("selectedProfile")
        .and_then(Value::as_str)
        .and_then(|text| Uuid::parse_str(text).ok())
    else {
        return empty(400);
    };
    let Some(server_id) = document.get("serverId").and_then(Value::as_str) else {
        return empty(400);
    };
    lock(&state.joins).push(FakeJoin {
        selected_profile,
        server_id: server_id.to_owned(),
    });
    empty(204)
}

fn profile_reply(username: &str) -> Reply {
    let keys = fake_keys();
    let profile = json!({
        "id": FakeServices::profile_uuid(username).simple().to_string(),
        "name": username,
        "properties": [{
            "name": "textures",
            "value": keys.textures_value.as_str(),
            "signature": keys.textures_signature_b64.as_str(),
        }],
    });
    Reply::Status {
        status: 200,
        body: profile.to_string().into_bytes(),
        content_type: JSON,
    }
}

fn discovery_document(base: &str) -> String {
    json!({
        "environment": "properties",
        "product": "minecraft",
        "discovery": {
            "authentication": {
                "endpoints": {
                    "getPublicKeys": { "uri": format!("http://{base}/publickeys") },
                },
            },
            "session": {
                "endpoints": {
                    "verify": { "uri": format!("http://{base}/session/minecraft/hasJoined") },
                    "join": { "uri": format!("http://{base}/session/minecraft/join") },
                },
            },
        },
    })
    .to_string()
}

fn keys_document() -> String {
    let key = fake_keys().public_key_b64.as_str();
    json!({
        // The fake serves the same key in both lists: the PROFILE_KEY mapping is a live
        // research question and serving both keeps Paper and Plank happy.
        "profilePropertyKeys": [{ "publicKey": key }],
        "playerCertificateKeys": [{ "publicKey": key }],
    })
    .to_string()
}

fn empty(status: u16) -> Reply {
    Reply::Status {
        status,
        body: Vec::new(),
        content_type: JSON,
    }
}

const JSON: &str = "application/json";

/// Reads one HTTP/1.1 request. Oversized heads or bodies close the connection.
fn read_request(stream: &mut TcpStream) -> Option<HttpRequest> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 1024];
    let head_end = loop {
        if let Some(position) = find_head_end(&buffer) {
            break position;
        }
        if buffer.len() > MAX_REQUEST_HEAD {
            return None;
        }
        let read = stream.read(&mut chunk).ok()?;
        if read == 0 {
            return None;
        }
        buffer.extend_from_slice(&chunk[..read]);
    };

    let head = std::str::from_utf8(&buffer[..head_end]).ok()?;
    let mut lines = head.lines();
    let mut first = lines.next()?.split_whitespace();
    let method = first.next()?.to_owned();
    let target = first.next()?;
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let host = header(head, "host").and_then(sanitized_host);
    let content_length = header(head, "content-length")
        .and_then(|text| text.parse::<usize>().ok())
        .unwrap_or(0);
    if content_length > MAX_REQUEST_BODY {
        return None;
    }

    let body_start = head_end + 4;
    let mut body = buffer.get(body_start..).unwrap_or(&[]).to_vec();
    while body.len() < content_length {
        let read = stream.read(&mut chunk).ok()?;
        if read == 0 {
            return None;
        }
        body.extend_from_slice(&chunk[..read]);
    }
    body.truncate(content_length);

    Some(HttpRequest {
        method,
        path: path.to_owned(),
        query: query.to_owned(),
        host,
        body,
    })
}

fn find_head_end(buffer: &[u8]) -> Option<usize> {
    buffer.windows(4).position(|window| window == b"\r\n\r\n")
}

fn header<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    head.lines().skip(1).find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.trim().eq_ignore_ascii_case(name).then(|| value.trim())
    })
}

/// Accepts only characters that can appear in a host name and port, so the value can be placed
/// back into a URL.
fn sanitized_host(host: &str) -> Option<String> {
    if host.is_empty() || host.len() > 255 {
        return None;
    }
    let valid = host.bytes().all(|byte| {
        byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b':' | b'[' | b']' | b'_')
    });
    valid.then(|| host.to_owned())
}

fn write_response(stream: &mut TcpStream, status: u16, body: &[u8], content_type: &str) {
    let reason = match status {
        200 => "OK",
        204 => "No Content",
        400 => "Bad Request",
        404 => "Not Found",
        413 => "Payload Too Large",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "Status",
    };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

fn query_parameter(query: &str, name: &str) -> Option<String> {
    query.split('&').find_map(|pair| {
        let (key, value) = pair.split_once('=')?;
        (percent_decode(key) == name).then(|| percent_decode(value))
    })
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && index + 2 < bytes.len()
            && let (Some(high), Some(low)) =
                (hex_value(bytes[index + 1]), hex_value(bytes[index + 2]))
        {
            decoded.push(high * 16 + low);
            index += 3;
            continue;
        }
        decoded.push(if bytes[index] == b'+' {
            b' '
        } else {
            bytes[index]
        });
        index += 1;
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn connect_host(address: SocketAddr) -> String {
    let ip = if address.ip().is_unspecified() {
        IpAddr::V4(Ipv4Addr::LOCALHOST)
    } else {
        address.ip()
    };
    SocketAddr::new(ip, address.port()).to_string()
}

fn path_with_slash(path: &str) -> String {
    if path.starts_with('/') {
        path.to_owned()
    } else {
        format!("/{path}")
    }
}

fn sleep_unless_stopped(state: &State, delay: Duration) {
    let mut remaining = delay;
    while !remaining.is_zero() && !state.shutdown.load(Ordering::Relaxed) {
        let slice = remaining.min(FAULT_POLL_INTERVAL);
        thread::sleep(slice);
        remaining = remaining.saturating_sub(slice);
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

const BASE64_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64_encode(bytes: &[u8]) -> String {
    let mut encoded = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let first = chunk[0];
        let second = chunk.get(1).copied().unwrap_or(0);
        let third = chunk.get(2).copied().unwrap_or(0);
        encoded.push(char::from(BASE64_ALPHABET[usize::from(first >> 2)]));
        encoded.push(char::from(
            BASE64_ALPHABET[usize::from(((first & 0x03) << 4) | (second >> 4))],
        ));
        if chunk.len() > 1 {
            encoded.push(char::from(
                BASE64_ALPHABET[usize::from(((second & 0x0f) << 2) | (third >> 6))],
            ));
        } else {
            encoded.push('=');
        }
        if chunk.len() > 2 {
            encoded.push(char::from(BASE64_ALPHABET[usize::from(third & 0x3f)]));
        } else {
            encoded.push('=');
        }
    }
    encoded
}

fn base64_decode(text: &str) -> Result<Vec<u8>> {
    let mut decoded = Vec::with_capacity(text.len() / 4 * 3);
    let mut quartet = [0u8; 4];
    let mut filled = 0;
    for byte in text.bytes() {
        if byte == b'=' {
            break;
        }
        let Some(value) = base64_value(byte) else {
            continue;
        };
        quartet[filled] = value;
        filled += 1;
        if filled == 4 {
            decoded.push((quartet[0] << 2) | (quartet[1] >> 4));
            decoded.push(((quartet[1] & 0x0f) << 4) | (quartet[2] >> 2));
            decoded.push(((quartet[2] & 0x03) << 6) | quartet[3]);
            filled = 0;
        }
    }
    match filled {
        0 => {}
        2 => decoded.push((quartet[0] << 2) | (quartet[1] >> 4)),
        3 => {
            decoded.push((quartet[0] << 2) | (quartet[1] >> 4));
            decoded.push(((quartet[1] & 0x0f) << 4) | (quartet[2] >> 2));
        }
        _ => anyhow::bail!("truncated base64 input"),
    }
    Ok(decoded)
}

fn base64_value(byte: u8) -> Option<u8> {
    match byte {
        b'A'..=b'Z' => Some(byte - b'A'),
        b'a'..=b'z' => Some(byte - b'a' + 26),
        b'0'..=b'9' => Some(byte - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::time::Instant;

    use plank_protocol::crypto::{PlayerKey, verify_sha1};

    use super::*;

    fn start(mode: FakeMode) -> FakeServices {
        FakeServices::start("127.0.0.1:0".parse().expect("loopback address"), mode)
            .expect("start the fake services")
    }

    fn send(address: SocketAddr, head: &str, body: &[u8]) -> Option<(u16, Vec<u8>)> {
        let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(1)).ok()?;
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("set read timeout");
        stream.write_all(head.as_bytes()).ok()?;
        stream.write_all(body).ok()?;
        let mut response = Vec::new();
        stream.read_to_end(&mut response).ok()?;
        if response.is_empty() {
            return None;
        }
        let head_end = find_head_end(&response)?;
        let head = std::str::from_utf8(&response[..head_end]).ok()?;
        let status = head
            .lines()
            .next()?
            .split_whitespace()
            .nth(1)?
            .parse()
            .ok()?;
        Some((status, response[head_end + 4..].to_vec()))
    }

    fn get(services: &FakeServices, path: &str, host: Option<&str>) -> Option<(u16, Vec<u8>)> {
        let host = host.map_or_else(|| connect_host(services.address()), str::to_owned);
        send(
            services.address(),
            &format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"),
            b"",
        )
    }

    fn post(services: &FakeServices, path: &str, body: &str) -> Option<(u16, Vec<u8>)> {
        send(
            services.address(),
            &format!(
                "POST {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            ),
            body.as_bytes(),
        )
    }

    fn json_body(response: &(u16, Vec<u8>)) -> Value {
        serde_json::from_slice(&response.1).expect("json response")
    }

    #[test]
    fn base64_matches_the_rfc_4648_vectors() {
        for (bytes, expected) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64_encode(bytes.as_bytes()), expected);
        }
        assert_eq!(
            base64_decode("Zm9vYmFy").expect("decode"),
            b"foobar".to_vec()
        );
        assert_eq!(
            base64_decode(SERVICES_PRIVATE_KEY_DER).expect("decode the fixture"),
            fake_keys().private_der
        );
    }

    #[test]
    fn discovery_points_back_at_the_fake() {
        let services = start(FakeMode::Online);
        let response = get(&services, "/minecraft/client", None).expect("discovery response");
        assert_eq!(response.0, 200);
        let document = json_body(&response);
        let endpoints = &document["discovery"];
        assert_eq!(
            endpoints["session"]["endpoints"]["verify"]["uri"],
            services.url("/session/minecraft/hasJoined")
        );
        assert_eq!(
            endpoints["session"]["endpoints"]["join"]["uri"],
            services.url("/session/minecraft/join")
        );
        assert_eq!(
            endpoints["authentication"]["endpoints"]["getPublicKeys"]["uri"],
            services.url("/publickeys")
        );
        assert_eq!(services.requests_for("/minecraft/client"), 1);
    }

    #[test]
    fn discovery_uses_the_host_header_for_docker_reachability() {
        let services = start(FakeMode::Online);
        assert_eq!(
            connect_host("0.0.0.0:1234".parse().expect("address")),
            "127.0.0.1:1234"
        );
        let response = get(
            &services,
            "/minecraft/client",
            Some("host.docker.internal:18080"),
        )
        .expect("discovery response");
        let document = json_body(&response);
        assert_eq!(
            document["discovery"]["session"]["endpoints"]["verify"]["uri"],
            "http://host.docker.internal:18080/session/minecraft/hasJoined"
        );
        assert_eq!(
            services.url_for_host("host.docker.internal:18080", "/minecraft/client"),
            "http://host.docker.internal:18080/minecraft/client"
        );
    }

    #[test]
    fn has_joined_returns_a_deterministic_signed_profile() {
        let services = start(FakeMode::Online);
        let response = get(
            &services,
            "/session/minecraft/hasJoined?username=Spike%20User&serverId=-5eea2c89",
            None,
        )
        .expect("hasJoined response");
        assert_eq!(response.0, 200);
        let document = json_body(&response);
        let online = FakeServices::profile_uuid("Spike User");
        assert_eq!(document["id"], online.simple().to_string());
        assert_ne!(
            online,
            plank_types::offline_uuid("Spike User"),
            "the fake online UUID must not look like an offline fallback"
        );
        assert_eq!(online, FakeServices::profile_uuid("Spike User"));
        assert_eq!(document["name"], "Spike User");
        assert_eq!(document["properties"][0]["name"], "textures");
        assert!(verify_sha1(
            &FakeServices::services_key_der(),
            TEXTURES_JSON.as_bytes(),
            &base64_decode(&fake_keys().textures_signature_b64).expect("decode the signature")
        ));
        assert_eq!(
            document["properties"][0]["signature"],
            fake_keys().textures_signature_b64
        );
        assert_eq!(
            document["properties"][0]["value"],
            fake_keys().textures_value
        );
        assert_eq!(
            FakeServices::textures_property(),
            ProfileProperty {
                name: "textures".to_owned(),
                value: fake_keys().textures_value.clone(),
                signature: Some(fake_keys().textures_signature_b64.clone()),
            }
        );
        assert_eq!(
            services.requests()[0].parameter("username").as_deref(),
            Some("Spike User")
        );
        assert_eq!(
            services.requests()[0].parameter("serverId").as_deref(),
            Some("-5eea2c89")
        );
    }

    #[test]
    fn public_keys_serve_the_test_key_in_both_lists() {
        let services = start(FakeMode::Online);
        let response = get(&services, "/publickeys", None).expect("publickeys response");
        assert_eq!(response.0, 200);
        let document = json_body(&response);
        let expected = base64_encode(&FakeServices::services_key_der());
        assert_eq!(document["profilePropertyKeys"][0]["publicKey"], expected);
        assert_eq!(document["playerCertificateKeys"][0]["publicKey"], expected);
        PlayerKey::parse(&FakeServices::services_key_der()).expect("the served key is SPKI DER");
    }

    #[test]
    fn join_records_the_pair_without_the_access_token() {
        let services = start(FakeMode::Online);
        let body = r#"{"accessToken":"super-secret-token","selectedProfile":"069a79f444e94726a5befca90e38aaf5","serverId":"-1234abcd"}"#;
        let response = post(&services, "/session/minecraft/join", body).expect("join response");
        assert_eq!(response.0, 204);
        assert_eq!(
            services.joins(),
            [FakeJoin {
                selected_profile: Uuid::parse_str("069a79f444e94726a5befca90e38aaf5")
                    .expect("uuid"),
                server_id: "-1234abcd".to_owned(),
            }]
        );
        let rendered = format!("{:?} {:?}", services.requests(), services.joins());
        assert!(!rendered.contains("super-secret-token"));
        assert!(!rendered.contains("accessToken"));
    }

    #[test]
    fn invalid_join_documents_are_rejected_without_record() {
        let services = start(FakeMode::Online);
        for body in [
            "",
            "not json",
            "{}",
            r#"{"accessToken":"x","serverId":"-1"}"#,
            r#"{"accessToken":"x","selectedProfile":"not-a-uuid","serverId":"-1"}"#,
            r#"{"accessToken":"x","selectedProfile":"069a79f444e94726a5befca90e38aaf5"}"#,
        ] {
            let response = post(&services, "/session/minecraft/join", body).expect("join response");
            assert_eq!(response.0, 400, "accepted invalid body {body:?}");
        }
        assert!(services.joins().is_empty());
    }

    #[test]
    fn the_request_log_is_sanitized_and_counts_paths() {
        let services = start(FakeMode::Online);
        get(
            &services,
            "/session/minecraft/hasJoined?username=Alex&serverId=hash&ip=203.0.113.7",
            None,
        );
        get(
            &services,
            "/session/minecraft/hasJoined?username=Alex&serverId=hash",
            None,
        );
        let requests = services.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(services.requests_for("/session/minecraft/hasJoined"), 2);
        assert_eq!(requests[0].method, "GET");
        assert_eq!(requests[0].path, "/session/minecraft/hasJoined");
        assert_eq!(requests[0].parameter("serverId").as_deref(), Some("hash"));
        assert_eq!(requests[0].parameter("ip").as_deref(), Some("203.0.113.7"));
        assert_eq!(requests[1].parameter("ip"), None);
        let rendered = format!("{requests:?}");
        assert!(!rendered.contains(&fake_private_key_fragment()));
        assert!(!rendered.contains(&fake_keys().public_key_b64));
    }

    fn fake_private_key_fragment() -> String {
        SERVICES_PRIVATE_KEY_DER[..64].to_owned()
    }

    #[test]
    fn unverified_mode_answers_204() {
        let services = start(FakeMode::Unverified);
        let response = get(
            &services,
            "/session/minecraft/hasJoined?username=Alex&serverId=hash",
            None,
        )
        .expect("hasJoined response");
        assert_eq!(response.0, 204);
        assert!(response.1.is_empty());
    }

    #[test]
    fn server_error_mode_answers_500() {
        let services = start(FakeMode::ServerError);
        let response = get(
            &services,
            "/session/minecraft/hasJoined?username=Alex&serverId=hash",
            None,
        )
        .expect("hasJoined response");
        assert_eq!(response.0, 500);
    }

    #[test]
    fn online_profile_uuids_are_distinct_from_offline_for_the_same_name() {
        for name in ["Alex", "Spike_User", "a"] {
            let online = FakeServices::profile_uuid(name);
            assert_ne!(
                online,
                plank_types::offline_uuid(name),
                "online and offline UUIDs collide for {name}"
            );
            assert_eq!(
                online,
                FakeServices::profile_uuid(name),
                "stable UUID for {name}"
            );
        }
        assert_ne!(
            FakeServices::profile_uuid("Alex"),
            FakeServices::profile_uuid("Steve")
        );
    }

    #[test]
    fn strict_mode_requires_the_registered_server_hash() {
        let services = start(FakeMode::Online);
        services.expect_server_hash("registered-hash");
        let accepted = get(
            &services,
            "/session/minecraft/hasJoined?username=Alex&serverId=registered-hash",
            None,
        )
        .expect("hasJoined response");
        assert_eq!(accepted.0, 200);
        let rejected = get(
            &services,
            "/session/minecraft/hasJoined?username=Alex&serverId=other-hash",
            None,
        )
        .expect("hasJoined response");
        assert_eq!(rejected.0, 204);
    }

    #[test]
    fn an_empty_username_is_rejected_and_plus_decodes_as_space() {
        let services = start(FakeMode::Online);
        assert_eq!(
            get(
                &services,
                "/session/minecraft/hasJoined?username=&serverId=hash",
                None
            )
            .expect("response")
            .0,
            400
        );
        assert_eq!(percent_decode("Spike+User%2FA"), "Spike User/A");
    }

    #[test]
    fn a_wildcard_bind_serves_discovery_on_loopback() {
        let services = FakeServices::start(
            "0.0.0.0:0".parse().expect("wildcard address"),
            FakeMode::Online,
        )
        .expect("start the wildcard fake");
        let target = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), services.address().port());
        let host = connect_host(target);
        let response = send(
            target,
            &format!("GET /minecraft/client HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"),
            b"",
        )
        .expect("discovery response");
        assert_eq!(response.0, 200);
        let document = json_body(&response);
        assert_eq!(
            document["discovery"]["session"]["endpoints"]["verify"]["uri"],
            format!("http://{host}/session/minecraft/hasJoined")
        );
    }

    #[test]
    fn faults_only_affect_has_joined() {
        for mode in [
            FakeMode::Unverified,
            FakeMode::ServerError,
            FakeMode::Closed,
            FakeMode::Timeout(Duration::from_millis(10)),
        ] {
            let services = start(mode);
            let discovery = get(&services, "/minecraft/client", None).expect("discovery");
            assert_eq!(discovery.0, 200, "discovery in {mode:?}");
            let join = post(
                &services,
                "/session/minecraft/join",
                r#"{"selectedProfile":"069a79f444e94726a5befca90e38aaf5","serverId":"-1"}"#,
            )
            .expect("join response");
            assert_eq!(join.0, 204, "join in {mode:?}");
        }
    }

    #[test]
    fn closed_mode_drops_the_connection() {
        let services = start(FakeMode::Closed);
        assert!(
            get(
                &services,
                "/session/minecraft/hasJoined?username=Alex&serverId=hash",
                None
            )
            .is_none()
        );
        assert_eq!(services.requests_for("/session/minecraft/hasJoined"), 1);
        assert_eq!(services.requests()[0].status, 0);
    }

    #[test]
    fn timeout_mode_delays_the_answer() {
        let services = start(FakeMode::Timeout(Duration::from_millis(250)));
        let started = Instant::now();
        let response = get(
            &services,
            "/session/minecraft/hasJoined?username=Alex&serverId=hash",
            None,
        )
        .expect("hasJoined response");
        assert_eq!(response.0, 200);
        assert!(started.elapsed() >= Duration::from_millis(200));
    }

    #[test]
    fn keys_unavailable_keeps_logins_working() {
        let services = start(FakeMode::KeysUnavailable);
        let keys = get(&services, "/publickeys", None).expect("publickeys response");
        assert_eq!(keys.0, 500);
        let profile = get(
            &services,
            "/session/minecraft/hasJoined?username=Alex&serverId=hash",
            None,
        )
        .expect("hasJoined response");
        assert_eq!(profile.0, 200);
    }

    #[test]
    fn missing_has_joined_parameters_are_400_and_unknown_routes_404() {
        let services = start(FakeMode::Online);
        assert_eq!(
            get(
                &services,
                "/session/minecraft/hasJoined?username=Alex",
                None
            )
            .expect("response")
            .0,
            400
        );
        assert_eq!(
            get(&services, "/session/minecraft/hasJoined?serverId=x", None)
                .expect("response")
                .0,
            400
        );
        assert_eq!(get(&services, "/nope", None).expect("response").0, 404);
    }

    #[test]
    fn the_fixed_verification_payload_verifies_and_rejects_tampering() {
        let player = Uuid::from_u128(0x0011_2233_4455_6677_8899_aabb_ccdd_eeff);
        let player_key = PlayerKey::parse(&FakeServices::services_key_der())
            .expect("the fixture key parses as SPKI");
        let expires = 1_700_000_000_000i64;
        let key_der = FakeServices::services_key_der();
        let payload = FakeServices::profile_key_payload(player, expires, &key_der);
        let mut expected = Vec::new();
        expected.extend_from_slice(player.as_bytes());
        expected.extend_from_slice(&expires.to_be_bytes());
        expected.extend_from_slice(&key_der);
        assert_eq!(payload, expected, "UUID || expiry millis || SPKI DER");
        assert_eq!(key_der.len(), 550, "RSA-4096 SPKI DER length");
        let signature = FakeServices::profile_key_signature(player, expires, &key_der)
            .expect("sign the payload");
        assert!(verify_sha1(&key_der, &payload, &signature));
        assert!(!player_key.verify_sha256(&payload, &signature));
        assert_eq!(signature.len(), 512, "RSA-4096 SHA1withRSA signature");
        assert_eq!(
            signature,
            FakeServices::profile_key_signature(player, expires, &key_der).expect("sign again")
        );
        assert!(!verify_sha1(
            &key_der,
            &FakeServices::profile_key_payload(player, expires + 1, &key_der),
            &signature
        ));
    }

    #[test]
    fn dropping_stops_the_thread_and_closes_the_port() {
        let services = start(FakeMode::Online);
        let address = services.address();
        let started = Instant::now();
        drop(services);
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(TcpStream::connect_timeout(&address, Duration::from_millis(200)).is_err());
    }

    #[test]
    fn dropping_interrupts_a_pending_timeout_fault() {
        let services = start(FakeMode::Timeout(Duration::from_secs(30)));
        let address = services.address();
        let client = thread::spawn(move || {
            let head = "GET /session/minecraft/hasJoined?username=Alex&serverId=hash HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n";
            send(address, head, b"")
        });
        thread::sleep(Duration::from_millis(100));
        let started = Instant::now();
        drop(services);
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(client.join().expect("client thread").is_none());
    }

    #[test]
    fn an_oversized_request_body_closes_the_connection() {
        let services = start(FakeMode::Online);
        let address = services.address();
        let mut stream = TcpStream::connect(address).expect("connect");
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("set read timeout");
        let head = format!(
            "POST /session/minecraft/join HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: {}\r\n\r\n",
            MAX_REQUEST_BODY + 1
        );
        stream.write_all(head.as_bytes()).expect("write head");
        let mut response = Vec::new();
        assert_eq!(stream.read_to_end(&mut response).expect("read"), 0);
        // The fake is still usable after rejecting one oversized request.
        let alive = get(&services, "/minecraft/client", None).expect("discovery response");
        assert_eq!(alive.0, 200);
    }
}
