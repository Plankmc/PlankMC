//! Signed chat (secure chat) domain state.
//!
//! This module owns the parts of vanilla's `ServerGamePacketListenerImpl` chat state that do not
//! need the player map: the profile-key session, the message-chain decoder, the last-seen window
//! and the per-receiver signature cache. `game::chat` wires them to the relay and the kick texts.

mod cache;
mod last_seen;
mod link;
mod payload;

use plank_ports::ProfileKeyAuthority;
use plank_protocol::crypto::PlayerKey;
use plank_protocol::packets::play::{
    Chat, LastSeenUpdate, MessageSignature, RemoteChatSessionData,
};
use uuid::Uuid;

pub(crate) use cache::SignatureCache;
#[cfg(test)]
pub(crate) use last_seen::checksum;
pub(crate) use last_seen::{LastSeenValidator, TRACKED_CAP, ValidationError};
pub(crate) use link::SignedLink;
pub(crate) use payload::{SignedBody, profile_key_payload, signed_payload};

/// A signed chat message may be this old before the server only logs a warning.
const MESSAGE_EXPIRES_AFTER_SERVER_MS: i64 = 5 * 60 * 1000;

/// Whether a message of `timestamp` is older than the server's five minutes (vanilla's
/// `PlayerChatMessage.hasExpiredServer`).
pub(crate) fn is_expired(timestamp: i64, now_ms: i64) -> bool {
    now_ms.saturating_sub(timestamp) > MESSAGE_EXPIRES_AFTER_SERVER_MS
}

/// A validated chat session and its decoder chain.
#[derive(Debug)]
struct ChatSession {
    data: RemoteChatSessionData,
    key: PlayerKey,
}

/// The expected next link and the last accepted timestamp of a keyed decoder.
#[derive(Debug)]
struct KeyedDecoder {
    next_link: Option<SignedLink>,
    last_timestamp: i64,
}

/// The result of a valid `chat_session_update`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SessionUpdate {
    /// The client resent the exact session already in use; the chain was not reset.
    Unchanged,
    /// Services keys are unavailable, so the session was ignored (vanilla warns and stays
    /// unsigned).
    IgnoredKeys,
    /// A new session was stored and a fresh decoder was installed.
    Accepted,
}

/// A rejected `chat_session_update`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SessionFailure {
    /// The new key expires before the stored one; the player is kicked.
    ExpiredKey,
    /// Mojang's signature over the profile key does not verify; the player is kicked.
    InvalidSignature,
    /// The key does not parse as X.509 SPKI DER; a malformed packet, treated as a disconnect.
    MalformedKey,
}

/// The result of decoding a chat packet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Decoded {
    /// No session: the message is relayed unsigned, ignoring any client signature.
    Unsigned,
    /// A signed message whose signature verified.
    Signed {
        /// The link that was signed.
        link: SignedLink,
        /// The message signature.
        signature: MessageSignature,
        /// Older than five minutes: log a warning only (vanilla).
        older_than_five_minutes: bool,
    },
}

/// A chat decoder failure. Every variant becomes a red system message and a dropped chat; none
/// kicks the player.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DecodeFailure {
    /// No profile key is available, or the session has none.
    MissingProfileKey,
    /// The session key has expired.
    ExpiredProfileKey,
    /// The chain was broken by an earlier failure.
    ChainBroken,
    /// The timestamp went backwards.
    OutOfOrderChat,
    /// The signature does not verify for the expected link.
    InvalidSignature,
    /// A signed command's argument names are not the ones the command takes.
    InvalidCommandSignature,
}

impl DecodeFailure {
    /// The translation key of the red system message.
    pub fn component(self) -> &'static str {
        match self {
            Self::MissingProfileKey => "chat.disabled.missingProfileKey",
            Self::ExpiredProfileKey => "chat.disabled.expiredProfileKey",
            Self::ChainBroken => "chat.disabled.chain_broken",
            Self::OutOfOrderChat => "chat.disabled.out_of_order_chat",
            Self::InvalidSignature => "chat.disabled.invalid_signature",
            Self::InvalidCommandSignature => "chat.disabled.invalid_command_signature",
        }
    }
}

