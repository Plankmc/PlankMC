//! Wire-level vectors for Velocity modern forwarding and `BungeeCord` legacy forwarding.
//!
//! The payloads are built by hand with an independent HMAC implementation so the adapter is
//! checked against the documented wire format, not against its own encoder. Every case is a
//! fixed vector: a flipped byte, a wrong secret, a field over its limit, or a Paper quirk.

// Test helpers and assertions fail loudly on setup errors.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use hmac::{Hmac, Mac};
use plank_auth::{BungeeSettings, ProxyForwarder, ProxySettings, VelocitySettings};
use plank_ports::{ForwardedPlayer, ForwardingError, ProxyForwarding};
use plank_protocol::Encode;
use plank_protocol::types::VarInt;
use plank_types::ProfileProperty;
use sha2::Sha256;
use uuid::Uuid;

const SECRET: &str = "plank-test-secret";
const OTHER_SECRET: &str = "a-different-test-secret";
const MAX_QUERY_PAYLOAD: usize = 1_048_576;

fn uuid() -> Uuid {
    Uuid::parse_str("069a79f4-44e9-4726-a5be-fca90e38aaf5").expect("fixed uuid")
}

fn undashed_uuid() -> String {
    "069a79f444e94726a5befca90e38aaf5".to_owned()
}

fn textures() -> ProfileProperty {
    ProfileProperty {
        name: "textures".to_owned(),
        value: "dGV4dHVyZXM=".to_owned(),
        signature: Some("c2lnbmF0dXJl".to_owned()),
    }
}

fn velocity(secret: &str) -> ProxyForwarder {
    ProxyForwarder::new(ProxySettings {
        velocity: VelocitySettings {
            enabled: true,
            online_mode: true,
            secret: secret.to_owned(),
        },
        bungee: BungeeSettings::default(),
    })
}

fn bungee() -> ProxyForwarder {
    ProxyForwarder::new(ProxySettings {
        velocity: VelocitySettings::default(),
        bungee: BungeeSettings {
            enabled: true,
            online_mode: true,
        },
    })
}

fn both_proxies() -> ProxyForwarder {
    ProxyForwarder::new(ProxySettings {
        velocity: VelocitySettings {
            enabled: true,
            online_mode: true,
            secret: SECRET.to_owned(),
        },
        bungee: BungeeSettings {
            enabled: true,
            online_mode: true,
        },
    })
}

fn hmac_bytes(key: &[u8], bytes: &[u8]) -> Vec<u8> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("hmac key");
    mac.update(bytes);
    mac.finalize().into_bytes().to_vec()
}

fn hmac(secret: &str, bytes: &[u8]) -> Vec<u8> {
    hmac_bytes(secret.as_bytes(), bytes)
}

fn sign(secret: &str, body: &[u8]) -> Vec<u8> {
    let mut payload = hmac(secret, body);
    payload.extend_from_slice(body);
    payload
}

#[test]
fn test_hmac_helper_matches_rfc_4231_case_one() {
    // RFC 4231 section 4.2: key = 0x0b repeated 20 times, data = "Hi There".
    // The adapter uses the same hmac/sha2 wiring, but this anchors the test helper itself.
    let expected: [u8; 32] = [
        0xb0, 0x34, 0x4c, 0x61, 0xd8, 0xdb, 0x38, 0x53, 0x5c, 0xa8, 0xaf, 0xce, 0xaf, 0x0b, 0xf1,
        0x2b, 0x88, 0x1d, 0xc2, 0x00, 0xc9, 0x83, 0x3d, 0xa7, 0x26, 0xe9, 0x37, 0x6c, 0x2e, 0x32,
        0xcf, 0xf7,
    ];
    assert_eq!(hmac_bytes(&[0x0b; 20], b"Hi There"), expected);
}

