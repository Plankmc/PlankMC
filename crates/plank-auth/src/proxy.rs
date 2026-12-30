//! Proxy forwarding: Velocity modern forwarding and `BungeeCord` legacy forwarding.
//!
//! The adapter owns the policy (which channel is enabled, which version is accepted) and every
//! validation of the forwarded identity. The network adapter owns the login framing and the
//! Velocity transaction id; it hands the answer payload here unchanged.
//!
//! Paper's behaviour is mirrored on purpose: the HMAC is verified before any field is parsed, no
//! lower version bound exists, v2/v3 trailers are ignored, trailing bytes after the properties are
//! accepted, an empty `BungeeCord` address is the loopback quirk, and property names are filtered
//! only for `BungeeCord`. Errors carry fixed descriptions; payload bytes, signatures and secrets
//! never appear in them.

use std::net::{IpAddr, Ipv4Addr};
use std::str::FromStr;

use hmac::{Hmac, Mac};
use plank_ports::{ForwardedPlayer, ForwardingError, ProxyForwarding};
use plank_protocol::types::{DEFAULT_MAX_STRING, VarInt, read_string};
use plank_protocol::{Decode, DecodeError};
use plank_types::ProfileProperty;
use serde::Deserialize;
use sha2::Sha256;
use uuid::Uuid;

use crate::ProxySettings;

/// The highest Velocity forwarding version this server implements (lazy session).
const MAX_FORWARDING_VERSION: u8 = 4;

/// HMAC-SHA256 output length: the signature that prefixes a Velocity answer.
const SIGNATURE_LEN: usize = 32;

/// Paper's login custom-query payload cap; the network adapter enforces it too.
const MAX_QUERY_PAYLOAD: usize = 1_048_576;

/// Profile properties a forwarded profile may carry (vanilla's `GAME_PROFILE` bound).
const MAX_PROPERTIES: usize = 16;

/// Property name limit (vanilla's `GAME_PROFILE` bound).
const MAX_PROPERTY_NAME: usize = 64;

/// Property value limit (vanilla's `GAME_PROFILE` bound).
const MAX_PROPERTY_VALUE: usize = DEFAULT_MAX_STRING;

/// Property signature limit (vanilla's `GAME_PROFILE` bound).
const MAX_PROPERTY_SIGNATURE: usize = 1024;

/// Paper's `HOST_PATTERN`: lowercase hex, dots and colons, at most 45 characters.
const MAX_BUNGEE_IP_CHARS: usize = 45;

/// Paper's `PROP_PATTERN`: `\w{0,16}` with Java's ASCII-only `\w`.
const MAX_BUNGEE_PROPERTY_NAME: usize = 16;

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

    /// Whether modern forwarding is effectively enabled.
    ///
    /// Paper disables Velocity when `enabled` is true but the secret is empty, and the effective
    /// value also feeds `proxy_online_mode`. The composition root computes it as well; repeating
    /// the check here keeps a directly constructed adapter from trusting an empty HMAC key.
    fn velocity_enabled(&self) -> bool {
        self.settings.velocity.enabled && !self.settings.velocity.secret.is_empty()
    }
}

impl ProxyForwarding for ProxyForwarder {
    fn velocity_request(&self) -> Option<u8> {
        self.velocity_enabled().then_some(MAX_FORWARDING_VERSION)
    }

    fn velocity_answer(&self, payload: Option<&[u8]>) -> Result<ForwardedPlayer, ForwardingError> {
        if !self.velocity_enabled() {
            return Err(ForwardingError::NotConfigured);
        }
        let payload = payload.ok_or(ForwardingError::Required)?;
        if payload.len() < SIGNATURE_LEN {
            return Err(ForwardingError::BadPayload(
                "forwarded payload is shorter than the signature",
            ));
        }
        if payload.len() > MAX_QUERY_PAYLOAD {
            return Err(ForwardingError::BadPayload(
                "forwarded payload is too large",
            ));
        }

        // Paper verifies the HMAC over everything after the signature before parsing any field.
        let mut body = verify_signature(&self.settings.velocity.secret, payload)?;

        let version = VarInt::decode(&mut body).map_err(malformed)?.0;
        if version > i32::from(MAX_FORWARDING_VERSION) {
            return Err(ForwardingError::UnsupportedVersion(version));
        }

        let address_text = read_string(&mut body, DEFAULT_MAX_STRING).map_err(malformed)?;
        let address = IpAddr::from_str(&address_text)
            .map_err(|_| ForwardingError::BadPayload("forwarded address is not an IP literal"))?;
        let uuid = Uuid::decode(&mut body).map_err(malformed)?;
        let name = read_string(&mut body, 16).map_err(malformed)?;
        let properties = read_velocity_properties(&mut body)?;

        Ok(ForwardedPlayer {
            address,
            uuid,
            name: Some(name),
            properties,
        })
    }

