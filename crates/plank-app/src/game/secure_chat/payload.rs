//! Exact signing payloads for profile keys and chat messages.
//!
//! These builders are the byte-level contract between a client's RSA signatures and Plank's
//! verification. They follow the layout documented in `reference/m5-research/signed-chat.md`
//! (sections 1.3 and 2.2); the tests pin the order and the second/millisecond distinction.

use plank_protocol::packets::play::MessageSignature;
use uuid::Uuid;

use super::link::SignedLink;

/// The signature-format version written before every chat payload.
const SIGNATURE_VERSION: i32 = 1;

/// The fields of a signed chat body that enter the signature.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SignedBody<'a> {
    /// Raw message text (not the decorated component).
    pub content: &'a str,
    /// Client timestamp in epoch milliseconds; only the seconds enter the signature.
    pub timestamp: i64,
    /// Signature salt.
    pub salt: i64,
    /// Last-seen signatures, reconstructed by the server's validator, oldest first.
    pub last_seen: &'a [MessageSignature],
}

/// Builds the `SHA256withRSA` payload for one chat message.
pub(crate) fn signed_payload(link: SignedLink, body: &SignedBody<'_>) -> Vec<u8> {
    let last_seen = body.last_seen;
    let content = body.content.as_bytes();
    // The protocol bounds the content to 256 UTF-16 units and last-seen to 20 entries; a
    // clamp only keeps the builder allocation-free for impossible inputs.
    let content_len = i32::try_from(content.len()).unwrap_or(i32::MAX);
    let last_seen_len = i32::try_from(last_seen.len()).unwrap_or(i32::MAX);
    let mut out =
        Vec::with_capacity(4 + 16 + 16 + 4 + 8 + 8 + 4 + content.len() + 4 + last_seen.len() * 256);
    out.extend_from_slice(&SIGNATURE_VERSION.to_be_bytes());
    out.extend_from_slice(link.sender.as_bytes());
    out.extend_from_slice(link.session.as_bytes());
    out.extend_from_slice(&link.index.to_be_bytes());
    out.extend_from_slice(&body.salt.to_be_bytes());
    out.extend_from_slice(&body.timestamp.div_euclid(1000).to_be_bytes());
    out.extend_from_slice(&content_len.to_be_bytes());
    out.extend_from_slice(content);
    out.extend_from_slice(&last_seen_len.to_be_bytes());
    for signature in last_seen {
        out.extend_from_slice(signature.0.as_slice());
    }
    out
}

/// Builds the `SHA1withRSA` payload Mojang signs over a player's profile key.
pub(crate) fn profile_key_payload(player: Uuid, expires_at: i64, key_der: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(16 + 8 + key_der.len());
    out.extend_from_slice(player.as_bytes());
    out.extend_from_slice(&expires_at.to_be_bytes());
    out.extend_from_slice(key_der);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signature(byte: u8) -> MessageSignature {
        MessageSignature(Box::new([byte; 256]))
    }

    #[test]
    fn chat_payload_has_the_documented_byte_order() {
        let sender = Uuid::from_u128(0x0011_2233_4455_6677_8899_aabb_ccdd_eeff);
        let session = Uuid::from_u128(0x0123_4567_89ab_cdef_0123_4567_89ab_cdef);
        let link = SignedLink {
            index: 3,
            sender,
            session,
        };
        let last_seen = [signature(1), signature(2)];
        let body = SignedBody {
            content: "hi",
            timestamp: 1_700_000_000_999,
            salt: -7,
            last_seen: &last_seen,
        };
        let payload = signed_payload(link, &body);

        let mut expected = Vec::new();
        expected.extend_from_slice(&1i32.to_be_bytes());
        expected.extend_from_slice(sender.as_bytes());
        expected.extend_from_slice(session.as_bytes());
        expected.extend_from_slice(&3i32.to_be_bytes());
        expected.extend_from_slice(&(-7i64).to_be_bytes());
        expected.extend_from_slice(&1_700_000_000i64.to_be_bytes());
        expected.extend_from_slice(&2i32.to_be_bytes());
        expected.extend_from_slice(b"hi");
        expected.extend_from_slice(&2i32.to_be_bytes());
        expected.extend_from_slice(&[1; 256]);
        expected.extend_from_slice(&[2; 256]);
        assert_eq!(payload, expected);
    }

    #[test]
    fn chat_payload_uses_epoch_seconds_with_floor_division() {
        let link = SignedLink::root(Uuid::nil(), Uuid::nil());
        let body = SignedBody {
            content: "",
            timestamp: 1_999,
            salt: 0,
            last_seen: &[],
        };
        let payload = signed_payload(link, &body);
        let seconds_at = 4 + 16 + 16 + 4 + 8;
        assert_eq!(
            &payload[seconds_at..seconds_at + 8],
            &1i64.to_be_bytes(),
            "milliseconds truncate to seconds"
        );

        let negative = SignedBody {
            timestamp: -1,
            ..body
        };
        let payload = signed_payload(link, &negative);
        assert_eq!(
            &payload[seconds_at..seconds_at + 8],
            &(-1i64).to_be_bytes(),
            "Java Instant floors negative timestamps"
        );
        assert_eq!(
            &payload[seconds_at + 8..seconds_at + 12],
            &0i32.to_be_bytes()
        );
    }

    #[test]
    fn profile_key_payload_is_id_then_expiry_then_der() {
        let player = Uuid::from_u128(0xdead_beef);
        let payload = profile_key_payload(player, 42, &[9, 8, 7]);
        let mut expected = Vec::new();
        expected.extend_from_slice(player.as_bytes());
        expected.extend_from_slice(&42i64.to_be_bytes());
        expected.extend_from_slice(&[9, 8, 7]);
        assert_eq!(payload, expected);
    }
}