/// A Velocity answer body, i.e. everything the HMAC covers.
struct VelocityBody {
    version: i32,
    address: String,
    uuid: Uuid,
    name: String,
    properties: Vec<ProfileProperty>,
    trailer: Vec<u8>,
}

impl VelocityBody {
    fn plain() -> Self {
        Self {
            version: 1,
            address: "203.0.113.7".to_owned(),
            uuid: uuid(),
            name: "ProxiedUser".to_owned(),
            properties: vec![textures()],
            trailer: Vec::new(),
        }
    }

    fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        VarInt(self.version).encode(&mut out).expect("version");
        self.address.encode(&mut out).expect("address");
        self.uuid.encode(&mut out).expect("uuid");
        self.name.encode(&mut out).expect("name");
        VarInt(i32::try_from(self.properties.len()).expect("property count"))
            .encode(&mut out)
            .expect("property count");
        for property in &self.properties {
            property.name.encode(&mut out).expect("property name");
            property.value.encode(&mut out).expect("property value");
            property.signature.encode(&mut out).expect("signature");
        }
        out.extend_from_slice(&self.trailer);
        out
    }

    fn signed(&self, secret: &str) -> Vec<u8> {
        sign(secret, &self.encode())
    }
}

fn expected_velocity_player() -> ForwardedPlayer {
    ForwardedPlayer {
        address: IpAddr::V4(Ipv4Addr::new(203, 0, 113, 7)),
        uuid: uuid(),
        name: Some("ProxiedUser".to_owned()),
        properties: vec![textures()],
    }
}

/// A Velocity body that declares `count` properties and carries none of them.
fn velocity_body_with_declared_count(count: i32) -> Vec<u8> {
    let mut out = Vec::new();
    VarInt(1).encode(&mut out).expect("version");
    "203.0.113.7".encode(&mut out).expect("address");
    uuid().encode(&mut out).expect("uuid");
    "ProxiedUser".encode(&mut out).expect("name");
    VarInt(count).encode(&mut out).expect("count");
    out
}

fn bungee_host(ip: &str, uuid: &str, properties: Option<&str>) -> String {
    let mut host = format!("play.example\0{ip}\0{uuid}");
    if let Some(properties) = properties {
        host.push('\0');
        host.push_str(properties);
    }
    host
}

#[test]
fn velocity_request_asks_for_version_four_when_effectively_enabled() {
    assert_eq!(velocity(SECRET).velocity_request(), Some(4));
    assert_eq!(both_proxies().velocity_request(), Some(4));
}

#[test]
fn velocity_request_is_none_when_disabled_or_the_secret_is_empty() {
    let disabled = ProxyForwarder::new(ProxySettings::default());
    assert_eq!(disabled.velocity_request(), None);

    let secretless = velocity("");
    assert_eq!(secretless.velocity_request(), None);
    assert_eq!(
        secretless.velocity_answer(None),
        Err(ForwardingError::NotConfigured)
    );

    let mut settings = ProxySettings::default();
    settings.velocity.enabled = true;
    let forwarder = ProxyForwarder::new(settings);
    assert_eq!(
        forwarder.velocity_answer(Some(&[0; 32])),
        Err(ForwardingError::NotConfigured)
    );
}

#[test]
fn velocity_missing_payload_is_required() {
    assert_eq!(
        velocity(SECRET).velocity_answer(None),
        Err(ForwardingError::Required)
    );
}

#[test]
fn velocity_version_one_vector_is_accepted() {
    let payload = VelocityBody::plain().signed(SECRET);
    assert_eq!(
        velocity(SECRET).velocity_answer(Some(&payload)),
        Ok(expected_velocity_player())
    );
}

#[test]
fn velocity_versions_two_and_three_ignore_their_trailers() {
    let mut v2 = VelocityBody::plain();
    v2.version = 2;
    v2.trailer = vec![0x11; 24];
    assert_eq!(
        velocity(SECRET).velocity_answer(Some(&v2.signed(SECRET))),
        Ok(expected_velocity_player())
    );

    let mut v3 = VelocityBody::plain();
    v3.version = 3;
    v3.trailer = vec![0x22; 40];
    assert_eq!(
        velocity(SECRET).velocity_answer(Some(&v3.signed(SECRET))),
        Ok(expected_velocity_player())
    );
}

