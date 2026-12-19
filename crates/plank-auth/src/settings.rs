//! Configuration the composition root hands to this adapter.
//!
//! These types deliberately mirror the `plank.toml` shape without depending on `plank-config`:
//! adapters never depend on each other. `plank-server` maps the launch configuration onto them.

/// Authentication endpoints. `None` (or an empty URL) means the production Minecraft services
/// discovery document.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AuthSettings {
    /// A full discovery document URL, or `None`/empty for
    /// [`PRODUCTION_DISCOVERY`](crate::PRODUCTION_DISCOVERY).
    pub discovery_url: Option<String>,
    /// The profile name-lookup endpoint template (with a `{name}` placeholder),
    /// or `None` for the production services endpoint. The resolver's only
    /// endpoint the discovery document does not list.
    pub profile_lookup_url: Option<String>,
}

/// Proxy forwarding policy for both supported proxies.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProxySettings {
    /// Velocity modern forwarding settings.
    pub velocity: VelocitySettings,
    /// `BungeeCord` legacy forwarding settings.
    pub bungee: BungeeSettings,
}

/// Velocity modern forwarding settings.
#[derive(Clone, PartialEq, Eq)]
pub struct VelocitySettings {
    /// Whether modern forwarding is enabled.
    pub enabled: bool,
    /// Whether the proxy is responsible for authenticating players.
    pub online_mode: bool,
    /// The shared forwarding secret. Never printed by [`std::fmt::Debug`].
    pub secret: String,
}

impl Default for VelocitySettings {
    fn default() -> Self {
        Self {
            enabled: false,
            online_mode: true,
            secret: String::new(),
        }
    }
}

impl std::fmt::Debug for VelocitySettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VelocitySettings")
            .field("enabled", &self.enabled)
            .field("online_mode", &self.online_mode)
            .field("secret", &"<redacted>")
            .finish()
    }
}

/// `BungeeCord` legacy forwarding settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BungeeSettings {
    /// Whether legacy forwarding is enabled.
    pub enabled: bool,
    /// Whether the proxy is responsible for authenticating players.
    pub online_mode: bool,
}

impl Default for BungeeSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            online_mode: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_disabled_and_online() {
        let auth = AuthSettings::default();
        assert_eq!(auth.discovery_url, None);

        let proxy = ProxySettings::default();
        assert_eq!(
            proxy.velocity,
            VelocitySettings {
                enabled: false,
                online_mode: true,
                secret: String::new(),
            }
        );
        assert_eq!(
            proxy.bungee,
            BungeeSettings {
                enabled: false,
                online_mode: true,
            }
        );
    }

    #[test]
    fn debug_redacts_the_velocity_secret() {
        let secret = "super-secret-forwarding-key";
        let velocity = VelocitySettings {
            enabled: true,
            online_mode: true,
            secret: secret.to_owned(),
        };
        let proxy = ProxySettings {
            velocity: velocity.clone(),
            bungee: BungeeSettings::default(),
        };

        for rendered in [format!("{velocity:?}"), format!("{proxy:?}")] {
            assert!(
                !rendered.contains(secret),
                "Debug leaked the forwarding secret: {rendered}"
            );
            assert!(rendered.contains("<redacted>"));
        }
        assert!(format!("{proxy:?}").contains("BungeeSettings"));
    }
}
