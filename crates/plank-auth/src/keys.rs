//! Mojang's public profile-key set.
//!
//! [`ServicesKeys`] loads the key set in the background so server startup never waits for the
//! network. Until the first successful fetch the authority reports itself unavailable and every
//! verification fails (fail closed). Refreshes run on a named standard thread, and dropping the
//! authority stops and joins that thread without waiting for the next refresh interval.

use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use base64::Engine as _;
use plank_ports::ProfileKeyAuthority;
use plank_protocol::crypto::verify_sha1;
use serde::Deserialize;

use crate::AuthSettings;
use crate::discovery::Discovery;

/// How often a successfully loaded key set is refreshed.
const REFRESH_INTERVAL: Duration = Duration::from_hours(24);
/// The first retry delay after a failed fetch.
const RETRY_BASE: Duration = Duration::from_mins(5);
/// The largest backoff exponent applied to [`RETRY_BASE`].
const MAX_BACKOFF_EXPONENT: u32 = 6;
/// How long [`Drop`] waits for the refresher before detaching it.
const STOP_TIMEOUT: Duration = Duration::from_millis(500);
/// The refresher thread name, visible in thread dumps.
const THREAD_NAME: &str = "plank-auth-services-keys";

/// The Mojang profile-key authority backed by an in-memory DER key set.
pub struct ServicesKeys {
    keys: Arc<RwLock<Vec<Vec<u8>>>>,
    stop: Arc<(Mutex<bool>, Condvar)>,
    thread: Option<JoinHandle<()>>,
}

impl ServicesKeys {
    /// Starts the background refresher and returns immediately.
    ///
    /// The first fetch happens on the refresher thread; `available()` is `false` until it
    /// succeeds.
    pub fn start(settings: AuthSettings) -> Arc<dyn ProfileKeyAuthority> {
        let keys = Arc::new(RwLock::new(Vec::new()));
        let stop = Arc::new((Mutex::new(false), Condvar::new()));

        let thread_keys = Arc::clone(&keys);
        let thread_stop = Arc::clone(&stop);
        let spawned = thread::Builder::new()
            .name(THREAD_NAME.to_owned())
            .spawn(move || refresh_loop(&settings, &thread_keys, &thread_stop));
        let thread = if let Ok(thread) = spawned {
            Some(thread)
        } else {
            tracing::error!("could not start the profile key refresher");
            None
        };

        Arc::new(Self { keys, stop, thread })
    }

    /// Returns a permanently empty authority that never verifies anything.
    pub fn disabled() -> Arc<dyn ProfileKeyAuthority> {
        Arc::new(Self {
            keys: Arc::new(RwLock::new(Vec::new())),
            stop: Arc::new((Mutex::new(false), Condvar::new())),
            thread: None,
        })
    }

    fn read_keys(&self) -> std::sync::RwLockReadGuard<'_, Vec<Vec<u8>>> {
        match self.keys.read() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }
}

impl ProfileKeyAuthority for ServicesKeys {
    fn available(&self) -> bool {
        !self.read_keys().is_empty()
    }

    fn verify_profile_key(&self, payload: &[u8], signature: &[u8]) -> bool {
        self.read_keys()
            .iter()
            .any(|der| verify_sha1(der, payload, signature))
    }
}

impl Drop for ServicesKeys {
    fn drop(&mut self) {
        let (lock, condvar) = &*self.stop;
        match lock.lock() {
            Ok(mut stopped) => *stopped = true,
            Err(poisoned) => *poisoned.into_inner() = true,
        }
        condvar.notify_all();
        if let Some(thread) = self.thread.take() {
            let deadline = Instant::now() + STOP_TIMEOUT;
            while !thread.is_finished() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(1));
            }
            if thread.is_finished() {
                let _ = thread.join();
            } else {
                tracing::warn!("the profile key refresher did not stop in time");
            }
        }
    }
}