#[test]
fn velocity_version_four_lazy_session_is_accepted() {
    let mut body = VelocityBody::plain();
    body.version = 4;
    assert_eq!(
        velocity(SECRET).velocity_answer(Some(&body.signed(SECRET))),
        Ok(expected_velocity_player())
    );
}

#[test]
fn velocity_has_no_lower_version_bound() {
    for version in [0, -1, i32::MIN] {
        let mut body = VelocityBody::plain();
        body.version = version;
        assert_eq!(
            velocity(SECRET).velocity_answer(Some(&body.signed(SECRET))),
            Ok(expected_velocity_player()),
            "version {version} must be accepted like Paper"
        );
    }
}

#[test]
fn velocity_version_five_is_unsupported() {
    let mut body = VelocityBody::plain();
    body.version = 5;
    assert_eq!(
        velocity(SECRET).velocity_answer(Some(&body.signed(SECRET))),
        Err(ForwardingError::UnsupportedVersion(5))
    );

    body.version = i32::MAX;
    assert_eq!(
        velocity(SECRET).velocity_answer(Some(&body.signed(SECRET))),
        Err(ForwardingError::UnsupportedVersion(i32::MAX))
    );
}

#[test]
fn velocity_flipped_signature_byte_is_a_bad_signature() {
    let mut payload = VelocityBody::plain().signed(SECRET);
    payload[0] ^= 0x80;
    assert_eq!(
        velocity(SECRET).velocity_answer(Some(&payload)),
        Err(ForwardingError::BadSignature)
    );
}

#[test]
fn velocity_wrong_secret_is_a_bad_signature() {
    let payload = VelocityBody::plain().signed(OTHER_SECRET);
    assert_eq!(
        velocity(SECRET).velocity_answer(Some(&payload)),
        Err(ForwardingError::BadSignature)
    );
}

#[test]
fn velocity_checks_the_signature_before_parsing_the_body() {
    // The body would be rejected for its version, but the HMAC is verified first.
    let mut body = VelocityBody::plain();
    body.version = 5;
    let mut payload = body.signed(SECRET);
    payload[0] ^= 0x01;
    assert_eq!(
        velocity(SECRET).velocity_answer(Some(&payload)),
        Err(ForwardingError::BadSignature)
    );
}

#[test]
fn velocity_body_byte_tamper_with_the_original_signature_is_a_bad_signature() {
    // Flip the last body byte (inside the property signature): a prefix-only HMAC would pass.
    let mut payload = VelocityBody::plain().signed(SECRET);
    let last = payload.len() - 1;
    payload[last] ^= 0x01;
    assert_eq!(
        velocity(SECRET).velocity_answer(Some(&payload)),
        Err(ForwardingError::BadSignature)
    );

    // Flip an early body byte (the address length) as well.
    let mut payload = VelocityBody::plain().signed(SECRET);
    payload[33] ^= 0x01;
    assert_eq!(
        velocity(SECRET).velocity_answer(Some(&payload)),
        Err(ForwardingError::BadSignature)
    );
}

#[test]
fn velocity_signature_over_a_truncated_body_is_a_bad_signature() {
    // The HMAC must cover the whole post-signature body, not a prefix of it.
    let body = VelocityBody::plain().encode();
    let truncated = &body[..body.len() - 1];
    let mut payload = hmac(SECRET, truncated);
    payload.extend_from_slice(&body);
    assert_eq!(
        velocity(SECRET).velocity_answer(Some(&payload)),
        Err(ForwardingError::BadSignature)
    );
}

