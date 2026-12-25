//! # plank-auth
//!
//! **Layer:** adapter.
//!
//! Implements the driven authentication ports: Mojang session `hasJoined` and endpoint discovery,
//! the services profile-key set, the per-player name cache and Velocity/BungeeCord forwarding.
//!
//! The adapter is synchronous and blocking: it reaches the network through bounded `ureq`
//! agents (one for [`AuthClient`], one for the key refresher) configured with the production
//! limits in `http`; the network layer calls the ports inside `spawn_blocking`. It never uses
//! tokio and never depends on `plank-config` or `plank-app`; adapters do not depend on each
//! other. Secrets, keys and ciphertext are never logged.

#![forbid(unsafe_code)]

mod discovery;
mod keys;
mod proxy;
mod session;
mod settings;
mod usercache;

pub use discovery::{Discovery, PRODUCTION_DISCOVERY};
pub use keys::ServicesKeys;
pub use proxy::ProxyForwarder;
pub use session::{AuthClient, CachedProfileResolver};
pub use settings::{AuthSettings, BungeeSettings, ProxySettings, VelocitySettings};
pub use usercache::UserCacheFile;

/// Shared blocking HTTP used by discovery, the session check and the key refresh.
///
/// One configured [`ureq::Agent`] keeps the production limits in one place: a 5 s per-call
/// budget, 5 s per read, 10 s overall, HTTP statuses returned instead of raised, and response
/// bodies capped after decompression.
mod http {
    use std::time::Duration;

    /// Largest response body accepted, measured after decompression.
    pub(crate) const MAX_BODY_BYTES: u64 = 1_048_576;

    /// A failed request or an unreadable or oversized response.
    #[derive(Debug, thiserror::Error)]
    pub(crate) enum HttpError {
        /// No connection, a timeout or a connection that broke: what the other side or the
        /// network between can cause.
        #[error("HTTP server not reached")]
        Unreachable,
        /// The request failed for any other reason (the address, the name, TLS, redirects).
        #[error("HTTP request failed")]
        Request,
        /// The decoded response body exceeds [`MAX_BODY_BYTES`].
        #[error("HTTP response body is too large")]
        BodyTooLarge,
    }

    /// A response with its status and decoded body.
    pub(crate) struct HttpResponse {
        /// The HTTP status code.
        pub(crate) status: u16,
        /// The decoded response body.
        pub(crate) body: Vec<u8>,
    }

    /// Builds the agent used by every network path in this adapter.
    pub(crate) fn agent() -> ureq::Agent {
        ureq::Agent::config_builder()
            .timeout_per_call(Some(Duration::from_secs(5)))
            .timeout_per_read(Some(Duration::from_secs(5)))
            .timeout_global(Some(Duration::from_secs(10)))
            .http_status_as_error(false)
            .build()
            .into()
    }

    fn request_error(error: &ureq::Error) -> HttpError {
        use std::io::ErrorKind;
        let outside = match error {
            ureq::Error::Timeout(_) | ureq::Error::ConnectionFailed => true,
            ureq::Error::Io(io) => matches!(
                io.kind(),
                ErrorKind::ConnectionRefused
                    | ErrorKind::ConnectionReset
                    | ErrorKind::ConnectionAborted
                    | ErrorKind::NotConnected
                    | ErrorKind::BrokenPipe
                    | ErrorKind::TimedOut
                    | ErrorKind::WouldBlock
                    | ErrorKind::UnexpectedEof
                    | ErrorKind::NetworkDown
                    | ErrorKind::NetworkUnreachable
                    | ErrorKind::HostUnreachable
            ),
            _ => false,
        };
        if outside {
            HttpError::Unreachable
        } else {
            HttpError::Request
        }
    }

    /// Performs a GET and reads at most [`MAX_BODY_BYTES`] of decoded body.
    pub(crate) fn get(agent: &ureq::Agent, url: &str) -> Result<HttpResponse, HttpError> {
        let mut response = agent
            .get(url)
            .call()
            .map_err(|error| request_error(&error))?;
        let status = response.status().as_u16();
        let body = response
            .body_mut()
            .with_config()
            .limit(MAX_BODY_BYTES)
            .read_to_vec()
            .map_err(|error| match error {
                ureq::Error::BodyExceedsLimit(_) => HttpError::BodyTooLarge,
                _ => request_error(&error),
            })?;
        Ok(HttpResponse { status, body })
    }

    #[cfg(test)]
    mod tests {
        use std::io::ErrorKind;

        use super::*;

        #[test]
        fn only_what_the_other_side_can_cause_counts_as_unreachable() {
            let io = |kind| ureq::Error::Io(std::io::Error::from(kind));
            for error in [
                ureq::Error::Timeout(ureq::Timeout::Global),
                ureq::Error::ConnectionFailed,
                io(ErrorKind::ConnectionRefused),
                io(ErrorKind::ConnectionReset),
                io(ErrorKind::UnexpectedEof),
                io(ErrorKind::TimedOut),
            ] {
                assert!(
                    matches!(request_error(&error), HttpError::Unreachable),
                    "{error:?}"
                );
            }
            for error in [
                ureq::Error::HostNotFound,
                ureq::Error::BadUri("x".to_owned()),
                ureq::Error::Tls("x"),
                ureq::Error::TooManyRedirects,
                io(ErrorKind::InvalidData),
                io(ErrorKind::Other),
            ] {
                assert!(
                    matches!(request_error(&error), HttpError::Request),
                    "{error:?}"
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use plank_ports::{Authenticator, ProfileKeyAuthority, ProxyForwarding, UserCache};

    use crate::{AuthClient, ProxyForwarder, ServicesKeys, UserCacheFile};

    fn assert_send_sync<T: Send + Sync>() {}

    #[test]
    fn port_objects_are_send_and_sync() {
        assert_send_sync::<AuthClient>();
        assert_send_sync::<ProxyForwarder>();
        assert_send_sync::<ServicesKeys>();
        assert_send_sync::<UserCacheFile>();
        assert_send_sync::<Arc<dyn Authenticator>>();
        assert_send_sync::<Arc<dyn ProfileKeyAuthority>>();
        assert_send_sync::<Arc<dyn ProxyForwarding>>();
        assert_send_sync::<Arc<dyn UserCache>>();
    }
}
