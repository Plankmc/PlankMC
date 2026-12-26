//! The Mojang session server check for online-mode logins.
//!
//! [`AuthClient`] resolves the session endpoint through the discovery document once, caches it,
//! and maps the `hasJoined` answer onto [`AuthOutcome`]. The profile name is deliberately not
//! taken from the response: the port returns only the UUID and the signed properties, and the
//! caller keeps the name the client asked for.
//!
//! The UUID must be the undashed 32-hex form the session server sends, and properties follow
//! the D16 limits (16 entries; name 64, value 32767, signature 1024 bytes): anything beyond
//! them is `Unverified`, never silently truncated.

use std::sync::{Arc, Mutex};

use plank_ports::{
    AuthOutcome, AuthenticatedProfile, Authenticator, ProfileLookup, ProfileResolver,
    ResolvedProfile, SessionQuery, UserCache,
};
use plank_types::{GameProfile, ProfileProperty, offline_uuid};
use serde::Deserialize;
use uuid::Uuid;

use crate::AuthSettings;
use crate::discovery::Discovery;

/// The maximum number of profile properties accepted from the session server.
const MAX_PROFILE_PROPERTIES: usize = 16;
/// Longest profile property name accepted (D16).
const MAX_PROPERTY_NAME: usize = 64;
/// Longest profile property value accepted (D16).
const MAX_PROPERTY_VALUE: usize = 32_767;
/// Longest profile property signature accepted (D16).
const MAX_PROPERTY_SIGNATURE: usize = 1_024;

/// Authenticates players against the Minecraft session server over a shared blocking agent.
pub struct AuthClient {
    settings: AuthSettings,
    agent: ureq::Agent,
    discovery: Mutex<Option<Discovery>>,
    /// Whether an unknown name resolves to its offline UUID (a server that
    /// does not use authentication, vanilla's `resolveOfflineUsers`).
    offline_fallback: bool,
    /// The resolver caches (`ProfileResolver.Cached`): name and id lookups
    /// with a ten-minute access expiry and 256 entries, plus the name-to-id
    /// cache (a month, like the user cache file's entries).
    caches: Mutex<ProfileCaches>,
}

#[derive(Default)]
struct ProfileCaches {
    by_name: std::collections::HashMap<String, (Option<ResolvedProfile>, std::time::Instant)>,
    by_id: std::collections::HashMap<Uuid, (Option<ResolvedProfile>, std::time::Instant)>,
    name_to_id: std::collections::HashMap<String, (Uuid, std::time::Instant)>,
}

/// How long a resolver cache entry lives without an access (vanilla's
/// `expireAfterAccess(Duration.ofMinutes(10))`).
const PROFILE_CACHE_TTL: std::time::Duration = std::time::Duration::from_mins(10);
/// How long a name-to-id entry lives (the user cache's one month).
const NAME_CACHE_TTL: std::time::Duration = std::time::Duration::from_hours(24 * 30);
/// The resolver caches' size (vanilla's `maximumSize(256)`).
const PROFILE_CACHE_MAX: usize = 256;
/// The production profile name-lookup endpoint template.
const PROFILE_LOOKUP_URL: &str =
    "https://api.minecraftservices.com/minecraft/profile/lookup/name/{name}";

impl AuthClient {
    /// Creates a client with the production HTTP limits.
    pub fn new(settings: AuthSettings) -> Self {
        Self {
            settings,
            agent: crate::http::agent(),
            discovery: Mutex::new(None),
            offline_fallback: false,
            caches: Mutex::new(ProfileCaches::default()),
        }
    }

    /// Sets whether unknown names resolve to their offline UUID (vanilla's
    /// `resolveOfflineUsers(!usesAuthentication())`).
    #[must_use]
    pub fn with_offline_fallback(mut self, offline: bool) -> Self {
        self.offline_fallback = offline;
        self
    }

    #[cfg(test)]
    pub(crate) fn with_agent(settings: AuthSettings, agent: ureq::Agent) -> Self {
        Self {
            settings,
            agent,
            discovery: Mutex::new(None),
            offline_fallback: false,
            caches: Mutex::new(ProfileCaches::default()),
        }
    }

    fn discover(&self) -> Option<Discovery> {
        let cached = match self.discovery.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        };
        if cached.is_some() {
            return cached;
        }
        let discovery = Discovery::fetch(&self.agent, &self.settings).ok()?;
        match self.discovery.lock() {
            Ok(mut guard) => *guard = Some(discovery.clone()),
            Err(poisoned) => *poisoned.into_inner() = Some(discovery.clone()),
        }
        Some(discovery)
    }
}

impl Authenticator for AuthClient {
    fn has_joined(&self, query: &SessionQuery) -> AuthOutcome {
        let Some(discovery) = self.discover() else {
            return AuthOutcome::Unavailable;
        };
        let url = session_url(&discovery.verify, query);
        let Ok(response) = crate::http::get(&self.agent, &url) else {
            return AuthOutcome::Unavailable;
        };
        match response.status {
            200..=299 => profile_from_body(&response.body),
            500..=599 => AuthOutcome::Unavailable,
            _ => AuthOutcome::Unverified,
        }
    }
}

/// Vanilla's `StringUtil.isValidPlayerName`.
fn valid_player_name(name: &str) -> bool {
    name.chars().count() <= 16 && name.chars().all(|c| c > ' ' && (c as u32) < 127)
}

/// A cache lookup's answer: a hit (which may still be an empty profile) or a miss.
enum CacheHit {
    Hit(Option<ResolvedProfile>),
    Miss,
}

fn cache_get<T>(
    map: &mut std::collections::HashMap<T, (Option<ResolvedProfile>, std::time::Instant)>,
    key: &T,
    ttl: std::time::Duration,
) -> CacheHit
where
    T: Clone + Eq + std::hash::Hash,
{
    let now = std::time::Instant::now();
    match map.get_mut(key) {
        Some((value, accessed)) if now.duration_since(*accessed) <= ttl => {
            *accessed = now;
            CacheHit::Hit(value.clone())
        }
        Some(_) => {
            map.remove(key);
            CacheHit::Miss
        }
        None => CacheHit::Miss,
    }
}

fn cache_put<T: Eq + std::hash::Hash + Clone>(
    map: &mut std::collections::HashMap<T, (Option<ResolvedProfile>, std::time::Instant)>,
    key: T,
    value: Option<ResolvedProfile>,
) {
    if map.len() >= PROFILE_CACHE_MAX {
        let oldest = map
            .iter()
            .min_by_key(|(_, (_, accessed))| *accessed)
            .map(|(key, _)| <T as Clone>::clone(key));
        if let Some(oldest) = oldest {
            map.remove(&oldest);
        }
    }
    map.insert(key, (value, std::time::Instant::now()));
}

