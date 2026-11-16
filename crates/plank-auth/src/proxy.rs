//! Proxy forwarding skeletons.
//!
//! W0-5 lands the policy surface only: whether modern forwarding is requested, and the
//! disabled/required paths. W1-B fills the Velocity HMAC check and the `BungeeCord` host parsing.
//! Until then an enabled proxy fails closed instead of trusting forwarded identity.

use plank_ports::{ForwardedPlayer, ForwardingError, ProxyForwarding};

use crate::ProxySettings;

/// The configured forwarding policy, as seen by the network adapter.
#[derive(Debug)]
pub struct ProxyForwarder {
    settings: ProxySettings,
}

impl ProxyForwarder {
    /// Creates the forwarder for the given policy.
    pub fn new(settings: ProxySettings) -> Self {
        Self { settings }
    }
}

impl ProxyForwarding for ProxyForwarder {
    fn velocity_request(&self) -> Option<u8> {
        self.settings.velocity.enabled.then_some(4)
    }

    fn velocity_answer(&self, payload: Option<&[u8]>) -> Result<ForwardedPlayer, ForwardingError> {
        if !self.settings.velocity.enabled {
            return Err(ForwardingError::NotConfigured);
        }
        if payload.is_none() {
            return Err(ForwardingError::Required);
        }
        Err(ForwardingError::BadPayload("forwarding not implemented"))
    }

    fn bungee_host(&self, _host: &str) -> Result<Option<ForwardedPlayer>, ForwardingError> {
        if !self.settings.bungee.enabled {
            return Ok(None);
        }
        Err(ForwardingError::BadPayload("forwarding not implemented"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BungeeSettings, VelocitySettings};

    fn enabled_velocity() -> ProxySettings {
        ProxySettings {
            velocity: VelocitySettings {
                enabled: true,
                online_mode: true,
                secret: "forwarding-secret".to_owned(),
            },
            bungee: BungeeSettings::default(),
        }
    }

    fn enabled_bungee() -> ProxySettings {
        ProxySettings {
            velocity: VelocitySettings::default(),
            bungee: BungeeSettings {
                enabled: true,
                online_mode: true,
            },
        }
    }

    #[test]
    fn disabled_forwarding_accepts_only_direct_connections() {
        let forwarder = ProxyForwarder::new(ProxySettings::default());
        assert_eq!(forwarder.velocity_request(), None);
        assert_eq!(
            forwarder.velocity_answer(None),
            Err(ForwardingError::NotConfigured)
        );
        assert_eq!(
            forwarder.velocity_answer(Some(b"anything")),
            Err(ForwardingError::NotConfigured)
        );
        assert_eq!(forwarder.bungee_host("example.org"), Ok(None));
    }

    #[test]
    fn enabled_velocity_requests_version_four_and_requires_an_answer() {
        let forwarder = ProxyForwarder::new(enabled_velocity());
        assert_eq!(forwarder.velocity_request(), Some(4));
        assert_eq!(
            forwarder.velocity_answer(None),
            Err(ForwardingError::Required)
        );
    }

    #[test]
    fn enabled_velocity_with_a_payload_fails_closed_until_w1() {
        let forwarder = ProxyForwarder::new(enabled_velocity());
        assert_eq!(
            forwarder.velocity_answer(Some(b"forwarded")),
            Err(ForwardingError::BadPayload("forwarding not implemented"))
        );
    }

    #[test]
    fn enabled_bungee_fails_closed_until_w1() {
        let forwarder = ProxyForwarder::new(enabled_bungee());
        assert_eq!(
            forwarder.bungee_host("example.org"),
            Err(ForwardingError::BadPayload("forwarding not implemented"))
        );
    }

    #[test]
    fn debug_never_prints_the_velocity_secret() {
        let settings = enabled_velocity();
        let secret = settings.velocity.secret.clone();
        let forwarder = ProxyForwarder::new(settings);

        let rendered = format!("{forwarder:?}");
        assert!(
            !rendered.contains(&secret),
            "Debug leaked the forwarding secret: {rendered}"
        );
        assert!(rendered.contains("<redacted>"));
    }
}