    fn bungee_forwarding(&self) -> bool {
        self.settings.bungee.enabled
    }

    fn bungee_host(&self, host: &str) -> Result<Option<ForwardedPlayer>, ForwardingError> {
        let parts = split_bungee_parts(host);
        let structured = (parts.len() == 3 || parts.len() == 4)
            && parts.get(1).is_some_and(|ip| matches_bungee_ip_pattern(ip));

        if !self.settings.bungee.enabled {
            // Paper only reacts when forwarding looks present; otherwise the host is a virtual
            // host and the direct socket address is used.
            return if structured {
                Err(ForwardingError::NotConfigured)
            } else {
                Ok(None)
            };
        }

        if !structured {
            return Err(ForwardingError::Required);
        }

        let address = parse_bungee_address(parts[1])?;
        let uuid = parse_bungee_uuid(parts[2])
            .ok_or(ForwardingError::BadPayload("malformed forwarded uuid"))?;
        let properties = match parts.get(3) {
            Some(json) => parse_bungee_properties(json)?,
            None => Vec::new(),
        };

        Ok(Some(ForwardedPlayer {
            address,
            uuid,
            // BungeeCord only forwards the UUID; the name comes from `hello`.
            name: None,
            properties,
        }))
    }
}

/// Verifies the Velocity HMAC and returns the body it covers.
fn verify_signature<'a>(secret: &str, payload: &'a [u8]) -> Result<&'a [u8], ForwardingError> {
    let (signature, body) =
        payload
            .split_at_checked(SIGNATURE_LEN)
            .ok_or(ForwardingError::BadPayload(
                "forwarded payload is shorter than the signature",
            ))?;
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(secret.as_bytes()) else {
        // HMAC accepts keys of any length; reaching this branch would mean a broken build.
        return Err(ForwardingError::BadPayload("invalid forwarding secret"));
    };
    mac.update(body);
    // `verify_slice` compares in constant time and requires exactly a 32-byte MAC.
    mac.verify_slice(signature)
        .map_err(|_| ForwardingError::BadSignature)?;
    Ok(body)
}

/// Reads a Velocity property list with the profile bounds applied.
fn read_velocity_properties(input: &mut &[u8]) -> Result<Vec<ProfileProperty>, ForwardingError> {
    let count = VarInt::decode(input).map_err(malformed)?.0;
    let Ok(count) = usize::try_from(count) else {
        return Err(ForwardingError::BadPayload("malformed forwarded payload"));
    };
    if count > MAX_PROPERTIES {
        return Err(ForwardingError::BadPayload("too many profile properties"));
    }

    let mut properties = Vec::with_capacity(count);
    for _ in 0..count {
        let name = read_string(input, MAX_PROPERTY_NAME).map_err(malformed)?;
        let value = read_string(input, MAX_PROPERTY_VALUE).map_err(malformed)?;
        let signature = if bool::decode(input).map_err(malformed)? {
            Some(read_string(input, MAX_PROPERTY_SIGNATURE).map_err(malformed)?)
        } else {
            None
        };
        properties.push(ProfileProperty {
            name,
            value,
            signature,
        });
    }
    Ok(properties)
}

/// Fixed description for any field that does not decode.
fn malformed(_: DecodeError) -> ForwardingError {
    ForwardingError::BadPayload("malformed forwarded payload")
}