fn refresh_loop(
    settings: &AuthSettings,
    keys: &RwLock<Vec<Vec<u8>>>,
    stop: &(Mutex<bool>, Condvar),
) {
    let agent = crate::http::agent();
    let mut failures: u32 = 0;
    loop {
        if is_stopped(stop) {
            break;
        }
        if let Some(fetched) = fetch_keys(&agent, settings) {
            let count = fetched.len();
            store(keys, fetched);
            failures = 0;
            tracing::info!(count, "loaded the Minecraft services profile key set");
            if wait(stop, REFRESH_INTERVAL) {
                break;
            }
        } else {
            tracing::warn!(
                failures,
                "could not load the Minecraft services profile key set"
            );
            let delay = retry_delay(failures);
            failures = failures.saturating_add(1);
            if wait(stop, delay) {
                break;
            }
        }
    }
}

fn is_stopped(stop: &(Mutex<bool>, Condvar)) -> bool {
    match stop.0.lock() {
        Ok(stopped) => *stopped,
        Err(poisoned) => *poisoned.into_inner(),
    }
}

/// Waits for `delay`, returning `true` as soon as the stop flag is set.
fn wait(stop: &(Mutex<bool>, Condvar), delay: Duration) -> bool {
    let deadline = Instant::now() + delay;
    let mut stopped = match stop.0.lock() {
        Ok(stopped) => stopped,
        Err(poisoned) => poisoned.into_inner(),
    };
    loop {
        if *stopped {
            return true;
        }
        let now = Instant::now();
        if now >= deadline {
            return false;
        }
        let (guard, outcome) = match stop.1.wait_timeout(stopped, deadline - now) {
            Ok(result) => result,
            Err(poisoned) => poisoned.into_inner(),
        };
        stopped = guard;
        if *stopped {
            return true;
        }
        if outcome.timed_out() {
            return false;
        }
    }
}

fn retry_delay(failures: u32) -> Duration {
    let exponent = failures.min(MAX_BACKOFF_EXPONENT);
    RETRY_BASE.saturating_mul(1u32 << exponent)
}

fn fetch_keys(agent: &ureq::Agent, settings: &AuthSettings) -> Option<Vec<Vec<u8>>> {
    let discovery = Discovery::fetch(agent, settings).ok()?;
    let response = crate::http::get(agent, &discovery.public_keys).ok()?;
    if !(200..300).contains(&response.status) {
        return None;
    }
    parse_keys(&response.body)
}

fn parse_keys(body: &[u8]) -> Option<Vec<Vec<u8>>> {
    let document: KeySet = serde_json::from_slice(body).ok()?;
    let entries = document.player_certificate_keys?;
    let mut keys = Vec::with_capacity(entries.len());
    for entry in entries {
        let encoded = entry.public_key?;
        let der = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .ok()?;
        if der.is_empty() {
            return None;
        }
        keys.push(der);
    }
    Some(keys)
}