#[test]
fn velocity_payload_shorter_than_the_signature_is_malformed() {
    for payload in [&[][..], &[0u8; 31][..]] {
        assert!(
            matches!(
                velocity(SECRET).velocity_answer(Some(payload)),
                Err(ForwardingError::BadPayload(_))
            ),
            "{} bytes must be malformed",
            payload.len()
        );
    }
}

#[test]
fn velocity_payload_over_one_mebibyte_is_malformed() {
    let mut body = VelocityBody::plain();
    body.trailer = vec![0x33; MAX_QUERY_PAYLOAD];
    let payload = body.signed(SECRET);
    assert!(payload.len() > MAX_QUERY_PAYLOAD);
    assert!(matches!(
        velocity(SECRET).velocity_answer(Some(&payload)),
        Err(ForwardingError::BadPayload(_))
    ));
}

#[test]
fn velocity_ipv4_and_ipv6_literals_are_accepted() {
    for (text, expected) in [
        ("203.0.113.7", IpAddr::V4(Ipv4Addr::new(203, 0, 113, 7))),
        (
            "2001:db8::7",
            IpAddr::V6("2001:db8::7".parse().expect("ipv6")),
        ),
        (
            "::ffff:203.0.113.7",
            IpAddr::V6(Ipv6Addr::new(0, 0, 0, 0, 0, 0xffff, 0xcb00, 0x7107)),
        ),
    ] {
        let mut body = VelocityBody::plain();
        body.address = text.to_owned();
        let player = velocity(SECRET)
            .velocity_answer(Some(&body.signed(SECRET)))
            .expect("literal is accepted");
        assert_eq!(player.address, expected);
    }
}

#[test]
fn velocity_hostname_instead_of_an_ip_literal_is_malformed() {
    for address in ["proxy.example", "localhost", "[::1]", "203.0.113.7/24"] {
        let mut body = VelocityBody::plain();
        body.address = address.to_owned();
        assert!(
            matches!(
                velocity(SECRET).velocity_answer(Some(&body.signed(SECRET))),
                Err(ForwardingError::BadPayload(_))
            ),
            "{address} must be rejected as an address"
        );
    }
}

#[test]
fn velocity_name_over_sixteen_characters_is_malformed() {
    let mut body = VelocityBody::plain();
    body.name = "A".repeat(17);
    assert!(matches!(
        velocity(SECRET).velocity_answer(Some(&body.signed(SECRET))),
        Err(ForwardingError::BadPayload(_))
    ));
}

#[test]
fn velocity_property_limits_are_enforced() {
    // More than 16 properties.
    let mut body = VelocityBody::plain();
    body.properties = vec![textures(); 17];
    assert!(matches!(
        velocity(SECRET).velocity_answer(Some(&body.signed(SECRET))),
        Err(ForwardingError::BadPayload(_))
    ));

    // Property name longer than 64 characters.
    let mut body = VelocityBody::plain();
    body.properties[0].name = "n".repeat(65);
    assert!(matches!(
        velocity(SECRET).velocity_answer(Some(&body.signed(SECRET))),
        Err(ForwardingError::BadPayload(_))
    ));

    // Property signature longer than 1024 characters.
    let mut body = VelocityBody::plain();
    body.properties[0].signature = Some("s".repeat(1025));
    assert!(matches!(
        velocity(SECRET).velocity_answer(Some(&body.signed(SECRET))),
        Err(ForwardingError::BadPayload(_))
    ));
}

#[test]
fn velocity_negative_property_count_is_malformed() {
    for count in [-1, i32::MIN] {
        let payload = sign(SECRET, &velocity_body_with_declared_count(count));
        assert!(
            matches!(
                velocity(SECRET).velocity_answer(Some(&payload)),
                Err(ForwardingError::BadPayload(_))
            ),
            "count {count}"
        );
    }
}