impl AuthClient {
    fn locks(&self) -> std::sync::MutexGuard<'_, ProfileCaches> {
        match self.caches.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    /// The name-to-id step of vanilla's cached resolver: the name cache, then
    /// the profile repository's name lookup, then (when the server does not
    /// authenticate) the offline UUID.
    fn lookup_name_to_id(&self, name: &str) -> Option<Uuid> {
        let key = name.to_lowercase();
        {
            let mut caches = self.locks();
            let now = std::time::Instant::now();
            match caches.name_to_id.get_mut(&key) {
                Some((id, accessed)) if now.duration_since(*accessed) <= NAME_CACHE_TTL => {
                    *accessed = now;
                    return Some(*id);
                }
                Some(_) => {
                    caches.name_to_id.remove(&key);
                }
                None => {}
            }
        }
        let found = self
            .lookup_document(&key)
            .and_then(|document| document.id.as_deref().and_then(parse_profile_id));
        let id = found.or_else(|| self.offline_fallback.then(|| offline_uuid(&key)))?;
        self.locks()
            .name_to_id
            .insert(key, (id, std::time::Instant::now()));
        Some(id)
    }

    /// The profile document of `id` from the session server, with signed
    /// properties (`unsigned=false`, the cached resolver's secure
    /// `fetchProfile(id, true)`).
    fn fetch_profile_document(&self, id: Uuid) -> Option<ResolvedProfile> {
        let Some(discovery) = self.discover() else {
            tracing::warn!("profile lookup failed (discovery): no usable service document");
            return None;
        };
        let base = discovery
            .verify
            .strip_suffix("/hasJoined")
            .unwrap_or_else(|| match discovery.verify.rfind('/') {
                Some(index) => &discovery.verify[..index],
                None => &discovery.verify,
            });
        let url = format!("{base}/profile/{}?unsigned=false", id.simple());
        let body = self.lookup_body("profile", &url)?;
        resolved_profile_from_body(&body)
    }

    /// The body of a successful lookup request. A failure is logged with the kind of
    /// request and the HTTP status, or that no answer came: never the URL, which holds
    /// the name or id asked for. A 404 is how the service says "no such profile".
    fn lookup_body(&self, request: &str, url: &str) -> Option<Vec<u8>> {
        match crate::http::get(&self.agent, url) {
            Ok(response) if (200..300).contains(&response.status) => Some(response.body),
            Ok(response) if response.status == 404 => None,
            Ok(response) => {
                let status = response.status;
                tracing::warn!("profile lookup failed ({request}): HTTP status {status}");
                None
            }
            Err(crate::http::HttpError::Unreachable) => {
                tracing::warn!("profile lookup failed ({request}): no connection");
                None
            }
            Err(crate::http::HttpError::Request) => {
                tracing::warn!("profile lookup failed ({request}): request failed");
                None
            }
            Err(crate::http::HttpError::BodyTooLarge) => {
                tracing::warn!("profile lookup failed ({request}): answer too large");
                None
            }
        }
    }

    /// The name-lookup document of the lower-cased `key` from the configured
    /// profile endpoint (`None` on any failure: the agent's timeouts bound the
    /// wait). The name goes in as one path segment: a greedy command argument
    /// may carry `/`, `?`, `#` or `%`, none of which may reshape the request
    /// (the official repository lookup encodes the segment too).
    fn lookup_document(&self, key: &str) -> Option<LookupNameDocument> {
        let template = self
            .settings
            .profile_lookup_url
            .as_deref()
            .filter(|url| !url.is_empty())
            .unwrap_or(PROFILE_LOOKUP_URL);
        let url = template.replace("{name}", &encode_path_segment(key));
        let body = self.lookup_body("name", &url)?;
        serde_json::from_slice(&body).ok()
    }

    /// The profile named `name` by the name-lookup endpoint alone (the profile
    /// repository's `findProfileByName`): its id and the name as reported. An
    /// invalid player name never asks.
    pub fn lookup_by_name(&self, name: &str) -> Option<ResolvedProfile> {
        if !valid_player_name(name) {
            return None;
        }
        let key = name.to_lowercase();
        let document = self.lookup_document(&key)?;
        let id = document.id.as_deref().and_then(parse_profile_id)?;
        let reported = document
            .name
            .filter(|reported| !reported.is_empty())
            .unwrap_or(key);
        Some(ResolvedProfile {
            id,
            name: reported,
            properties: Vec::new(),
        })
    }
}

impl ProfileLookup for AuthClient {
    fn fetch_by_name(&self, name: &str) -> Option<ResolvedProfile> {
        if !valid_player_name(name) {
            return None;
        }
        if let CacheHit::Hit(hit) = cache_get(
            &mut self.locks().by_name,
            &name.to_owned(),
            PROFILE_CACHE_TTL,
        ) {
            return hit;
        }
        let result = self
            .lookup_name_to_id(name)
            .and_then(|id| self.fetch_by_id(id));
        cache_put(&mut self.locks().by_name, name.to_owned(), result.clone());
        result
    }

    fn fetch_by_id(&self, id: Uuid) -> Option<ResolvedProfile> {
        if let CacheHit::Hit(hit) = cache_get(&mut self.locks().by_id, &id, PROFILE_CACHE_TTL) {
            return hit;
        }
        let result = self.fetch_profile_document(id);
        cache_put(&mut self.locks().by_id, id, result.clone());
        result
    }
}

/// The admin commands' name resolution (vanilla's `CachedUserNameToIdResolver`, with
/// Paper's policy): the user cache first, keyed by the lower-cased name and keeping the
/// recorded case; on a miss, in online or proxy online mode the profile lookup by name,
/// otherwise the offline profile of the name as typed. Every profile the lookup steps
/// produce is recorded in the user cache, as the official resolver saves it.
pub struct CachedProfileResolver {
    cache: Arc<dyn UserCache>,
    client: Arc<AuthClient>,
    /// Online mode or an authenticating proxy (`proxy_online_mode`): only then does the
    /// profile service get asked, and only then is there no offline fallback.
    proxy_online: bool,
}

impl CachedProfileResolver {
    /// A resolver over `cache` and the profile client, for the given mode.
    pub fn new(cache: Arc<dyn UserCache>, client: Arc<AuthClient>, proxy_online: bool) -> Self {
        Self {
            cache,
            client,
            proxy_online,
        }
    }
}

impl ProfileResolver for CachedProfileResolver {
    fn resolve(&self, name: &str) -> Option<GameProfile> {
        if name.trim().is_empty() {
            return None;
        }
        if let Some(cached) = self.cache.by_name(name) {
            return Some(cached);
        }
        if self.proxy_online {
            return None;
        }
        let offline = GameProfile::offline(name);
        self.cache.record(&offline.name, offline.id);
        Some(offline)
    }

    fn needs_network(&self, name: &str) -> bool {
        self.proxy_online && valid_player_name(name) && self.cache.by_name(name).is_none()
    }

    fn lookup_network(&self, name: &str) -> Option<GameProfile> {
        if !self.proxy_online {
            return self.resolve(name);
        }
        let found = self.client.lookup_by_name(name)?;
        let profile = GameProfile {
            id: found.id,
            name: found.name,
            properties: found.properties,
        };
        self.cache.record(&profile.name, profile.id);
        Some(profile)
    }
}