/// Per-connection signed chat state.
#[derive(Debug, Default)]
pub(crate) struct PlayerChatState {
    session: Option<ChatSession>,
    decoder: Option<KeyedDecoder>,
    last_seen: LastSeenValidator,
    cache: SignatureCache,
}

impl PlayerChatState {
    /// The session to send in `INITIALIZE_CHAT`, if its key has not expired.
    pub fn session_data(&self, now_ms: i64) -> Option<&RemoteChatSessionData> {
        self.session
            .as_ref()
            .filter(|session| session.data.public_key.expires_at >= now_ms)
            .map(|session| &session.data)
    }

    /// Handles `chat_session_update`, in vanilla's order.
    pub fn update_session(
        &mut self,
        data: RemoteChatSessionData,
        player: Uuid,
        authority: &dyn ProfileKeyAuthority,
    ) -> Result<SessionUpdate, SessionFailure> {
        if let Some(session) = &self.session {
            if session.data == data {
                return Ok(SessionUpdate::Unchanged);
            }
            if data.public_key.expires_at < session.data.public_key.expires_at {
                return Err(SessionFailure::ExpiredKey);
            }
        }
        if !authority.available() {
            return Ok(SessionUpdate::IgnoredKeys);
        }
        let payload =
            profile_key_payload(player, data.public_key.expires_at, &data.public_key.key.0);
        if !authority.verify_profile_key(&payload, &data.public_key.key_signature.0) {
            return Err(SessionFailure::InvalidSignature);
        }
        let key =
            PlayerKey::parse(&data.public_key.key.0).map_err(|_| SessionFailure::MalformedKey)?;
        let session_id = data.session_id;
        self.session = Some(ChatSession { data, key });
        self.decoder = Some(KeyedDecoder {
            next_link: Some(SignedLink::root(player, session_id)),
            last_timestamp: 0,
        });
        Ok(SessionUpdate::Accepted)
    }

    /// Applies a last-seen update; failure is a kick.
    pub fn apply_last_seen(
        &mut self,
        update: LastSeenUpdate,
    ) -> Result<Vec<MessageSignature>, ValidationError> {
        self.last_seen.apply_update(update)
    }

    /// Applies `chat_ack`'s offset; failure is a kick.
    pub fn apply_ack(&mut self, offset: i32) -> Result<(), ValidationError> {
        self.last_seen.apply_offset(offset)
    }

    /// Ends the chain: every later message of this session is refused.
    pub fn break_chain(&mut self) {
        if let Some(decoder) = self.decoder.as_mut() {
            decoder.next_link = None;
        }
    }

    /// Decodes a chat packet in vanilla's order.
    ///
    /// `enforce` is the effective secure-chat flag for this packet (enforce-secure-profile,
    /// proxy online mode and a usable services key set).
    pub fn decode(
        &mut self,
        packet: &Chat,
        last_seen: &[MessageSignature],
        now_ms: i64,
        enforce: bool,
    ) -> Result<Decoded, DecodeFailure> {
        let body = SignedBody {
            content: packet.message.0.as_str(),
            timestamp: packet.timestamp,
            salt: packet.salt,
            last_seen,
        };
        self.unpack(packet.signature.as_ref(), &body, now_ms, enforce)
    }

    /// Decodes one signed body, a chat message or a command argument, on the sender's chain
    /// (vanilla's `SignedMessageChain.Decoder.unpack`).
    pub fn unpack(
        &mut self,
        signature: Option<&MessageSignature>,
        body: &SignedBody<'_>,
        now_ms: i64,
        enforce: bool,
    ) -> Result<Decoded, DecodeFailure> {
        let Some(session) = self.session.as_ref() else {
            return if enforce {
                Err(DecodeFailure::MissingProfileKey)
            } else {
                Ok(Decoded::Unsigned)
            };
        };
        let Some(signature) = signature else {
            return Err(DecodeFailure::MissingProfileKey);
        };
        if session.data.public_key.expires_at < now_ms {
            return Err(DecodeFailure::ExpiredProfileKey);
        }
        let Some(decoder) = self.decoder.as_mut() else {
            return Err(DecodeFailure::ChainBroken);
        };
        let Some(link) = decoder.next_link else {
            return Err(DecodeFailure::ChainBroken);
        };
        if body.timestamp < decoder.last_timestamp {
            decoder.next_link = None;
            return Err(DecodeFailure::OutOfOrderChat);
        }
        // Vanilla records the timestamp before verifying the signature.
        decoder.last_timestamp = body.timestamp;
        if !session
            .key
            .verify_sha256(&signed_payload(link, body), signature.0.as_slice())
        {
            decoder.next_link = None;
            return Err(DecodeFailure::InvalidSignature);
        }
        decoder.next_link = link.advance();
        Ok(Decoded::Signed {
            link,
            signature: signature.clone(),
            older_than_five_minutes: is_expired(body.timestamp, now_ms),
        })
    }