#[test]
fn velocity_huge_property_count_is_malformed_without_allocating() {
    // The count is rejected against the 16-property cap before `Vec::with_capacity`.
    let payload = sign(SECRET, &velocity_body_with_declared_count(i32::MAX));
    assert!(matches!(
        velocity(SECRET).velocity_answer(Some(&payload)),
        Err(ForwardingError::BadPayload(_))
    ));
}

#[test]
fn velocity_sixteen_properties_are_accepted() {
    let mut body = VelocityBody::plain();
    body.properties = vec![textures(); 16];
    let player = velocity(SECRET)
        .velocity_answer(Some(&body.signed(SECRET)))
        .expect("exactly 16 properties");
    assert_eq!(player.properties.len(), 16);
}

#[test]
fn velocity_name_of_exactly_sixteen_units_is_accepted() {
    let name = "A".repeat(16);
    let mut body = VelocityBody::plain();
    body.name = name.clone();
    let player = velocity(SECRET)
        .velocity_answer(Some(&body.signed(SECRET)))
        .expect("16-unit name");
    assert_eq!(player.name, Some(name));
}

#[test]
fn velocity_payload_of_exactly_one_mebibyte_is_accepted() {
    let mut body = VelocityBody::plain();
    let unpadded = body.encode().len();
    let trailer_len = MAX_QUERY_PAYLOAD
        .checked_sub(32)
        .and_then(|rest| rest.checked_sub(unpadded))
        .expect("room for the trailer");
    body.trailer = vec![0x44; trailer_len];
    let payload = body.signed(SECRET);
    assert_eq!(payload.len(), MAX_QUERY_PAYLOAD);
    assert_eq!(
        velocity(SECRET).velocity_answer(Some(&payload)),
        Ok(expected_velocity_player())
    );
}

#[test]
fn velocity_trailing_garbage_after_properties_is_accepted() {
    let mut body = VelocityBody::plain();
    body.trailer = b"not-read-by-paper".to_vec();
    assert_eq!(
        velocity(SECRET).velocity_answer(Some(&body.signed(SECRET))),
        Ok(expected_velocity_player())
    );
}

#[test]
fn velocity_properties_may_be_empty_or_unsigned() {
    let mut body = VelocityBody::plain();
    body.properties = Vec::new();
    assert_eq!(
        velocity(SECRET)
            .velocity_answer(Some(&body.signed(SECRET)))
            .expect("empty properties"),
        ForwardedPlayer {
            properties: Vec::new(),
            ..expected_velocity_player()
        }
    );

    let mut body = VelocityBody::plain();
    body.properties[0].signature = None;
    assert_eq!(
        velocity(SECRET)
            .velocity_answer(Some(&body.signed(SECRET)))
            .expect("unsigned property"),
        ForwardedPlayer {
            properties: vec![ProfileProperty {
                name: "textures".to_owned(),
                value: "dGV4dHVyZXM=".to_owned(),
                signature: None,
            }],
            ..expected_velocity_player()
        }
    );
}

#[test]
fn velocity_answer_is_stateless_and_replay_protection_belongs_to_the_network_layer() {
    // The adapter has no per-login state; the network layer owns the transaction id and the
    // login state machine, so a repeated answer is the net layer's decision to reject.
    let forwarder = velocity(SECRET);
    let payload = VelocityBody::plain().signed(SECRET);
    let first = forwarder
        .velocity_answer(Some(&payload))
        .expect("first answer");
    let second = forwarder
        .velocity_answer(Some(&payload))
        .expect("second answer");
    assert_eq!(first, second);
}

#[test]
fn velocity_errors_never_include_the_secret_or_payload() {
    let mut payload = VelocityBody::plain().signed(SECRET);
    payload[0] ^= 0xff;
    let error = velocity(SECRET)
        .velocity_answer(Some(&payload))
        .expect_err("bad signature");
    for rendered in [error.to_string(), format!("{error:?}")] {
        assert!(
            !rendered.contains(SECRET),
            "error leaked the secret: {rendered}"
        );
        assert!(
            !rendered.contains("069a79f4"),
            "error leaked payload data: {rendered}"
        );
    }
}