#[derive(Deserialize)]
struct LookupNameDocument {
    id: Option<String>,
    name: Option<String>,
}

#[derive(Deserialize)]
struct ProfileDocument {
    id: Option<String>,
    name: Option<String>,
    properties: Option<Vec<SessionProperty>>,
}

/// Parses a profile document keeping the reported name (the session server's
/// profile answer; the `hasJoined` answer's name is the request's, not read).
fn resolved_profile_from_body(body: &[u8]) -> Option<ResolvedProfile> {
    if body.is_empty() {
        return None;
    }
    let document: ProfileDocument = serde_json::from_slice(body).ok()?;
    let id = document.id.as_deref().and_then(parse_profile_id)?;
    let properties = document.properties.unwrap_or_default();
    if properties.len() > MAX_PROFILE_PROPERTIES {
        return None;
    }
    let mut accepted = Vec::with_capacity(properties.len());
    for property in properties {
        let (Some(name), Some(value)) = (property.name, property.value) else {
            return None;
        };
        if name.len() > MAX_PROPERTY_NAME
            || value.len() > MAX_PROPERTY_VALUE
            || property
                .signature
                .as_ref()
                .is_some_and(|signature| signature.len() > MAX_PROPERTY_SIGNATURE)
        {
            return None;
        }
        accepted.push(ProfileProperty {
            name,
            value,
            signature: property.signature,
        });
    }
    Some(ResolvedProfile {
        id,
        name: document.name.unwrap_or_default(),
        properties: accepted,
    })
}

/// Percent-encodes `value` as a single URL path segment (unreserved
/// characters pass through, everything else becomes `%XX`). A value that
/// is exactly `.` or `..` is encoded anyway: those are dot segments, and
/// a client normalizing them would reshape the request.
fn encode_path_segment(value: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    if value == "." {
        return "%2E".to_owned();
    }
    if value == ".." {
        return "%2E%2E".to_owned();
    }
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push('%');
            out.push(char::from(HEX[usize::from(byte >> 4)]));
            out.push(char::from(HEX[usize::from(byte & 0xF)]));
        }
    }
    out
}

fn session_url(base: &str, query: &SessionQuery) -> String {
    let mut url = String::with_capacity(base.len() + 64);
    url.push_str(base);
    url.push(if base.contains('?') { '&' } else { '?' });
    url.push_str("username=");
    push_query_value(&mut url, &query.username);
    url.push_str("&serverId=");
    push_query_value(&mut url, &query.server_hash);
    if let Some(ip) = query.ip {
        url.push_str("&ip=");
        push_query_value(&mut url, &ip.to_string());
    }
    url
}

fn push_query_value(out: &mut String, value: &str) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(char::from(byte));
            }
            _ => {
                out.push('%');
                out.push(char::from(HEX[usize::from(byte >> 4)]));
                out.push(char::from(HEX[usize::from(byte & 0x0f)]));
            }
        }
    }
}

fn profile_from_body(body: &[u8]) -> AuthOutcome {
    if body.is_empty() {
        return AuthOutcome::Unverified;
    }
    let Ok(document) = serde_json::from_slice::<SessionProfile>(body) else {
        return AuthOutcome::Unverified;
    };
    let Some(id) = document.id else {
        return AuthOutcome::Unverified;
    };
    // The session server sends the undashed 32-hex form; accept exactly that (W0-5 review F2)
    // instead of every spelling `Uuid::parse_str` tolerates.
    let Some(id) = parse_profile_id(&id) else {
        return AuthOutcome::Unverified;
    };
    let properties = document.properties.unwrap_or_default();
    if properties.len() > MAX_PROFILE_PROPERTIES {
        return AuthOutcome::Unverified;
    }
    let mut accepted = Vec::with_capacity(properties.len());
    for property in properties {
        let (Some(name), Some(value)) = (property.name, property.value) else {
            return AuthOutcome::Unverified;
        };
        if name.len() > MAX_PROPERTY_NAME
            || value.len() > MAX_PROPERTY_VALUE
            || property
                .signature
                .as_ref()
                .is_some_and(|signature| signature.len() > MAX_PROPERTY_SIGNATURE)
        {
            return AuthOutcome::Unverified;
        }
        accepted.push(ProfileProperty {
            name,
            value,
            signature: property.signature,
        });
    }
    AuthOutcome::Profile(AuthenticatedProfile {
        id,
        name: document.name.filter(|name| !name.is_empty()),
        properties: accepted,
    })
}

/// Parses the undashed 32-hex profile id Mojang sends.
fn parse_profile_id(value: &str) -> Option<Uuid> {
    if value.len() == 32 && value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        Uuid::parse_str(value).ok()
    } else {
        None
    }
}

#[derive(Deserialize)]
struct SessionProfile {
    id: Option<String>,
    /// The account name as the session server spells it.
    name: Option<String>,
    properties: Option<Vec<SessionProperty>>,
}

#[derive(Deserialize)]
struct SessionProperty {
    name: Option<String>,
    value: Option<String>,
    signature: Option<String>,
}

#[cfg(test)]
pub(crate) mod fake_http {
    use std::io::{self, Read, Write};
    use std::net::TcpListener;
    use std::net::TcpStream;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread::{self, JoinHandle};
    use std::time::Duration;

    /// A request line parsed by hand, enough for the query assertions these tests need.
    #[derive(Clone, Debug)]
    pub(crate) struct FakeRequest {
        pub(crate) method: String,
        pub(crate) path: String,
        pub(crate) query: String,
    }

    impl FakeRequest {
        pub(crate) fn parameter(&self, name: &str) -> Option<&str> {
            self.query.split('&').find_map(|pair| {
                pair.split_once('=')
                    .and_then(|(key, value)| (key == name).then_some(value))
            })
        }
    }

    /// A canned response for one request.
    #[derive(Clone)]
    pub(crate) struct FakeResponse {
        status: u16,
        body: Vec<u8>,
        delay: Duration,
        close: bool,
        gzip: bool,
    }

    impl FakeResponse {
        pub(crate) fn new(status: u16, body: impl Into<Vec<u8>>) -> Self {
            Self {
                status,
                body: body.into(),
                delay: Duration::ZERO,
                close: false,
                gzip: false,
            }
        }

        pub(crate) fn json(body: &str) -> Self {
            Self::new(200, body.as_bytes())
        }

        /// A response whose body is already gzip-compressed.
        pub(crate) fn gzip(body: impl Into<Vec<u8>>) -> Self {
            Self {
                gzip: true,
                ..Self::new(200, body)
            }
        }

        pub(crate) fn delayed(mut self, delay: Duration) -> Self {
            self.delay = delay;
            self
        }

        pub(crate) fn closed() -> Self {
            Self {
                status: 0,
                body: Vec::new(),
                delay: Duration::ZERO,
                close: true,
                gzip: false,
            }
        }
    }

