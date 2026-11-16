//! The Mojang session server check for online-mode logins.
//!
//! [`AuthClient`] resolves the session endpoint through the discovery document once, caches it,
//! and maps the `hasJoined` answer onto [`AuthOutcome`]. The profile name is deliberately not
//! taken from the response: the port returns only the UUID and the signed properties, and the
//! caller keeps the name the client asked for.

use std::sync::Mutex;

use plank_ports::{AuthOutcome, AuthenticatedProfile, Authenticator, SessionQuery};
use plank_types::ProfileProperty;
use serde::Deserialize;
use uuid::Uuid;

use crate::AuthSettings;
use crate::discovery::Discovery;

/// The maximum number of profile properties accepted from the session server.
const MAX_PROFILE_PROPERTIES: usize = 16;

/// Authenticates players against the Minecraft session server over a shared blocking agent.
pub struct AuthClient {
    settings: AuthSettings,
    agent: ureq::Agent,
    discovery: Mutex<Option<Discovery>>,
}

impl AuthClient {
    /// Creates a client with the production HTTP limits.
    pub fn new(settings: AuthSettings) -> Self {
        Self {
            settings,
            agent: crate::http::agent(),
            discovery: Mutex::new(None),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_agent(settings: AuthSettings, agent: ureq::Agent) -> Self {
        Self {
            settings,
            agent,
            discovery: Mutex::new(None),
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
    let Ok(id) = Uuid::parse_str(&id) else {
        return AuthOutcome::Unverified;
    };
    let mut properties = Vec::new();
    for property in document
        .properties
        .unwrap_or_default()
        .into_iter()
        .take(MAX_PROFILE_PROPERTIES)
    {
        let (Some(name), Some(value)) = (property.name, property.value) else {
            return AuthOutcome::Unverified;
        };
        properties.push(ProfileProperty {
            name,
            value,
            signature: property.signature,
        });
    }
    AuthOutcome::Profile(AuthenticatedProfile { id, properties })
}

#[derive(Deserialize)]
struct SessionProfile {
    id: Option<String>,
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
    pub(crate) struct FakeResponse {
        status: u16,
        body: Vec<u8>,
        delay: Duration,
        close: bool,
    }

    impl FakeResponse {
        pub(crate) fn new(status: u16, body: impl Into<Vec<u8>>) -> Self {
            Self {
                status,
                body: body.into(),
                delay: Duration::ZERO,
                close: false,
            }
        }

        pub(crate) fn json(body: &str) -> Self {
            Self::new(200, body.as_bytes())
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
        let head = format!(
            "HTTP/1.1 {} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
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
        }
    }

    fn query(ip: Option<IpAddr>) -> SessionQuery {
        SessionQuery {
            username: "Alex".to_owned(),
            server_hash: "-".to_owned(),
            ip,
        }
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
    fn caps_profile_properties_at_sixteen() {
        let mut properties = Vec::new();
        for index in 0..20 {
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
}