#[test]
fn bungee_disabled_plain_host_is_not_forwarded() {
    let forwarder = ProxyForwarder::new(ProxySettings::default());
    for host in ["example.org", "play.example.org\0extra"] {
        assert_eq!(forwarder.bungee_host(host), Ok(None));
    }
}

#[test]
fn bungee_disabled_structured_host_is_unknown_data() {
    let forwarder = ProxyForwarder::new(ProxySettings::default());
    let three = bungee_host("203.0.113.7", &undashed_uuid(), None);
    assert_eq!(
        forwarder.bungee_host(&three),
        Err(ForwardingError::NotConfigured)
    );

    let four = bungee_host(
        "203.0.113.7",
        &undashed_uuid(),
        Some(r#"[{"name":"textures","value":"v"}]"#),
    );
    assert_eq!(
        forwarder.bungee_host(&four),
        Err(ForwardingError::NotConfigured)
    );
}

#[test]
fn bungee_disabled_structured_host_with_an_invalid_ip_pattern_is_ignored() {
    let forwarder = ProxyForwarder::new(ProxySettings::default());
    for ip in ["example.com", "2001:DB8::1", "[::1]"] {
        let host = bungee_host(ip, &undashed_uuid(), None);
        assert_eq!(forwarder.bungee_host(&host), Ok(None), "{ip}");
    }
}

#[test]
fn bungee_three_parts_forward_the_address_and_uuid() {
    let host = bungee_host("203.0.113.7", &undashed_uuid(), None);
    assert_eq!(
        bungee().bungee_host(&host),
        Ok(Some(ForwardedPlayer {
            address: IpAddr::V4(Ipv4Addr::new(203, 0, 113, 7)),
            uuid: uuid(),
            name: None,
            properties: Vec::new(),
        }))
    );
}

#[test]
fn bungee_accepts_dashed_and_undashed_uuids() {
    for uuid_text in [
        "069a79f4-44e9-4726-a5be-fca90e38aaf5".to_owned(),
        undashed_uuid(),
    ] {
        let host = bungee_host("203.0.113.7", &uuid_text, None);
        let player = bungee()
            .bungee_host(&host)
            .expect("parse")
            .expect("forwarded");
        assert_eq!(player.uuid, uuid());
    }
}

#[test]
fn bungee_four_parts_filter_property_names() {
    let properties = r#"[
        {"name":"textures","value":"dGV4dHVyZXM=","signature":"c2lnbmF0dXJl"},
        {"name":"unsigned","value":"value"},
        {"name":"bad-name","value":"dropped"},
        {"name":"seventeen_chars_x","value":"dropped"},
        {"name":"","value":"kept-empty-name"}
    ]"#;
    let host = bungee_host("2001:db8::7", &undashed_uuid(), Some(properties));
    assert_eq!(
        bungee().bungee_host(&host),
        Ok(Some(ForwardedPlayer {
            address: IpAddr::V6("2001:db8::7".parse().expect("ipv6")),
            uuid: uuid(),
            name: None,
            properties: vec![
                textures(),
                ProfileProperty {
                    name: "unsigned".to_owned(),
                    value: "value".to_owned(),
                    signature: None,
                },
                ProfileProperty {
                    name: String::new(),
                    value: "kept-empty-name".to_owned(),
                    signature: None,
                },
            ],
        }))
    );
}

#[test]
fn bungee_property_name_of_exactly_sixteen_characters_is_kept() {
    let properties = r#"[{"name":"abcdefghijklmnop","value":"v"}]"#;
    let host = bungee_host("203.0.113.7", &undashed_uuid(), Some(properties));
    let player = bungee()
        .bungee_host(&host)
        .expect("parse")
        .expect("forwarded");
    assert_eq!(player.properties.len(), 1);
    assert_eq!(player.properties[0].name, "abcdefghijklmnop");
}