    /// A tiny HTTP/1.1 server on the loopback interface, one request per connection.
    pub(crate) struct FakeServer {
        address: std::net::SocketAddr,
        requests: Arc<Mutex<Vec<FakeRequest>>>,
        shutdown: Arc<AtomicBool>,
        thread: Option<JoinHandle<()>>,
    }

    impl FakeServer {
        pub(crate) fn start(
            handler: impl Fn(&FakeRequest) -> FakeResponse + Send + Sync + 'static,
        ) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind fake HTTP server");
            listener
                .set_nonblocking(true)
                .expect("set fake server nonblocking");
            let address = listener.local_addr().expect("fake server address");
            let requests = Arc::new(Mutex::new(Vec::new()));
            let shutdown = Arc::new(AtomicBool::new(false));
            let handler = Arc::new(handler);

            let thread_requests = Arc::clone(&requests);
            let thread_shutdown = Arc::clone(&shutdown);
            let thread = thread::Builder::new()
                .name("plank-auth-test-http".to_owned())
                .spawn(move || {
                    while !thread_shutdown.load(Ordering::Relaxed) {
                        match listener.accept() {
                            Ok((mut stream, _)) => {
                                let _ = stream.set_nonblocking(false);
                                let Some(request) = read_request(&mut stream) else {
                                    continue;
                                };
                                if let Ok(mut recorded) = thread_requests.lock() {
                                    recorded.push(request.clone());
                                }
                                let response = handler(&request);
                                if !response.delay.is_zero() {
                                    thread::sleep(response.delay);
                                }
                                if response.close {
                                    continue;
                                }
                                write_response(&mut stream, &response);
                            }
                            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                                thread::sleep(Duration::from_millis(1));
                            }
                            Err(_) => break,
                        }
                    }
                })
                .expect("spawn fake HTTP server");

