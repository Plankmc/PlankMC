//! Proxy forwarding ports (Velocity modern forwarding and `BungeeCord` legacy forwarding).
//!
//! Behind a proxy the backend trusts identity data the proxy sends during login instead of
//! asking the session server itself. [`ProxyForwarding`] exposes the two handshakes as plain
//! data: the network adapter owns the packet framing and the transaction id, the forwarding
//! implementation owns the policy (enabled or not, which version) and the signature check.

use std::net::IpAddr;

use plank_types::ProfileProperty;
use uuid::Uuid;

/// The player identity a proxy forwarded for a login attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForwardedPlayer {
    /// The player's real address, as the proxy reports it.
    pub address: IpAddr,
    /// The player's UUID.
    pub uuid: Uuid,
    /// The player's name: `Some` for Velocity, `None` for `BungeeCord` (which only sends a UUID).
    pub name: Option<String>,
    /// Signed profile properties such as skin textures.
    pub properties: Vec<ProfileProperty>,
}

/// Why a forwarded login could not be accepted.
///
/// The messages are static: they never contain payload bytes, signatures or keys.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ForwardingError {
    /// The login did not use the configured forwarding channel.
    #[error("proxy forwarding is not configured")]
    NotConfigured,
    /// The backend requires proxy forwarding, but the client connected directly.
    #[error("proxy forwarding is required")]
    Required,
    /// The forwarded data did not carry a valid proxy signature.
    #[error("invalid proxy signature")]
    BadSignature,
    /// The forwarded payload is malformed; the reason is a fixed description.
    #[error("bad proxy payload: {0}")]
    BadPayload(&'static str),
    /// The proxy negotiated a forwarding version this server does not implement.
    #[error("unsupported forwarding version {0}")]
    UnsupportedVersion(i32),
}

/// The proxy forwarding policy, as seen from the network adapter.
pub trait ProxyForwarding: Send + Sync {
    /// The highest Velocity forwarding version to accept in the login query, or `None` when
    /// modern forwarding is disabled. The transaction id is the network adapter's business.
    fn velocity_request(&self) -> Option<u8>;

    /// Validates the client's answer to the Velocity login query and returns the forwarded
    /// player. `None` means the client did not answer.
    fn velocity_answer(&self, payload: Option<&[u8]>) -> Result<ForwardedPlayer, ForwardingError>;

    /// Handles `BungeeCord` legacy forwarding: the address and UUID are encoded in the handshake
    /// host string. Returns `None` for an ordinary host with no forwarding data.
    fn bungee_host(&self, host: &str) -> Result<Option<ForwardedPlayer>, ForwardingError>;

    /// Whether `BungeeCord` legacy forwarding is enabled: every player then shares the
    /// proxy's address until the handshake is read.
    fn bungee_forwarding(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // `BadPayload` holds only a `&'static str`, so this error type cannot embed payload bytes;
    // the test is a regression guard for the messages, not proof of that structural property.
    #[test]
    fn forwarding_error_messages_have_no_payload() {
        let signature: &[u8] = b"do-not-log-this-signature";
        let errors = [
            ForwardingError::NotConfigured,
            ForwardingError::Required,
            ForwardingError::BadSignature,
            ForwardingError::BadPayload("unexpected field count"),
            ForwardingError::UnsupportedVersion(3),
        ];
        let messages: Vec<String> = errors.iter().map(ToString::to_string).collect();
        assert_eq!(
            messages,
            [
                "proxy forwarding is not configured",
                "proxy forwarding is required",
                "invalid proxy signature",
                "bad proxy payload: unexpected field count",
                "unsupported forwarding version 3",
            ]
        );
        let signature = String::from_utf8_lossy(signature);
        for message in messages {
            assert!(
                !message.contains(signature.as_ref()),
                "an error message leaked payload bytes: {message}"
            );
        }
    }
}