#[test]
fn bungee_empty_properties_array_is_empty() {
    let host = bungee_host("203.0.113.7", &undashed_uuid(), Some("[]"));
    let player = bungee()
        .bungee_host(&host)
        .expect("parse")
        .expect("forwarded");
    assert!(player.properties.is_empty());
}

#[test]
fn bungee_null_properties_json_is_empty() {
    let host = bungee_host("203.0.113.7", &undashed_uuid(), Some("null"));
    let player = bungee()
        .bungee_host(&host)
        .expect("parse")
        .expect("forwarded");
    assert!(player.properties.is_empty());
}

#[test]
fn bungee_oversized_kept_property_fields_are_malformed() {
    let long_value = format!(
        r#"[{{"name":"textures","value":"{}"}}]"#,
        "v".repeat(32_768)
    );
    let host = bungee_host("203.0.113.7", &undashed_uuid(), Some(&long_value));
    assert!(matches!(
        bungee().bungee_host(&host),
        Err(ForwardingError::BadPayload(_))
    ));

    let long_signature = format!(
        r#"[{{"name":"textures","value":"v","signature":"{}"}}]"#,
        "s".repeat(1_025)
    );
    let host = bungee_host("203.0.113.7", &undashed_uuid(), Some(&long_signature));
    assert!(matches!(
        bungee().bungee_host(&host),
        Err(ForwardingError::BadPayload(_))
    ));
}

#[test]
fn bungee_drops_a_bad_name_before_applying_field_limits() {
    let property = format!(
        r#"[{{"name":"bad-name","value":"{}"}}]"#,
        "v".repeat(32_768)
    );
    let host = bungee_host("203.0.113.7", &undashed_uuid(), Some(&property));
    let player = bungee()
        .bungee_host(&host)
        .expect("parse")
        .expect("forwarded");
    assert!(player.properties.is_empty());
}

#[test]
fn bungee_enabled_plain_or_malformed_host_is_required() {
    for host in [
        "example.org".to_owned(),
        "play.example.org\0extra".to_owned(),
        bungee_host("example.com", &undashed_uuid(), None),
        bungee_host("2001:DB8::1", &undashed_uuid(), None),
        bungee_host("[::1]", &undashed_uuid(), None),
        bungee_host("203.0.113.7", &undashed_uuid(), Some("[]")).replace("\0[]", "\0[]\0five"),
    ] {
        assert_eq!(
            bungee().bungee_host(&host),
            Err(ForwardingError::Required),
            "{host:?}"
        );
    }
}

#[test]
fn bungee_pattern_valid_non_literal_address_is_malformed() {
    // Paper constructs an unresolved `InetSocketAddress` for these hosts and fails later in the
    // internal-exception class. `Required` must keep meaning "the client connected directly",
    // so a host that did carry forwarding data is a bad payload, not a missing channel.
    for address in ["abc", "deadbeef", "1.2.3.4.5", "a.b"] {
        let host = bungee_host(address, &undashed_uuid(), None);
        assert!(
            matches!(
                bungee().bungee_host(&host),
                Err(ForwardingError::BadPayload(_))
            ),
            "{address:?}"
        );
    }
}

#[test]
fn bungee_empty_ip_is_the_documented_loopback_quirk() {
    let host = bungee_host("", &undashed_uuid(), None);
    let player = bungee()
        .bungee_host(&host)
        .expect("parse")
        .expect("forwarded");
    assert_eq!(player.address, IpAddr::V4(Ipv4Addr::LOCALHOST));
}