            Self {
                address,
                requests,
                shutdown,
                thread: Some(thread),
            }
        }

        pub(crate) fn url(&self, path: &str) -> String {
            format!("http://{}{path}", self.address)
        }

        pub(crate) fn requests(&self) -> Vec<FakeRequest> {
            match self.requests.lock() {
                Ok(requests) => requests.clone(),
                Err(poisoned) => poisoned.into_inner().clone(),
            }
        }

        pub(crate) fn requests_for(&self, path: &str) -> usize {
            self.requests()
                .iter()
                .filter(|request| request.path == path)
                .count()
        }
    }

    impl Drop for FakeServer {
        fn drop(&mut self) {
            self.shutdown.store(true, Ordering::Relaxed);
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    fn read_request(stream: &mut TcpStream) -> Option<FakeRequest> {
        stream.set_read_timeout(Some(Duration::from_secs(1))).ok()?;
        let mut buffer = Vec::new();
        let mut chunk = [0u8; 1024];
        loop {
            if buffer.windows(4).any(|window| window == b"\r\n\r\n") {
                break;
            }
            if buffer.len() > 16 * 1024 {
                return None;
            }
            let read = stream.read(&mut chunk).ok()?;
            if read == 0 {
                return None;
            }
            buffer.extend_from_slice(&chunk[..read]);
        }
        let head = String::from_utf8_lossy(&buffer);
        let line = head.lines().next()?;
        let mut fields = line.split_whitespace();
        let method = fields.next()?.to_owned();
        let target = fields.next()?;
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        Some(FakeRequest {
            method,
            path: path.to_owned(),
            query: query.to_owned(),
        })
    }

    fn write_response(stream: &mut TcpStream, response: &FakeResponse) {
        let reason = match response.status {
            200 => "OK",
            204 => "No Content",
            400 => "Bad Request",
            401 => "Unauthorized",
            403 => "Forbidden",
            500 => "Internal Server Error",
            503 => "Service Unavailable",
            _ => "Status",
        };
        let encoding = if response.gzip {
            "Content-Encoding: gzip\r\n"
        } else {
            ""
        };
        let head = format!(
            "HTTP/1.1 {} {reason}\r\nContent-Length: {}\r\n{encoding}Connection: close\r\n\r\n",
            response.status,
            response.body.len()
        );
        let _ = stream.write_all(head.as_bytes());
        let _ = stream.write_all(&response.body);
        let _ = stream.flush();
    }
}

#[cfg(test)]
mod tests {
    use std::net::IpAddr;
    use std::time::Duration;

    use base64::Engine as _;

    use super::fake_http::{FakeResponse, FakeServer};
    use super::*;

    const PROFILE: &str = r#"{
        "id": "069a79f444e94726a5befca90e38aaf5",
        "name": "Notch",
        "properties": [
            { "name": "textures", "value": "dGV4dHVyZXM=", "signature": "c2ln" },
            { "name": "cape", "value": "Y2FwZQ==" }
        ]
    }"#;

    /// The profile document's own `name` is kept: vanilla and Paper log in with the
    /// `GameProfile` the session server returns, not with the client's `hello` name.
    #[test]
    fn the_returned_profile_name_is_kept() {
        let AuthOutcome::Profile(profile) = profile_from_body(PROFILE.as_bytes()) else {
            panic!("the fixture profile must verify");
        };
        assert_eq!(profile.name.as_deref(), Some("Notch"));

        let unnamed = br#"{"id":"069a79f444e94726a5befca90e38aaf5"}"#;
        let AuthOutcome::Profile(profile) = profile_from_body(unnamed) else {
            panic!("a profile without a name still verifies");
        };
        assert_eq!(profile.name, None);
    }

    fn discovery_document(verify: &str, join: &str, keys: &str) -> String {
        format!(
            r#"{{"discovery":{{
                "session":{{"endpoints":{{
                    "verify":{{"uri":"{verify}"}},
                    "join":{{"uri":"{join}"}}
                }}}},
                "authentication":{{"endpoints":{{
                    "getPublicKeys":{{"uri":"{keys}"}}
                }}}}
            }}}}"#
        )
    }

    fn discovery_for(target: &FakeServer) -> FakeServer {
        let verify = target.url("/session/hasJoined");
        let join = target.url("/session/join");
        let keys = target.url("/publickeys");
        FakeServer::start(move |_| FakeResponse::json(&discovery_document(&verify, &join, &keys)))
    }

    fn settings(discovery: &FakeServer) -> AuthSettings {
        AuthSettings {
            discovery_url: Some(discovery.url("/minecraft/client")),
            profile_lookup_url: None,
        }
    }

    fn query(ip: Option<IpAddr>) -> SessionQuery {
        SessionQuery {
            username: "Alex".to_owned(),
            server_hash: "-".to_owned(),
            ip,
        }
    }

    /// `.` and `..` are valid player names, but as a whole path segment
    /// they are dot segments: an HTTP client normalizing them would
    /// reshape the lookup request. They are percent-encoded; dots inside
    /// a name pass through.
    #[test]
    fn dot_segments_are_escaped_in_lookup_names() {
        assert_eq!(encode_path_segment("."), "%2E");
        assert_eq!(encode_path_segment(".."), "%2E%2E");
        assert_eq!(encode_path_segment("a.b"), "a.b");
        assert_eq!(encode_path_segment("Steve_1"), "Steve_1");
        assert_eq!(encode_path_segment("a/b?c"), "a%2Fb%3Fc");
    }

    fn profile_server(body: &'static str) -> FakeServer {
        FakeServer::start(move |request| {
            if request.path == "/session/hasJoined" {
                FakeResponse::json(body)
            } else {
                FakeResponse::new(404, Vec::new())
            }
        })
    }

    /// The resolver's profile fetch asks for the secure profile: the session
    /// service signs the properties only when asked with `unsigned=false`.
    #[test]
    fn a_fetched_profile_asks_for_and_keeps_the_signature() {
        let target = FakeServer::start(|request| {
            if request.parameter("unsigned") == Some("false") {
                FakeResponse::json(PROFILE)
            } else {
                FakeResponse::json(
                    r#"{"id":"069a79f444e94726a5befca90e38aaf5","name":"Notch",
                        "properties":[{"name":"textures","value":"dGV4dHVyZXM="}]}"#,
                )
            }
        });
        let discovery = discovery_for(&target);
        let client = AuthClient::new(settings(&discovery));
        let id = Uuid::parse_str("069a79f444e94726a5befca90e38aaf5").expect("uuid");

        let profile = client.fetch_by_id(id).expect("a profile");

        assert_eq!(profile.properties[0].signature.as_deref(), Some("c2ln"));
        let requests = target.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests[0].path,
            "/session/profile/069a79f444e94726a5befca90e38aaf5"
        );
        assert_eq!(requests[0].query, "unsigned=false");
    }

    #[test]
    fn maps_a_200_profile_and_its_properties() {
        let target = profile_server(PROFILE);
        let discovery = discovery_for(&target);
        let client = AuthClient::new(settings(&discovery));

        let outcome = client.has_joined(&query(None));

        let AuthOutcome::Profile(profile) = outcome else {
            panic!("expected a profile, got {outcome:?}");
        };
        assert_eq!(
            profile.id,
            Uuid::parse_str("069a79f444e94726a5befca90e38aaf5").expect("uuid")
        );
        assert_eq!(
            profile.properties,
            [
                ProfileProperty {
                    name: "textures".to_owned(),
                    value: "dGV4dHVyZXM=".to_owned(),
                    signature: Some("c2ln".to_owned()),
                },
                ProfileProperty {
                    name: "cape".to_owned(),
                    value: "Y2FwZQ==".to_owned(),
                    signature: None,
                },
            ]
        );

        let requests = target.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].method, "GET");
        assert_eq!(requests[0].parameter("username"), Some("Alex"));
        assert_eq!(requests[0].parameter("serverId"), Some("-"));
        assert_eq!(requests[0].parameter("ip"), None);
    }

    #[test]
    fn caches_the_discovery_document_between_calls() {
        let target = profile_server(PROFILE);
        let discovery = discovery_for(&target);
        let client = AuthClient::new(settings(&discovery));

        assert!(matches!(
            client.has_joined(&query(None)),
            AuthOutcome::Profile(_)
        ));
        assert!(matches!(
            client.has_joined(&query(None)),
            AuthOutcome::Profile(_)
        ));

        assert_eq!(discovery.requests_for("/minecraft/client"), 1);
        assert_eq!(target.requests_for("/session/hasJoined"), 2);
    }

    #[test]
    fn sends_ip_only_when_the_query_has_one() {
        let target = profile_server(PROFILE);
        let discovery = discovery_for(&target);
        let client = AuthClient::new(settings(&discovery));

        assert!(matches!(
            client.has_joined(&query(Some(IpAddr::from([127, 0, 0, 1])))),
            AuthOutcome::Profile(_)
        ));
        assert!(matches!(
            client.has_joined(&query(None)),
            AuthOutcome::Profile(_)
        ));

        let requests = target.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].parameter("ip"), Some("127.0.0.1"));
        assert_eq!(requests[1].parameter("ip"), None);
    }

    #[test]
    fn rejects_more_than_sixteen_profile_properties() {
        let mut properties = Vec::new();
        for index in 0..17 {
            properties.push(format!(r#"{{"name":"p{index}","value":"dg=="}}"#));
        }
        let body = format!(
            r#"{{"id":"069a79f444e94726a5befca90e38aaf5","properties":[{}]}}"#,
            properties.join(",")
        );
        let target = FakeServer::start(move |_| FakeResponse::json(&body));
        let discovery = discovery_for(&target);
        let client = AuthClient::new(settings(&discovery));

        assert_eq!(client.has_joined(&query(None)), AuthOutcome::Unverified);
    }

    #[test]
    fn accepts_exactly_sixteen_profile_properties() {
        let mut properties = Vec::new();
        for index in 0..16 {
            properties.push(format!(r#"{{"name":"p{index}","value":"dg=="}}"#));
        }
        let body = format!(
            r#"{{"id":"069a79f444e94726a5befca90e38aaf5","properties":[{}]}}"#,
            properties.join(",")
        );
        let target = FakeServer::start(move |_| FakeResponse::json(&body));
        let discovery = discovery_for(&target);
        let client = AuthClient::new(settings(&discovery));

        let AuthOutcome::Profile(profile) = client.has_joined(&query(None)) else {
            panic!("expected a profile");
        };
        assert_eq!(profile.properties.len(), 16);
        assert_eq!(profile.properties[15].name, "p15");
    }

    #[test]
    fn rejects_properties_beyond_the_length_limits() {
        let cases = [
            format!(r#"{{"name":"{}","value":"dg=="}}"#, "n".repeat(65)),
            format!(r#"{{"name":"textures","value":"{}"}}"#, "v".repeat(32_768)),
            format!(
                r#"{{"name":"textures","value":"dg==","signature":"{}"}}"#,
                "s".repeat(1_025)
            ),
        ];
        for property in cases {
            let body =
                format!(r#"{{"id":"069a79f444e94726a5befca90e38aaf5","properties":[{property}]}}"#);
            let target = FakeServer::start(move |_| FakeResponse::json(&body));
            let discovery = discovery_for(&target);
            let client = AuthClient::new(settings(&discovery));
            assert_eq!(
                client.has_joined(&query(None)),
                AuthOutcome::Unverified,
                "property {property:.40}"
            );
        }
    }

    #[test]
    fn accepts_properties_at_the_length_limits() {
        let value = "v".repeat(32_767);
        let signature = "s".repeat(1_024);
        let name = "n".repeat(64);
        let body = format!(
            r#"{{"id":"069a79f444e94726a5befca90e38aaf5","properties":[
                {{"name":"{name}","value":"{value}","signature":"{signature}"}}
            ]}}"#
        );
        let target = FakeServer::start(move |_| FakeResponse::json(&body));
        let discovery = discovery_for(&target);
        let client = AuthClient::new(settings(&discovery));

        let AuthOutcome::Profile(profile) = client.has_joined(&query(None)) else {
            panic!("expected a profile");
        };
        assert_eq!(profile.properties.len(), 1);
        assert_eq!(profile.properties[0].name.len(), 64);
        assert_eq!(profile.properties[0].value.len(), 32_767);
        assert_eq!(
            profile.properties[0].signature.as_deref().map(str::len),
            Some(1_024)
        );
    }

    #[test]
    fn only_the_undashed_uuid_form_is_accepted() {
        for id in [
            "069a79f4-44e9-4726-a5be-fca90e38aaf5",
            "{069a79f444e94726a5befca90e38aaf5}",
            "urn:uuid:069a79f444e94726a5befca90e38aaf5",
            "069a79f444e94726a5befca90e38aaf",
            "069a79f444e94726a5befca90e38aaf5ff",
            "zz9a79f444e94726a5befca90e38aaf5",
        ] {
            let body = format!(r#"{{"id":"{id}"}}"#);
            let target = FakeServer::start(move |_| FakeResponse::json(&body));
            let discovery = discovery_for(&target);
            let client = AuthClient::new(settings(&discovery));
            assert_eq!(
                client.has_joined(&query(None)),
                AuthOutcome::Unverified,
                "id {id}"
            );
        }
    }

    #[test]
    fn the_query_percent_encodes_reserved_and_non_ascii_bytes() {
        let target = profile_server(PROFILE);
        let discovery = discovery_for(&target);
        let client = AuthClient::new(settings(&discovery));

        let outcome = client.has_joined(&SessionQuery {
            username: "A&= b%ñ".to_owned(),
            server_hash: "a&b".to_owned(),
            ip: Some("2001:db8::1".parse().expect("IPv6 literal")),
        });
        assert!(matches!(outcome, AuthOutcome::Profile(_)));

        let requests = target.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests[0].query,
            "username=A%26%3D%20b%25%C3%B1&serverId=a%26b&ip=2001%3Adb8%3A%3A1"
        );
    }

    #[test]
    fn a_gzip_profile_body_is_decoded() {
        const GZIP_PROFILE: &str = concat!(
            "H4sIAAAAAAAEAKtWykxRslIyMLNMNLdMMzExSbU0MTcySzRNSk1LTrQ0SDW2SExMM1XSUSooyi9ILSrJ",
            "TC1WsoqOrQUAnv3b1TkAAAA="
        );
        let body = base64::engine::general_purpose::STANDARD
            .decode(GZIP_PROFILE)
            .expect("decode gzip fixture");
        let target = FakeServer::start(move |_| FakeResponse::gzip(body.clone()));
        let discovery = discovery_for(&target);
        let client = AuthClient::new(settings(&discovery));

        let AuthOutcome::Profile(profile) = client.has_joined(&query(None)) else {
            panic!("expected a profile");
        };
        assert_eq!(
            profile.id,
            Uuid::parse_str("069a79f444e94726a5befca90e38aaf5").expect("uuid")
        );
    }

    #[test]
    fn a_gzip_body_that_expands_over_one_mib_is_rejected() {
        // gzip of 1 MiB + 1 byte of 'a': tiny on the wire, above the limit once decoded.
        const GZIP_OVERSIZED: &str = concat!(
            "H4sIAAAAAAAEAO3BMQEAAADCoKzrX8IQvkABAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAJwGBWNrVgEAEAA=",
        );
        let body = base64::engine::general_purpose::STANDARD
            .decode(GZIP_OVERSIZED)
            .expect("decode gzip fixture");
        let target = FakeServer::start(move |_| FakeResponse::gzip(body.clone()));
        let discovery = discovery_for(&target);
        let client = AuthClient::new(settings(&discovery));

        assert_eq!(client.has_joined(&query(None)), AuthOutcome::Unavailable);
    }

    #[test]
    fn unverified_responses_are_204_and_4xx() {
        for status in [204, 400, 401, 403] {
            let target = FakeServer::start(move |_| FakeResponse::new(status, Vec::new()));
            let discovery = discovery_for(&target);
            let client = AuthClient::new(settings(&discovery));
            assert_eq!(
                client.has_joined(&query(None)),
                AuthOutcome::Unverified,
                "status {status}"
            );
        }
    }

    #[test]
    fn malformed_profile_documents_are_unverified() {
        let bodies = [
            "",
            "not json",
            "null",
            "[]",
            "{}",
            r#"{"id": null}"#,
            r#"{"id": "not-a-uuid"}"#,
            r#"{"id": "069a79f444e94726a5befca90e38aaf5", "properties": "wrong"}"#,
            r#"{"id": "069a79f444e94726a5befca90e38aaf5", "properties": [{"name": "textures"}]}"#,
        ];
        for body in bodies {
            let target = FakeServer::start(move |_| FakeResponse::json(body));
            let discovery = discovery_for(&target);
            let client = AuthClient::new(settings(&discovery));
            assert_eq!(
                client.has_joined(&query(None)),
                AuthOutcome::Unverified,
                "body {body:?}"
            );
        }
    }

    #[test]
    fn server_errors_and_closed_connections_are_unavailable() {
        for status in [500, 503] {
            let target = FakeServer::start(move |_| FakeResponse::new(status, Vec::new()));
            let discovery = discovery_for(&target);
            let client = AuthClient::new(settings(&discovery));
            assert_eq!(
                client.has_joined(&query(None)),
                AuthOutcome::Unavailable,
                "status {status}"
            );
        }

        let target = FakeServer::start(|_| FakeResponse::closed());
        let discovery = discovery_for(&target);
        let client = AuthClient::new(settings(&discovery));
        assert_eq!(client.has_joined(&query(None)), AuthOutcome::Unavailable);
    }

    #[test]
    fn a_timeout_is_unavailable() {
        let target = FakeServer::start(|request| {
            if request.path == "/session/hasJoined" {
                FakeResponse::json(PROFILE).delayed(Duration::from_millis(250))
            } else {
                FakeResponse::new(404, Vec::new())
            }
        });
        let discovery = discovery_for(&target);
        let agent = ureq::Agent::config_builder()
            .timeout_per_call(Some(Duration::from_millis(50)))
            .timeout_per_read(Some(Duration::from_millis(50)))
            .timeout_global(Some(Duration::from_millis(150)))
            .http_status_as_error(false)
            .build()
            .into();
        let client = AuthClient::with_agent(settings(&discovery), agent);

        assert_eq!(client.has_joined(&query(None)), AuthOutcome::Unavailable);
    }

    #[test]
    fn an_unusable_discovery_document_is_unavailable() {
        for body in ["{}", "not json", r#"{"discovery": {}}"#] {
            let discovery = FakeServer::start(move |_| FakeResponse::json(body));
            let client = AuthClient::new(settings(&discovery));
            assert_eq!(
                client.has_joined(&query(None)),
                AuthOutcome::Unavailable,
                "document {body:?}"
            );
        }

        let discovery = FakeServer::start(|_| FakeResponse::new(503, Vec::new()));
        let client = AuthClient::new(settings(&discovery));
        assert_eq!(client.has_joined(&query(None)), AuthOutcome::Unavailable);
    }

    #[test]
    fn a_body_over_one_mib_is_rejected() {
        let oversized =
            vec![
                b'a';
                usize::try_from(crate::http::MAX_BODY_BYTES).expect("limit fits in usize") + 1
            ];
        let target = FakeServer::start(move |_| FakeResponse::new(200, oversized.clone()));
        let discovery = discovery_for(&target);
        let client = AuthClient::new(settings(&discovery));

        assert_eq!(client.has_joined(&query(None)), AuthOutcome::Unavailable);
    }

    // --- the profile resolver -------------------------------------------------

    fn resolver_settings(discovery: &FakeServer, target: &FakeServer) -> AuthSettings {
        AuthSettings {
            discovery_url: Some(discovery.url("/minecraft/client")),
            profile_lookup_url: Some(target.url("/lookup/name/{name}")),
        }
    }

    /// One fake services server: discovery, name lookup by canned id, and the
    /// profile document by id.
    fn resolver_server(lookup_id: Option<&'static str>) -> FakeServer {
        FakeServer::start(move |request| {
            if request.path == "/session/hasJoined" {
                FakeResponse::json(PROFILE)
            } else if request.path.starts_with("/lookup/name/") {
                match lookup_id {
                    Some(id) => FakeResponse::json(&format!(r#"{{"id":"{id}","name":"Notch"}}"#)),
                    None => FakeResponse::new(404, Vec::new()),
                }
            } else if let Some(id) = request
                .path
                .split("/profile/")
                .nth(1)
                .filter(|_| request.path.starts_with("/session/"))
            {
                FakeResponse::json(&format!(
                    r#"{{"id":"{id}","name":"Notch","properties":[{{"name":"textures","value":"dg=="}}]}}"#
                ))
            } else {
                FakeResponse::new(404, Vec::new())
            }
        })
    }

    #[test]
    fn fetch_by_id_maps_the_profile_and_caches_it() {
        let target = resolver_server(None);
        let discovery = discovery_for(&target);
        let client = AuthClient::new(resolver_settings(&discovery, &target));
        let id = Uuid::parse_str("069a79f444e94726a5befca90e38aaf5").expect("uuid");
        let profile = client.fetch_by_id(id).expect("profile");
        assert_eq!(profile.name, "Notch");
        assert_eq!(profile.properties.len(), 1);
        let again = client.fetch_by_id(id).expect("cached profile");
        assert_eq!(again, profile);
        assert_eq!(
            target.requests_for("/session/profile/069a79f444e94726a5befca90e38aaf5"),
            1
        );
    }

    #[test]
    fn fetch_by_name_looks_up_then_fetches_and_caches() {
        let target = resolver_server(Some("069a79f444e94726a5befca90e38aaf5"));
        let discovery = discovery_for(&target);
        let client = AuthClient::new(resolver_settings(&discovery, &target));
        let profile = client.fetch_by_name("Notch").expect("profile");
        assert_eq!(
            profile.id.to_string(),
            "069a79f4-44e9-4726-a5be-fca90e38aaf5"
        );
        assert!(client.fetch_by_name("Notch").is_some());
        assert_eq!(
            target.requests_for("/lookup/name/Notch"),
            0,
            "the name is lowercased first"
        );
        assert_eq!(target.requests_for("/lookup/name/notch"), 1);
        assert_eq!(
            target.requests_for("/session/profile/069a79f444e94726a5befca90e38aaf5"),
            1
        );
    }

    #[test]
    fn fetch_by_name_rejects_invalid_names_without_asking() {
        let target = resolver_server(Some("069a79f444e94726a5befca90e38aaf5"));
        let discovery = discovery_for(&target);
        let client = AuthClient::new(resolver_settings(&discovery, &target));
        assert_eq!(client.fetch_by_name("seventeen_chars_x"), None);
        assert_eq!(client.fetch_by_name("has space"), None);
        assert_eq!(target.requests().len(), 0);
    }

    #[test]
    fn a_name_with_reserved_characters_is_encoded_as_one_path_segment() {
        let target = resolver_server(None);
        let discovery = discovery_for(&target);
        let client = AuthClient::new(resolver_settings(&discovery, &target));
        // A valid player name per the official check, but its `/?%` must not
        // reshape the lookup path.
        assert_eq!(client.fetch_by_name("a/b?x#%"), None);
        let requests = target.requests();
        assert_eq!(requests.len(), 1, "{requests:?}");
        assert_eq!(requests[0].path, "/lookup/name/a%2Fb%3Fx%23%25");
    }

    #[test]
    fn an_unknown_name_falls_back_to_the_offline_uuid_only_when_allowed() {
        let target = resolver_server(None);
        let discovery = discovery_for(&target);
        let settings = resolver_settings(&discovery, &target);
        let online = AuthClient::new(settings.clone());
        assert_eq!(online.fetch_by_name("Steve"), None);
        let offline = AuthClient::new(settings).with_offline_fallback(true);
        // The profile endpoint answers the canned document for any id here, so
        // the offline path resolves through the offline UUID of the lowercased name.
        let profile = offline.fetch_by_name("Steve").expect("offline profile");
        assert_eq!(profile.id, offline_uuid("steve"));
    }

    #[test]
    fn a_server_error_is_no_profile() {
        let target = FakeServer::start(|_| FakeResponse::new(500, Vec::new()));
        let discovery = discovery_for(&target);
        let client = AuthClient::new(resolver_settings(&discovery, &target));
        let id = Uuid::parse_str("069a79f444e94726a5befca90e38aaf5").expect("uuid");
        assert_eq!(client.fetch_by_id(id), None);
    }

    /// The warnings logged on this thread while `run` runs.
    fn warnings(run: impl FnOnce()) -> Vec<String> {
        #[derive(Clone, Default)]
        struct Warnings(Arc<Mutex<Vec<String>>>);
        struct Message<'a>(&'a Warnings);
        impl tracing::field::Visit for Message<'_> {
            fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                if field.name() == "message" {
                    let line = format!("{value:?}");
                    self.0.0.lock().expect("warnings").push(line);
                }
            }
        }
        impl tracing::Subscriber for Warnings {
            fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
                *metadata.level() <= tracing::Level::WARN
            }
            fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
                tracing::span::Id::from_u64(1)
            }
            fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
            fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
            fn event(&self, event: &tracing::Event<'_>) {
                event.record(&mut Message(self));
            }
            fn enter(&self, _: &tracing::span::Id) {}
            fn exit(&self, _: &tracing::span::Id) {}
        }
        let seen = Warnings::default();
        tracing::subscriber::with_default(seen.clone(), run);
        seen.0.lock().expect("warnings").clone()
    }

    #[test]
    fn a_failed_lookup_logs_the_kind_and_status_without_the_name() {
        let id = Uuid::parse_str("069a79f444e94726a5befca90e38aaf5").expect("uuid");
        for (response, expected) in [
            (FakeResponse::new(429, Vec::new()), Some("HTTP status 429")),
            (FakeResponse::new(503, Vec::new()), Some("HTTP status 503")),
            (FakeResponse::closed(), Some("no connection")),
            (FakeResponse::new(404, Vec::new()), None),
        ] {
            let target = FakeServer::start(move |_| response.clone());
            let discovery = discovery_for(&target);
            let client = AuthClient::new(resolver_settings(&discovery, &target));
            let logged = warnings(|| {
                assert_eq!(client.lookup_by_name("Notch"), None);
                assert_eq!(client.fetch_by_id(id), None);
            });
            let expected: Vec<String> = expected.map_or_else(Vec::new, |reason| {
                ["name", "profile"]
                    .map(|request| format!("profile lookup failed ({request}): {reason}"))
                    .to_vec()
            });
            assert_eq!(logged, expected);
        }
    }

    #[test]
    fn a_lookup_address_that_cannot_be_asked_is_not_a_missing_connection() {
        let target = FakeServer::start(|_| FakeResponse::new(404, Vec::new()));
        let discovery = discovery_for(&target);
        let mut settings = resolver_settings(&discovery, &target);
        settings.profile_lookup_url = Some("not an address/{name}".to_owned());
        let client = AuthClient::new(settings);
        let logged = warnings(|| assert_eq!(client.lookup_by_name("Notch"), None));
        assert_eq!(logged, ["profile lookup failed (name): request failed"]);
    }

    // --- the cached name resolver (admin commands) ---------------------------

    /// A fake profile endpoint: the canned document for every name lookup.
    fn lookup_target() -> FakeServer {
        FakeServer::start(|request| {
            if request.path.starts_with("/lookup/name/") {
                FakeResponse::json(r#"{"id":"069a79f444e94726a5befca90e38aaf5","name":"Notch"}"#)
            } else {
                FakeResponse::new(404, Vec::new())
            }
        })
    }

    fn cached_resolver(
        target: &FakeServer,
        cache: Arc<dyn UserCache>,
        proxy_online: bool,
    ) -> (FakeServer, CachedProfileResolver) {
        let discovery = discovery_for(target);
        let client = Arc::new(AuthClient::new(resolver_settings(&discovery, target)));
        (
            discovery,
            CachedProfileResolver::new(cache, client, proxy_online),
        )
    }

    #[test]
    fn the_cache_answers_first_with_the_recorded_case() {
        let target = lookup_target();
        let cache = crate::UserCacheFile::in_memory();
        cache.record("Steve", Uuid::from_u128(7));
        let (_discovery, resolver) = cached_resolver(&target, cache, true);
        assert_eq!(
            resolver.resolve("steve"),
            Some(GameProfile {
                id: Uuid::from_u128(7),
                name: "Steve".to_owned(),
                properties: Vec::new(),
            })
        );
        assert!(!resolver.needs_network("STEVE"));
        assert_eq!(target.requests().len(), 0, "the cache hit asks nothing");
    }

    #[test]
    fn an_online_miss_looks_up_records_and_lowercases() {
        let target = lookup_target();
        let cache = crate::UserCacheFile::in_memory();
        let (_discovery, resolver) = cached_resolver(&target, Arc::clone(&cache), true);
        assert!(resolver.needs_network("NOTCH"));
        let found = resolver.lookup_network("NOTCH").expect("profile");
        assert_eq!(found.name, "Notch");
        assert_eq!(
            found.id,
            Uuid::parse_str("069a79f4-44e9-4726-a5be-fca90e38aaf5").unwrap()
        );
        // Recorded: the synchronous step and the case-insensitive lookup agree now.
        assert_eq!(resolver.resolve("notch"), Some(found.clone()));
        assert_eq!(cache.by_name("NoTcH"), Some(found));
        assert!(!resolver.needs_network("notch"));
        assert_eq!(target.requests_for("/lookup/name/notch"), 1);
    }

    #[test]
    fn the_lookup_name_is_one_escaped_path_segment() {
        let target = lookup_target();
        let cache = crate::UserCacheFile::in_memory();
        let (_discovery, resolver) = cached_resolver(&target, cache, true);
        assert!(resolver.lookup_network("a/b?x#%").is_some());
        let requests = target.requests();
        assert_eq!(requests.len(), 1, "{requests:?}");
        assert_eq!(requests[0].path, "/lookup/name/a%2Fb%3Fx%23%25");
    }

    #[test]
    fn an_unknown_name_online_finds_nothing() {
        let target = FakeServer::start(|_| FakeResponse::new(404, Vec::new()));
        let cache = crate::UserCacheFile::in_memory();
        let (_discovery, resolver) = cached_resolver(&target, Arc::clone(&cache), true);
        assert_eq!(resolver.lookup_network("Nobody"), None);
        assert_eq!(cache.by_name("nobody"), None);
    }

    #[test]
    fn a_slow_lookup_times_out_to_nothing() {
        let target = FakeServer::start(|_| {
            FakeResponse::json(r#"{"id":"069a79f444e94726a5befca90e38aaf5","name":"Notch"}"#)
                .delayed(Duration::from_millis(250))
        });
        let discovery = discovery_for(&target);
        let agent = ureq::Agent::config_builder()
            .timeout_per_call(Some(Duration::from_millis(50)))
            .timeout_per_read(Some(Duration::from_millis(50)))
            .timeout_global(Some(Duration::from_millis(150)))
            .http_status_as_error(false)
            .build()
            .into();
        let client = Arc::new(AuthClient::with_agent(
            resolver_settings(&discovery, &target),
            agent,
        ));
        let resolver = CachedProfileResolver::new(crate::UserCacheFile::in_memory(), client, true);
        assert_eq!(resolver.lookup_network("Notch"), None);
    }

    #[test]
    fn offline_mode_reads_the_cache_before_the_offline_uuid() {
        let target = lookup_target();
        let cache = crate::UserCacheFile::in_memory();
        cache.record("Steve", Uuid::from_u128(7));
        let (_discovery, resolver) = cached_resolver(&target, Arc::clone(&cache), false);
        // The cached name wins over the offline UUID of the typed case.
        assert_eq!(
            resolver.resolve("steve").expect("cached").id,
            Uuid::from_u128(7)
        );
        // A miss becomes the offline profile of the name as typed, and is recorded.
        let offline = resolver.resolve("NewName").expect("offline profile");
        assert_eq!(offline, GameProfile::offline("NewName"));
        assert_eq!(cache.by_name("newname"), Some(offline));
        assert!(!resolver.needs_network("AnyName"));
        assert_eq!(
            resolver.lookup_network("Other"),
            Some(GameProfile::offline("Other"))
        );
        assert_eq!(target.requests().len(), 0, "offline mode never asks");
    }
}