/// Splits a handshake host like Java's `String.split("\0")`: trailing empty parts are dropped.
fn split_bungee_parts(host: &str) -> Vec<&str> {
    let mut parts: Vec<&str> = host.split('\0').collect();
    while parts.last() == Some(&"") {
        parts.pop();
    }
    parts
}

/// Paper's `[0-9a-f.:]{0,45}` full match (the empty string matches).
fn matches_bungee_ip_pattern(text: &str) -> bool {
    text.len() <= MAX_BUNGEE_IP_CHARS
        && text.bytes().all(|byte| {
            byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte) || byte == b'.' || byte == b':'
        })
}

/// Parses the forwarded address, mirroring Paper's empty-address quirk.
///
/// `new InetSocketAddress("", port)` resolves to the loopback address, so an empty forwarded IP
/// is accepted as `127.0.0.1`. A host part that matches the pattern but is not an IP literal
/// (e.g. `abc`) is a malformed payload: Paper builds an unresolved address and fails later in the
/// internal-exception class, so `Required` stays reserved for a client that connected directly.
fn parse_bungee_address(text: &str) -> Result<IpAddr, ForwardingError> {
    if text.is_empty() {
        return Ok(IpAddr::V4(Ipv4Addr::LOCALHOST));
    }
    IpAddr::from_str(text)
        .map_err(|_| ForwardingError::BadPayload("forwarded address is not an IP literal"))
}

/// Parses a dashed or undashed UUID, as `UndashedUuid.fromStringLenient` does.
fn parse_bungee_uuid(text: &str) -> Option<Uuid> {
    if !text
        .bytes()
        .all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
    {
        return None;
    }
    Uuid::parse_str(text).ok()
}

/// One property object in the `BungeeCord` properties JSON.
#[derive(Deserialize)]
struct BungeeProperty {
    name: String,
    value: String,
    signature: Option<String>,
}

/// Parses and filters `BungeeCord` properties.
fn parse_bungee_properties(json: &str) -> Result<Vec<ProfileProperty>, ForwardingError> {
    let forwarded: Option<Vec<BungeeProperty>> = serde_json::from_str(json)
        .map_err(|_| ForwardingError::BadPayload("malformed forwarded properties"))?;

    let mut properties = Vec::new();
    for property in forwarded.unwrap_or_default() {
        // Paper filters by name (`\w{0,16}`) and silently drops the rest.
        if !matches_bungee_property_name(&property.name) {
            continue;
        }
        if !fits_utf16(&property.value, MAX_PROPERTY_VALUE)
            || property
                .signature
                .as_ref()
                .is_some_and(|signature| !fits_utf16(signature, MAX_PROPERTY_SIGNATURE))
        {
            return Err(ForwardingError::BadPayload(
                "malformed forwarded properties",
            ));
        }
        if properties.len() == MAX_PROPERTIES {
            return Err(ForwardingError::BadPayload("too many profile properties"));
        }
        properties.push(ProfileProperty {
            name: property.name,
            value: property.value,
            signature: property.signature,
        });
    }
    Ok(properties)
}

/// Paper's `PROP_PATTERN` full match: ASCII alphanumerics and underscores, at most 16 characters.
fn matches_bungee_property_name(name: &str) -> bool {
    name.len() <= MAX_BUNGEE_PROPERTY_NAME
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

/// Whether `text` fits in at most `max` UTF-16 code units, the wire string unit.
fn fits_utf16(text: &str, max: usize) -> bool {
    text.encode_utf16().count() <= max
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
    fn enabled_velocity_without_a_secret_is_not_configured() {
        let mut settings = enabled_velocity();
        settings.velocity.secret.clear();
        let forwarder = ProxyForwarder::new(settings);
        assert_eq!(forwarder.velocity_request(), None);
        assert_eq!(
            forwarder.velocity_answer(Some(b"forwarded")),
            Err(ForwardingError::NotConfigured)
        );
    }

    #[test]
    fn enabled_bungee_requires_a_structured_host() {
        let forwarder = ProxyForwarder::new(enabled_bungee());
        assert_eq!(
            forwarder.bungee_host("example.org"),
            Err(ForwardingError::Required)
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
