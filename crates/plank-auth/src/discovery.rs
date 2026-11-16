//! Discovery of the Minecraft services endpoints.
//!
//! The session server address is no longer a constant: a discovery document lists the
//! `hasJoined`, `join` and public-key endpoints. Only the fields this adapter needs are read, so
//! unknown or future document fields are ignored.

use serde::Deserialize;

use crate::AuthSettings;

/// The production Minecraft services discovery document.
pub const PRODUCTION_DISCOVERY: &str = "https://discovery.minecraftservices.com/minecraft/client";

/// The endpoints this adapter needs from a discovery document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Discovery {
    /// The session server `hasJoined` endpoint.
    pub verify: String,
    /// The session server `join` endpoint (used by clients; kept for completeness and tests).
    pub join: String,
    /// The endpoint serving the Mojang public key set.
    pub public_keys: String,
}

/// Why the discovery document could not be used.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum DiscoveryError {
    /// The document could not be fetched or the server did not return success.
    #[error("discovery request failed")]
    Http,
    /// The document is not valid JSON or is missing a required endpoint.
    #[error("malformed discovery document")]
    Parse,
}

impl Discovery {
    /// Fetches and parses the discovery document selected by `settings`.
    pub(crate) fn fetch(
        agent: &ureq::Agent,
        settings: &AuthSettings,
    ) -> Result<Self, DiscoveryError> {
        let url = settings
            .discovery_url
            .as_deref()
            .filter(|url| !url.is_empty())
            .unwrap_or(PRODUCTION_DISCOVERY);
        let response = crate::http::get(agent, url).map_err(|_| DiscoveryError::Http)?;
        if !(200..300).contains(&response.status) {
            return Err(DiscoveryError::Http);
        }
        Self::parse(&response.body)
    }

    fn parse(body: &[u8]) -> Result<Self, DiscoveryError> {
        let document: Document = serde_json::from_slice(body).map_err(|_| DiscoveryError::Parse)?;
        let discovery = document.discovery;
        Ok(Self {
            verify: endpoint(discovery.session.as_ref(), "verify")?,
            join: endpoint(discovery.session.as_ref(), "join")?,
            public_keys: endpoint(discovery.authentication.as_ref(), "getPublicKeys")?,
        })
    }
}

#[derive(Deserialize)]
struct Document {
    discovery: Sections,
}

#[derive(Deserialize)]
struct Sections {
    authentication: Option<Service>,
    session: Option<Service>,
}

#[derive(Deserialize)]
struct Service {
    endpoints: std::collections::BTreeMap<String, Endpoint>,
}

#[derive(Deserialize)]
struct Endpoint {
    uri: Option<String>,
}

fn endpoint(service: Option<&Service>, name: &str) -> Result<String, DiscoveryError> {
    service
        .and_then(|service| {
            service
                .endpoints
                .get(name)
                .and_then(|endpoint| endpoint.uri.clone())
        })
        .filter(|uri| !uri.is_empty())
        .ok_or(DiscoveryError::Parse)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOCUMENT: &str = r#"{
        "environment": "prod",
        "product": "minecraft",
        "discovery": {
            "authentication": {
                "endpoints": {
                    "getPublicKeys": { "uri": "https://keys.example/publickeys" }
                }
            },
            "session": {
                "endpoints": {
                    "verify": { "uri": "https://session.example/hasJoined" },
                    "join": { "uri": "https://session.example/join" },
                    "getProfileById": { "uri": "https://session.example/profile/{id}" }
                }
            },
            "profiles": { "endpoints": {} }
        }
    }"#;

    #[test]
    fn production_url_is_the_mojang_document() {
        assert_eq!(
            PRODUCTION_DISCOVERY,
            "https://discovery.minecraftservices.com/minecraft/client"
        );
    }

    #[test]
    fn parses_the_three_required_endpoints() {
        assert_eq!(
            Discovery::parse(DOCUMENT.as_bytes()),
            Ok(Discovery {
                verify: "https://session.example/hasJoined".to_owned(),
                join: "https://session.example/join".to_owned(),
                public_keys: "https://keys.example/publickeys".to_owned(),
            })
        );
    }

    #[test]
    fn rejects_missing_or_malformed_endpoints() {
        let cases = [
            "",
            "null",
            "[]",
            "not json",
            "{}",
            r#"{"discovery": {}}"#,
            r#"{"discovery": {"session": {"endpoints": {}}}}"#,
            r#"{"discovery": {"session": {"endpoints": {
                "verify": {"uri": "https://session.example/hasJoined"}
            }}}}"#,
            r#"{"discovery": {"session": {"endpoints": {
                "verify": {"uri": "https://session.example/hasJoined"},
                "join": {"uri": ""}
            }}, "authentication": {"endpoints": {
                "getPublicKeys": {"uri": "https://keys.example/publickeys"}
            }}}}"#,
            r#"{"discovery": {"session": {"endpoints": {
                "verify": {"uri": "https://session.example/hasJoined"},
                "join": {"uri": "https://session.example/join"}
            }}, "authentication": {"endpoints": {
                "getPublicKeys": {"uri": null}
            }}}}"#,
            r#"{"discovery": {"session": "wrong", "authentication": {"endpoints": {
                "getPublicKeys": {"uri": "https://keys.example/publickeys"}
            }}}}"#,
        ];
        for case in cases {
            assert_eq!(
                Discovery::parse(case.as_bytes()),
                Err(DiscoveryError::Parse),
                "accepted {case}"
            );
        }
    }
}