#[test]
fn bungee_trailing_empty_part_follows_java_split() {
    // Java's `String.split` drops trailing empty strings, so these are three-part hosts.
    for host in [
        format!("{}\0", bungee_host("203.0.113.7", &undashed_uuid(), None)),
        bungee_host("203.0.113.7", &undashed_uuid(), Some("")),
    ] {
        assert_eq!(
            bungee().bungee_host(&host),
            Ok(Some(ForwardedPlayer {
                address: IpAddr::V4(Ipv4Addr::new(203, 0, 113, 7)),
                uuid: uuid(),
                name: None,
                properties: Vec::new(),
            }))
        );
    }
}

#[test]
fn bungee_invalid_uuid_is_malformed() {
    for uuid_text in [
        "not-a-uuid",
        "069a79f444e94726a5befca90e38aaf",
        "{069a79f4-44e9-4726-a5be-fca90e38aaf5}",
    ] {
        let host = bungee_host("203.0.113.7", uuid_text, None);
        assert!(
            matches!(
                bungee().bungee_host(&host),
                Err(ForwardingError::BadPayload(_))
            ),
            "{uuid_text:?}"
        );
    }

    // An empty UUID in the middle of a four-part host is still present after Java's split.
    let host = bungee_host("203.0.113.7", "", Some("[]"));
    assert!(matches!(
        bungee().bungee_host(&host),
        Err(ForwardingError::BadPayload(_))
    ));
}

#[test]
fn bungee_invalid_properties_json_is_malformed() {
    for properties in [
        "not json",
        "{}",
        r#"[{"name":"textures"}]"#,
        r#"[{"name":1,"value":"v"}]"#,
    ] {
        let host = bungee_host("203.0.113.7", &undashed_uuid(), Some(properties));
        assert!(
            matches!(
                bungee().bungee_host(&host),
                Err(ForwardingError::BadPayload(_))
            ),
            "{properties}"
        );
    }
}

#[test]
fn bungee_too_many_valid_properties_is_malformed() {
    let property = r#"{"name":"valid","value":"v"}"#;
    let properties = format!(
        "[{}]",
        std::iter::repeat_n(property, 17)
            .collect::<Vec<_>>()
            .join(",")
    );
    let host = bungee_host("203.0.113.7", &undashed_uuid(), Some(&properties));
    assert!(matches!(
        bungee().bungee_host(&host),
        Err(ForwardingError::BadPayload(_))
    ));
}

#[test]
fn bungee_sixteen_kept_properties_are_accepted() {
    let property = r#"{"name":"valid","value":"v"}"#;
    let properties = format!(
        "[{}]",
        std::iter::repeat_n(property, 16)
            .collect::<Vec<_>>()
            .join(",")
    );
    let host = bungee_host("203.0.113.7", &undashed_uuid(), Some(&properties));
    let player = bungee()
        .bungee_host(&host)
        .expect("parse")
        .expect("forwarded");
    assert_eq!(player.properties.len(), 16);
}

#[test]
fn bungee_name_always_comes_from_hello_not_the_host() {
    let host = bungee_host("203.0.113.7", &undashed_uuid(), None);
    let player = bungee()
        .bungee_host(&host)
        .expect("parse")
        .expect("forwarded");
    assert_eq!(player.name, None);
}

#[test]
fn both_proxies_expose_both_channels() {
    let forwarder = both_proxies();
    assert_eq!(forwarder.velocity_request(), Some(4));
    assert_eq!(
        forwarder.velocity_answer(Some(&VelocityBody::plain().signed(SECRET))),
        Ok(expected_velocity_player())
    );
    let host = bungee_host("203.0.113.7", &undashed_uuid(), None);
    assert!(forwarder.bungee_host(&host).expect("parse").is_some());
}

#[test]
fn bungee_errors_never_include_forwarded_data() {
    let host = bungee_host("203.0.113.7", "not-a-uuid", None);
    let error = bungee().bungee_host(&host).expect_err("bad uuid");
    let rendered = format!("{error:?} {error}");
    assert!(!rendered.contains("203.0.113.7"));
    assert!(!rendered.contains("play.example"));
}