    /// This receiver's signature cache.
    pub fn cache(&self) -> &SignatureCache {
        &self.cache
    }

    /// The number of tracked last-seen entries (the 4096 kick condition).
    pub fn tracked_count(&self) -> usize {
        self.last_seen.tracked_count()
    }

    /// The expected next chain index, for the post-kick mutation regression (`None` without a
    /// session or after a broken chain).
    #[cfg(test)]
    pub fn next_index(&self) -> Option<i32> {
        self.decoder
            .as_ref()
            .and_then(|decoder| decoder.next_link)
            .map(|link| link.index)
    }

    /// How many signatures this receiver's cache holds, for the post-kick mutation regression.
    #[cfg(test)]
    pub fn cached_count(&self) -> usize {
        self.cache.cached_count()
    }

    /// Records a signed message sent to this receiver.
    pub fn track_sent(&mut self, last_seen: &[MessageSignature], signature: MessageSignature) {
        self.cache.push(last_seen, signature.clone());
        self.last_seen.add_pending(signature);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    use plank_protocol::crypto::{sign_sha1, sign_sha256};
    use plank_protocol::packets::play::{Chat, MessageSignature};
    use plank_protocol::types::BoundedString;
    use plank_protocol::types::VarInt;
    use uuid::Uuid;

    const PLAYER_PRIV: &[u8] = include_bytes!("../../../tests/fixtures/m5/keys/player_priv.der");
    const PLAYER_PUB: &[u8] = include_bytes!("../../../tests/fixtures/m5/keys/player_pub.der");
    const MOJANG_PRIV: &[u8] = include_bytes!("../../../tests/fixtures/m5/keys/mojang_priv.der");
    const MOJANG_PUB: &[u8] = include_bytes!("../../../tests/fixtures/m5/keys/mojang_pub.der");

    struct TestAuthority {
        available: AtomicBool,
    }

    impl TestAuthority {
        fn new(available: bool) -> Self {
            Self {
                available: AtomicBool::new(available),
            }
        }
    }

    impl ProfileKeyAuthority for TestAuthority {
        fn available(&self) -> bool {
            self.available.load(Ordering::SeqCst)
        }

        fn verify_profile_key(&self, payload: &[u8], signature: &[u8]) -> bool {
            plank_protocol::crypto::verify_sha1(MOJANG_PUB, payload, signature)
        }
    }

    fn session(player: Uuid, session_id: Uuid, expires_at: i64) -> RemoteChatSessionData {
        let payload = profile_key_payload(player, expires_at, PLAYER_PUB);
        RemoteChatSessionData {
            session_id,
            public_key: plank_protocol::packets::play::ProfilePublicKeyData {
                expires_at,
                key: plank_protocol::types::BoundedByteArray(PLAYER_PUB.to_vec()),
                key_signature: plank_protocol::types::BoundedByteArray(
                    sign_sha1(MOJANG_PRIV, &payload).expect("sign the profile key"),
                ),
            },
        }
    }

    fn chat(
        player: Uuid,
        session_id: Uuid,
        index: i32,
        content: &str,
        timestamp: i64,
        last_seen: &[MessageSignature],
    ) -> Chat {
        let link = SignedLink {
            index,
            sender: player,
            session: session_id,
        };
        let body = SignedBody {
            content,
            timestamp,
            salt: 5,
            last_seen,
        };
        let payload = signed_payload(link, &body);
        let signature = sign_sha256(PLAYER_PRIV, &payload).expect("sign the chat");
        Chat {
            message: BoundedString(content.to_owned()),
            timestamp,
            salt: 5,
            signature: Some(MessageSignature(Box::new(
                signature
                    .try_into()
                    .expect("RSA-2048 signature is 256 bytes"),
            ))),
            last_seen: LastSeenUpdate::default(),
        }
    }

    fn signed_state(session_id: Uuid) -> (PlayerChatState, Uuid, TestAuthority) {
        let player = Uuid::from_u128(0x1234);
        let authority = TestAuthority::new(true);
        let mut state = PlayerChatState::default();
        assert_eq!(
            state.update_session(session(player, session_id, i64::MAX), player, &authority),
            Ok(SessionUpdate::Accepted)
        );
        (state, player, authority)
    }

    #[test]
    fn a_valid_session_starts_at_index_zero() {
        let (mut state, player, _) = signed_state(Uuid::from_u128(1));
        let packet = chat(player, Uuid::from_u128(1), 0, "hello", 1_000, &[]);
        assert!(matches!(
            state.decode(&packet, &[], 1_000, false),
            Ok(Decoded::Signed { link, .. }) if link.index == 0
        ));
        assert!(state.session_data(i64::MAX).is_some());
    }

    #[test]
    fn missing_signature_and_expired_keys_are_decode_failures() {
        let (mut state, player, _) = signed_state(Uuid::from_u128(1));
        let mut packet = chat(player, Uuid::from_u128(1), 0, "hello", 1_000, &[]);
        packet.signature = None;
        assert_eq!(
            state.decode(&packet, &[], 1_000, false),
            Err(DecodeFailure::MissingProfileKey)
        );

        let player = Uuid::from_u128(2);
        let authority = TestAuthority::new(true);
        let mut expired = PlayerChatState::default();
        expired
            .update_session(session(player, Uuid::from_u128(2), 500), player, &authority)
            .unwrap();
        let packet = chat(player, Uuid::from_u128(2), 0, "hi", 1_000, &[]);
        assert_eq!(
            expired.decode(&packet, &[], 1_000, false),
            Err(DecodeFailure::ExpiredProfileKey)
        );
    }

    #[test]
    fn unsigned_chat_honours_enforcement() {
        let mut state = PlayerChatState::default();
        let mut packet = chat(Uuid::nil(), Uuid::nil(), 0, "hi", 1_000, &[]);
        packet.signature = None;
        assert_eq!(
            state.decode(&packet, &[], 1_000, false),
            Ok(Decoded::Unsigned)
        );
        assert_eq!(
            state.decode(&packet, &[], 1_000, true),
            Err(DecodeFailure::MissingProfileKey)
        );
    }

    #[test]
    fn timestamps_must_not_go_backwards_but_may_repeat() {
        let session_id = Uuid::from_u128(1);
        let (mut state, player, _) = signed_state(session_id);
        state
            .decode(
                &chat(player, session_id, 0, "a", 1_000, &[]),
                &[],
                1_000,
                false,
            )
            .unwrap();
        let equal = chat(player, session_id, 1, "b", 1_000, &[]);
        assert!(state.decode(&equal, &[], 1_000, false).is_ok());
        let backwards = chat(player, session_id, 2, "c", 999, &[]);
        assert_eq!(
            state.decode(&backwards, &[], 1_000, false),
            Err(DecodeFailure::OutOfOrderChat)
        );
        // The chain is broken now.
        assert_eq!(
            state.decode(
                &chat(player, session_id, 3, "d", 1_000, &[]),
                &[],
                1_000,
                false
            ),
            Err(DecodeFailure::ChainBroken)
        );
    }

    #[test]
    fn a_tampered_or_replayed_signature_breaks_the_chain() {
        let session_id = Uuid::from_u128(1);
        let (mut state, player, _) = signed_state(session_id);
        let first = chat(player, session_id, 0, "hello", 1_000, &[]);
        state.decode(&first, &[], 1_000, false).unwrap();

        let mut tampered = chat(player, session_id, 1, "hello", 1_000, &[]);
        if let Some(signature) = &mut tampered.signature {
            signature.0[0] ^= 0xff;
        }
        assert_eq!(
            state.decode(&tampered, &[], 1_000, false),
            Err(DecodeFailure::InvalidSignature)
        );
        assert_eq!(
            state.decode(
                &chat(player, session_id, 1, "hello", 1_000, &[]),
                &[],
                1_000,
                false
            ),
            Err(DecodeFailure::ChainBroken)
        );
    }

    #[test]
    fn a_replayed_message_fails_as_invalid_signature() {
        let session_id = Uuid::from_u128(1);
        let (mut state, player, _) = signed_state(session_id);
        let first = chat(player, session_id, 0, "hello", 1_000, &[]);
        state.decode(&first, &[], 1_000, false).unwrap();
        assert_eq!(
            state.decode(&first, &[], 1_000, false),
            Err(DecodeFailure::InvalidSignature)
        );
    }

    #[test]
    fn a_session_can_repeat_or_be_replaced_and_restarts_the_chain() {
        let player = Uuid::from_u128(1);
        let authority = TestAuthority::new(true);
        let first_id = Uuid::from_u128(10);
        let first = session(player, first_id, 10_000);
        let mut state = PlayerChatState::default();
        state
            .update_session(first.clone(), player, &authority)
            .unwrap();
        state
            .decode(
                &chat(player, first_id, 0, "a", 1_000, &[]),
                &[],
                1_000,
                false,
            )
            .unwrap();
        assert_eq!(
            state.update_session(first, player, &authority),
            Ok(SessionUpdate::Unchanged)
        );
        assert!(
            state
                .decode(
                    &chat(player, first_id, 1, "b", 1_000, &[]),
                    &[],
                    1_000,
                    false
                )
                .is_ok(),
            "resending the same session must not reset the chain"
        );

        let second_id = Uuid::from_u128(11);
        let second = session(player, second_id, 20_000);
        assert_eq!(
            state.update_session(second, player, &authority),
            Ok(SessionUpdate::Accepted)
        );
        assert!(
            state
                .decode(
                    &chat(player, second_id, 0, "c", 1_000, &[]),
                    &[],
                    1_000,
                    false
                )
                .is_ok(),
            "a new session restarts at index 0"
        );
    }

    #[test]
    fn a_new_key_that_expires_earlier_is_rejected() {
        let player = Uuid::from_u128(1);
        let authority = TestAuthority::new(true);
        let mut state = PlayerChatState::default();
        state
            .update_session(
                session(player, Uuid::from_u128(1), 10_000),
                player,
                &authority,
            )
            .unwrap();
        assert_eq!(
            state.update_session(
                session(player, Uuid::from_u128(2), 9_999),
                player,
                &authority
            ),
            Err(SessionFailure::ExpiredKey)
        );
    }

    #[test]
    fn an_invalid_mojang_signature_is_rejected() {
        let player = Uuid::from_u128(1);
        let authority = TestAuthority::new(true);
        let mut data = session(player, Uuid::from_u128(1), i64::MAX);
        data.public_key.key_signature.0[0] ^= 0xff;
        let mut state = PlayerChatState::default();
        assert_eq!(
            state.update_session(data, player, &authority),
            Err(SessionFailure::InvalidSignature)
        );
    }

    #[test]
    fn unavailable_keys_ignore_the_session() {
        let player = Uuid::from_u128(1);
        let authority = TestAuthority::new(false);
        let mut state = PlayerChatState::default();
        assert_eq!(
            state.update_session(
                session(player, Uuid::from_u128(1), i64::MAX),
                player,
                &authority
            ),
            Ok(SessionUpdate::IgnoredKeys)
        );
        let mut packet = chat(player, Uuid::from_u128(1), 0, "hi", 1_000, &[]);
        packet.signature = None;
        assert_eq!(
            state.decode(&packet, &[], 1_000, false),
            Ok(Decoded::Unsigned)
        );
    }

    #[test]
    fn a_key_that_is_not_spki_is_a_malformed_packet() {
        let player = Uuid::from_u128(1);
        let authority = TestAuthority::new(true);
        let payload = profile_key_payload(player, i64::MAX, b"not a key");
        let data = RemoteChatSessionData {
            session_id: Uuid::from_u128(1),
            public_key: plank_protocol::packets::play::ProfilePublicKeyData {
                expires_at: i64::MAX,
                key: plank_protocol::types::BoundedByteArray(b"not a key".to_vec()),
                key_signature: plank_protocol::types::BoundedByteArray(
                    sign_sha1(MOJANG_PRIV, &payload).unwrap(),
                ),
            },
        };
        let mut state = PlayerChatState::default();
        assert_eq!(
            state.update_session(data, player, &authority),
            Err(SessionFailure::MalformedKey)
        );
    }

    /// A command argument takes its link like a chat message and only with its own signature.
    #[test]
    fn a_command_argument_verifies_on_the_same_chain_as_chat() {
        let session_id = Uuid::from_u128(1);
        let (mut state, player, _) = signed_state(session_id);
        state
            .decode(
                &chat(player, session_id, 0, "a", 1_000, &[]),
                &[],
                1_000,
                false,
            )
            .unwrap();
        let argument = chat(player, session_id, 1, "argument", 1_000, &[]);
        let body = SignedBody {
            content: "argument",
            timestamp: 1_000,
            salt: 5,
            last_seen: &[],
        };
        assert!(matches!(
            state.unpack(argument.signature.as_ref(), &body, 1_000, false),
            Ok(Decoded::Signed { link, .. }) if link.index == 1
        ));
        assert_eq!(
            state.unpack(None, &body, 1_000, false),
            Err(DecodeFailure::MissingProfileKey)
        );
        assert!(
            state
                .decode(
                    &chat(player, session_id, 2, "b", 1_000, &[]),
                    &[],
                    1_000,
                    false
                )
                .is_ok()
        );
        state.break_chain();
        assert_eq!(
            state.decode(
                &chat(player, session_id, 3, "c", 1_000, &[]),
                &[],
                1_000,
                false
            ),
            Err(DecodeFailure::ChainBroken)
        );
    }

    #[test]
    fn last_seen_and_ack_failures_are_reported() {
        let (mut state, _, _) = signed_state(Uuid::from_u128(1));
        assert!(state.apply_last_seen(LastSeenUpdate::default()).is_ok());
        assert!(state.apply_ack(0).is_ok());
        assert_eq!(
            state.apply_ack(1),
            Err(last_seen::ValidationError),
            "initial window leaves no room for an offset"
        );
        let bad = LastSeenUpdate {
            checksum: 9,
            ..LastSeenUpdate::default()
        };
        assert_eq!(state.apply_last_seen(bad), Err(last_seen::ValidationError));
        assert_eq!(state.tracked_count(), 20);
    }

    #[test]
    fn sent_messages_fill_the_cache_and_tracking_window() {
        let (mut state, _, _) = signed_state(Uuid::from_u128(1));
        let signature = MessageSignature(Box::new([3; 256]));
        state.track_sent(&[], signature.clone());
        assert_eq!(state.cache().pack(&signature), Some(0));
        assert_eq!(state.tracked_count(), 21);
        assert_eq!(
            state.cache().get(0),
            Some(&signature),
            "VarInt id 1 maps to cache slot 0"
        );
    }

    #[test]
    fn a_very_old_message_is_only_flagged() {
        let session_id = Uuid::from_u128(1);
        let (mut state, player, _) = signed_state(session_id);
        let packet = chat(player, session_id, 0, "old", 1_000, &[]);
        let now = 1_000 + MESSAGE_EXPIRES_AFTER_SERVER_MS + 1;
        assert!(matches!(
            state.decode(&packet, &[], now, false),
            Ok(Decoded::Signed {
                older_than_five_minutes: true,
                ..
            })
        ));
    }

    #[test]
    fn varint_ack_offset_is_signed() {
        // VarInt negative offsets are rejected without arithmetic overflow.
        let mut state = PlayerChatState::default();
        assert_eq!(
            state.apply_ack(VarInt(-1).0),
            Err(last_seen::ValidationError)
        );
    }
}