fn store(keys: &RwLock<Vec<Vec<u8>>>, fetched: Vec<Vec<u8>>) {
    match keys.write() {
        Ok(mut keys) => *keys = fetched,
        Err(poisoned) => *poisoned.into_inner() = fetched,
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct KeySet {
    player_certificate_keys: Option<Vec<KeyEntry>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct KeyEntry {
    public_key: Option<String>,
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use base64::engine::general_purpose::STANDARD;
    use plank_protocol::crypto::sign_sha1;

    use super::*;
    use crate::session::fake_http::{FakeResponse, FakeServer};

    const TEST_PRIVATE_KEY: &str = concat!(
        "MIIEvgIBADANBgkqhkiG9w0BAQEFAASCBKgwggSkAgEAAoIBAQC+MgzzFe2yf3I4tbtQ/6YUZ1X7",
        "nTtPGEbHQtjkYcwt3WEBWftrU9eJN4cdRoSOxUClxwZJ03trfXFSLso9S75FVHc63xP7I5r/BHdpS",
        "l7nRFYWN0zhMYgk0zYmw0ABLbrwf4DiB586kij9WdT3w7ZaniUxAplzA1RqSVfNhXS0R4FFf6+WPA",
        "8mT5fDPyKNGXy5RclCp62L4w7eaON409hrddXlsG1Z5hAVX4lsnpLZV8C+6gG8APdrtT95T9z+CPG",
        "o82n5Kj69Ls9na3GnYHRfYmzGZDSEVLO1FEGiX3IG8TcgHvcLcT+Tflb4INxN1letr/pcaPqq9gVP",
        "/P9kSYb3AgMBAAECggEABNVdyeGxSDt/6hwINh9BF7ymjT3qL3Dk/5Rd0bQAjdvV5sRkJM6dKCIOn",
        "3pWzRALPAtKSB8FQG6QLi/9OMCPhdCHNSpNJjE586gn5reaoNL2QxtFq2VoWdM6SZLlsgH5Abqjyl",
        "q6O7FSNFoPlPpWzIe/VzcDMk6P2yGhBxqQpDIvshYtuf31tbBxmhmO6lFf16x0z3+euu+tYkkJPSCh",
        "NkxrUMDnT44xHQ45WY94PT1x6bAmR5Lh5g8IzplzySDbqPVUBLDlz9nXvQj93QJHcWkMv+S3Pm9G7",
        "Satzu9DcsMvDKVv1a21k3Ub3w2SvgX67Pu1ickQ4pUXeYXOFwmGCQKBgQD7Ki9JBbPL8TZquKqk+88w",
        "tTh31sPopnslofHJchgX9VG4zPU5eG7W83E253UkcaLlKAwYP9ItgphsnQST4hhIYFFBX+KGmcm2O",
        "53XIDKDQ1VtPrC99ePicgdjqfI0Atvj2YkP80AzfOu9JF9ai+nnU0/AYbjkrQcsML4fVRmRHwKBgQDB",
        "22Qam1cLitf1i9LRDL/vefoHucDXo8l3WDjFADiWR5/UrHzJmSVZENFJQQUv5AcRXdTs1RPk5TQN3R",
        "mAgiIwCWJzTDVteZniFfD409uP3ENi1Xt+EKC3/PGDa0/m78YKhXQ+YfboGE/XXLfHJEMjRjgurr2CV",
        "T4TXBIhBmiXKQKBgFaPEUC/QFmWxcQ95EF7rsoAindygo3ZYjNz/loIghkvqHxh1ll6EejueSQM3Kg0",
        "qYkEJjbtN8gLa/BypLM6hlfbKeW339+3fHbbUOhk5kOqnvRJWKv+5AyUc8t7NEeMfK+ntr7SfFvCP5Q",
        "txtbzxSa95YxNoWTd5Mzr93ng4DDNAoGBALxOze2eia53n5Iw0YcqGGOanArXIIEX48LfWr3amh041",
        "AQ1zT3TWtkqofHDjDNaEJeJCyVHUfzdvHPfGz+eqXD6HL0dASUnoxhf8eTzfus+reKat0vdARHYTg4",
        "3trUAouJjgmh6puoLe7saoJZ8Hg9szXRjX0j0XslVfXLBE+YJAoGBAOu2S1AI0Z88du0SpBWMySZ1m",
        "KVnU9XcGQI6bongYKaRIlQBV0QPkzDaviU+oN4NFewfMl1K+vpboRvRWQPR5z9RccrpdVp8NXb0fvnG",
        "y5YniS1k66mQVoUmLy7ShjAFP0F0iC3ICU8LrTGiz4dpUb1SQMw0g/mgdlIumSNLiljJ",
    );
    const TEST_PUBLIC_KEY: &str = concat!(
        "MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEAvjIM8xXtsn9yOLW7UP+mFGdV+507TxhGx0LY",
        "5GHMLd1hAVn7a1PXiTeHHUaEjsVApccGSdN7a31xUi7KPUu+RVR3Ot8T+yOa/wR3aUpe50RWFjdM4T",
        "GIJNM2JsNAAS268H+A4gefOpIo/VnU98O2Wp4lMQKZcwNUaklXzYV0tEeBRX+vljwPJk+Xwz8ijRl8u",
        "UXJQqeti+MO3mjjeNPYa3XV5bBtWeYQFV+JbJ6S2VfAvuoBvAD3a7U/eU/c/gjxqPNp+So+vS7PZ2t",
        "xp2B0X2JsxmQ0hFSztRRBol9yBvE3IB73C3E/k35W+CDcTdZXra/6XGj6qvYFT/z/ZEmG9wIDAQAB",
    );

    fn private_key() -> Vec<u8> {
        STANDARD.decode(TEST_PRIVATE_KEY).expect("decode test key")
    }

    fn signature(payload: &[u8]) -> Vec<u8> {
        sign_sha1(&private_key(), payload).expect("sign payload")
    }

    fn key_document() -> String {
        format!(
            r#"{{"profilePropertyKeys":[],"playerCertificateKeys":[{{"publicKey":"{TEST_PUBLIC_KEY}"}}]}}"#
        )
    }

    fn discovery_for(keys: &FakeServer) -> FakeServer {
        let public_keys = keys.url("/publickeys");
        FakeServer::start(move |_| {
            FakeResponse::json(&format!(
                r#"{{"discovery":{{
                    "session":{{"endpoints":{{
                        "verify":{{"uri":"http://127.0.0.1:1/hasJoined"}},
                        "join":{{"uri":"http://127.0.0.1:1/join"}}
                    }}}},
                    "authentication":{{"endpoints":{{
                        "getPublicKeys":{{"uri":"{public_keys}"}}
                    }}}}
                }}}}"#
            ))
        })
    }

    fn wait_until(deadline: Duration, mut predicate: impl FnMut() -> bool) -> bool {
        let start = Instant::now();
        while start.elapsed() < deadline {
            if predicate() {
                return true;
            }
            thread::sleep(Duration::from_millis(5));
        }
        predicate()
    }

    #[test]
    fn disabled_is_permanently_empty_and_never_verifies() {
        let authority = ServicesKeys::disabled();
        assert!(!authority.available());
        assert!(!authority.verify_profile_key(b"payload", &signature(b"payload")));
        assert!(!authority.verify_profile_key(b"payload", &[]));
    }

    #[test]
    fn a_fetched_key_verifies_its_signatures_only() {
        let keys = FakeServer::start(move |_| FakeResponse::json(&key_document()));
        let discovery = discovery_for(&keys);
        let authority = ServicesKeys::start(AuthSettings {
            discovery_url: Some(discovery.url("/minecraft/client")),
        });

        assert!(wait_until(Duration::from_secs(2), || authority.available()));

        let payload = b"profile key payload";
        let valid = signature(payload);
        assert!(authority.verify_profile_key(payload, &valid));
        assert!(!authority.verify_profile_key(b"tampered payload", &valid));

        let mut tampered = valid;
        tampered[0] ^= 0xff;
        assert!(!authority.verify_profile_key(payload, &tampered));
        assert_eq!(keys.requests_for("/publickeys"), 1);
    }

    #[test]
    fn a_key_set_without_player_certificate_keys_fails_closed() {
        let bodies = [
            r#"{"profilePropertyKeys":[]}"#.to_owned(),
            r#"{"playerCertificateKeys":[]}"#.to_owned(),
            r#"{"playerCertificateKeys":[{"publicKey":"not base64!"}]}"#.to_owned(),
            r#"{"playerCertificateKeys":[{}]}"#.to_owned(),
            r#"{"playerCertificateKeys":{"publicKey":"x"}}"#.to_owned(),
        ];
        for body in bodies {
            let served = body.clone();
            let keys = FakeServer::start(move |_| FakeResponse::json(&served));
            let discovery = discovery_for(&keys);
            let authority = ServicesKeys::start(AuthSettings {
                discovery_url: Some(discovery.url("/minecraft/client")),
            });

            assert!(wait_until(Duration::from_secs(2), || {
                keys.requests_for("/publickeys") >= 1
            }));
            assert!(
                !authority.available(),
                "an unusable key set was accepted: {body}"
            );
        }
    }

    #[test]
    fn dropping_a_loaded_authority_returns_quickly() {
        let keys = FakeServer::start(move |_| FakeResponse::json(&key_document()));
        let discovery = discovery_for(&keys);
        let authority = ServicesKeys::start(AuthSettings {
            discovery_url: Some(discovery.url("/minecraft/client")),
        });
        assert!(wait_until(Duration::from_secs(2), || authority.available()));

        let started = Instant::now();
        drop(authority);
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "drop waited for the refresh interval"
        );
    }
}
