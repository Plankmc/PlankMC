//! Chat packets of the play state: player chat (clientbound) and chat, acknowledgements and
//! chat sessions (serverbound).

use plank_types::TextComponent;
use uuid::Uuid;

use crate::codec::{read_length, take};
use crate::ids::play::{clientbound as cb, serverbound as sb};
use crate::types::{BoundedByteArray, BoundedString, FixedBitSet, VarInt};
use crate::{Decode, DecodeError, Encode, EncodeError, Packet};

/// Maximum length of a chat message in UTF-16 units.
pub const MAX_CHAT_LENGTH: usize = 256;

/// Maximum number of last-seen message signatures.
pub const MAX_LAST_SEEN: usize = 20;

/// A message signature (`MessageSignature`): exactly 256 bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageSignature(pub Box<[u8; 256]>);

impl Encode for MessageSignature {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        out.extend_from_slice(self.0.as_slice());
        Ok(())
    }
}

impl Decode for MessageSignature {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let mut bytes = Box::new([0u8; 256]);
        bytes.copy_from_slice(take(input, 256)?);
        Ok(Self(bytes))
    }
}

/// A signature in a last-seen list (`MessageSignature.Packed`): an index into the receiver's
/// signature cache, or the full signature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PackedSignature {
    /// Cache index (written as `VarInt id + 1`).
    Id(i32),
    /// Full signature (written after a `VarInt 0`).
    Full(MessageSignature),
}

impl Encode for PackedSignature {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        match self {
            Self::Id(id) => VarInt(id.wrapping_add(1)).encode(out),
            Self::Full(signature) => {
                VarInt(0).encode(out)?;
                signature.encode(out)
            }
        }
    }
}

impl Decode for PackedSignature {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        match VarInt::decode(input)?.0 {
            0 => Ok(Self::Full(MessageSignature::decode(input)?)),
            id => Ok(Self::Id(id.wrapping_sub(1))),
        }
    }
}

/// The signed body of a chat message as sent to clients (`SignedMessageBody.Packed`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedMessageBody {
    /// Message text (at most 256 UTF-16 units).
    pub content: String,
    /// Epoch milliseconds.
    pub timestamp: i64,
    /// Signature salt.
    pub salt: i64,
    /// Last-seen signatures (at most [`MAX_LAST_SEEN`]).
    pub last_seen: Vec<PackedSignature>,
}

impl Encode for SignedMessageBody {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        crate::types::write_string(&self.content, MAX_CHAT_LENGTH, out)?;
        self.timestamp.encode(out)?;
        self.salt.encode(out)?;
        if self.last_seen.len() > MAX_LAST_SEEN {
            return Err(EncodeError::CollectionTooLarge(self.last_seen.len()));
        }
        self.last_seen.encode(out)
    }
}

impl Decode for SignedMessageBody {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let content = crate::types::read_string(input, MAX_CHAT_LENGTH)?;
        let timestamp = i64::decode(input)?;
        let salt = i64::decode(input)?;
        let count = read_length(input)?;
        if count > MAX_LAST_SEEN {
            return Err(DecodeError::InvalidLength(
                i64::try_from(count).unwrap_or(i64::MAX),
            ));
        }
        let mut last_seen = Vec::with_capacity(count);
        for _ in 0..count {
            last_seen.push(PackedSignature::decode(input)?);
        }
        Ok(Self {
            content,
            timestamp,
            salt,
            last_seen,
        })
    }
}

/// Which parts of a message the server's filter hid (`FilterMask`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum FilterMask {
    /// Type 0: nothing filtered.
    #[default]
    PassThrough,
    /// Type 1: the whole message is filtered.
    FullyFiltered,
    /// Type 2: the characters whose bits are set are filtered (`BitSet.toLongArray()`).
    PartiallyFiltered(Vec<i64>),
}

impl Encode for FilterMask {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        match self {
            Self::PassThrough => VarInt(0).encode(out),
            Self::FullyFiltered => VarInt(1).encode(out),
            Self::PartiallyFiltered(mask) => {
                VarInt(2).encode(out)?;
                mask.encode(out)
            }
        }
    }
}

impl Decode for FilterMask {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        match VarInt::decode(input)?.0 {
            0 => Ok(Self::PassThrough),
            1 => Ok(Self::FullyFiltered),
            2 => Ok(Self::PartiallyFiltered(Vec::decode(input)?)),
            other => Err(DecodeError::InvalidValue {
                what: "filter mask type",
                value: other.into(),
            }),
        }
    }
}

/// A chat type bound to its sender (`ChatType.Bound`).
///
/// The chat type is a registry reference (written as `VarInt id + 1`); inline chat types
/// (`VarInt 0` followed by the decorations) are not modelled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatTypeBound {
    /// `minecraft:chat_type` registry id (`minecraft:chat` is 0).
    pub chat_type: i32,
    /// Sender name.
    pub name: TextComponent,
    /// Target name (for `/msg`-like chat types).
    pub target_name: Option<TextComponent>,
}

impl Encode for ChatTypeBound {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        if self.chat_type < 0 || self.chat_type == i32::MAX {
            return Err(EncodeError::InvalidValue("chat type registry id"));
        }
        VarInt(self.chat_type + 1).encode(out)?;
        self.name.encode(out)?;
        self.target_name.encode(out)
    }
}

impl Decode for ChatTypeBound {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let holder = VarInt::decode(input)?.0;
        if holder <= 0 {
            return Err(DecodeError::InvalidValue {
                what: "chat type holder (inline chat types are not modelled)",
                value: holder.into(),
            });
        }
        Ok(Self {
            chat_type: holder - 1,
            name: TextComponent::decode(input)?,
            target_name: Option::decode(input)?,
        })
    }
}

/// `minecraft:player_chat`: a chat message from a player.
///
/// For an unsigned (offline) message Paper sends: per-receiver `global_index`, the sender's
/// UUID, `index` 0, no signature, the body with the server timestamp, salt 0 and no last-seen
/// signatures, no unsigned content, [`FilterMask::PassThrough`], chat type 0 (`minecraft:chat`)
/// and the sender's name as plain text.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::PLAYER_CHAT)]
pub struct PlayerChat {
    /// Index of this message among all messages sent to the receiver.
    pub global_index: VarInt,
    /// Sender UUID.
    pub sender: Uuid,
    /// Index in the sender's signed message chain.
    pub index: VarInt,
    /// Signature, absent for unsigned messages.
    pub signature: Option<MessageSignature>,
    /// Signed body.
    pub body: SignedMessageBody,
    /// Decorated content when it differs from the signed text.
    pub unsigned_content: Option<TextComponent>,
    /// Filter mask.
    pub filter_mask: FilterMask,
    /// Chat type and names.
    pub chat_type: ChatTypeBound,
}

/// Acknowledged last-seen messages sent with chat (`LastSeenMessages.Update`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Encode, Decode)]
pub struct LastSeenUpdate {
    /// Messages acknowledged since the previous update.
    pub offset: VarInt,
    /// Acknowledged slots (20 bits).
    pub acknowledged: FixedBitSet<3>,
    /// Checksum of the last-seen list; 0 means "do not check".
    pub checksum: i8,
}

/// `minecraft:chat` (serverbound): a chat message.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::CHAT)]
pub struct Chat {
    /// Message text (at most 256 UTF-16 units).
    pub message: BoundedString<MAX_CHAT_LENGTH>,
    /// Client epoch milliseconds.
    pub timestamp: i64,
    /// Signature salt.
    pub salt: i64,
    /// Signature, absent for unsigned clients.
    pub signature: Option<MessageSignature>,
    /// Acknowledgements.
    pub last_seen: LastSeenUpdate,
}

/// `minecraft:chat_ack`: acknowledges signed messages.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::CHAT_ACK)]
pub struct ChatAck {
    /// Messages acknowledged since the previous acknowledgement.
    pub offset: VarInt,
}

/// A profile public key (`ProfilePublicKey.Data`).
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
pub struct ProfilePublicKeyData {
    /// Expiry in epoch milliseconds.
    pub expires_at: i64,
    /// X.509 encoded RSA key (at most 512 bytes).
    pub key: BoundedByteArray<512>,
    /// Mojang's signature of the key (at most 4096 bytes).
    pub key_signature: BoundedByteArray<4096>,
}

/// A chat session (`RemoteChatSession.Data`).
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
pub struct RemoteChatSessionData {
    /// Session id.
    pub session_id: Uuid,
    /// Public key.
    pub public_key: ProfilePublicKeyData,
}

/// `minecraft:chat_session_update`: the client's signing key. Decoded and ignored until signed
/// chat is supported.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::CHAT_SESSION_UPDATE)]
pub struct ChatSessionUpdate(pub RemoteChatSessionData);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode_exact;
    use proptest::prelude::*;

    fn enc<T: Encode>(value: &T) -> Vec<u8> {
        let mut out = Vec::new();
        value.encode(&mut out).unwrap();
        out
    }

    #[test]
    fn chat_layout() {
        let chat = Chat {
            message: "hello".into(),
            timestamp: 1,
            salt: 2,
            signature: None,
            last_seen: LastSeenUpdate {
                offset: VarInt(0),
                acknowledged: FixedBitSet::default(),
                checksum: 1,
            },
        };
        let bytes = enc(&chat);
        let mut expected = vec![5, b'h', b'e', b'l', b'l', b'o'];
        expected.extend_from_slice(&1i64.to_be_bytes());
        expected.extend_from_slice(&2i64.to_be_bytes());
        expected.extend_from_slice(&[0, 0, 0, 0, 0, 1]);
        assert_eq!(bytes, expected);
        assert_eq!(decode_exact::<Chat>(&bytes).unwrap(), chat);
    }

    #[test]
    fn chat_rejects_long_messages() {
        let mut bytes = Vec::new();
        crate::types::write_string(&"a".repeat(257), 300, &mut bytes).unwrap();
        bytes.extend_from_slice(&[0; 16 + 1 + 5]);
        assert!(decode_exact::<Chat>(&bytes).is_err());
    }

    #[test]
    fn chat_type_holder_is_id_plus_one() {
        let bound = ChatTypeBound {
            chat_type: 0,
            name: "Bravo".into(),
            target_name: None,
        };
        let bytes = enc(&bound);
        assert_eq!(bytes, [1, 8, 0, 5, b'B', b'r', b'a', b'v', b'o', 0]);
        assert!(decode_exact::<ChatTypeBound>(&[0, 8, 0, 0, 0]).is_err());
    }

    #[test]
    fn chat_session_round_trip() {
        let packet = ChatSessionUpdate(RemoteChatSessionData {
            session_id: Uuid::from_u128(7),
            public_key: ProfilePublicKeyData {
                expires_at: 123,
                key: BoundedByteArray(vec![1; 294]),
                key_signature: BoundedByteArray(vec![2; 512]),
            },
        });
        assert_eq!(
            decode_exact::<ChatSessionUpdate>(&enc(&packet)).unwrap(),
            packet
        );
        // A key longer than 512 bytes is rejected like vanilla's `readByteArray(512)`.
        let mut bad = packet;
        bad.0.public_key.key = BoundedByteArray(vec![1; 513]);
        let mut bytes = Vec::new();
        Uuid::from_u128(7).encode(&mut bytes).unwrap();
        123i64.encode(&mut bytes).unwrap();
        crate::types::ByteArray(bad.0.public_key.key.0.clone())
            .encode(&mut bytes)
            .unwrap();
        crate::types::ByteArray(vec![]).encode(&mut bytes).unwrap();
        assert!(decode_exact::<ChatSessionUpdate>(&bytes).is_err());
    }

    fn arb_signature() -> impl Strategy<Value = MessageSignature> {
        any::<u8>().prop_map(|b| MessageSignature(Box::new([b; 256])))
    }

    proptest! {
        #[test]
        fn player_chat_round_trip(
            global_index in any::<i32>(),
            index in any::<i32>(),
            signature in proptest::option::of(arb_signature()),
            content in "\\PC{0,64}",
            timestamp in any::<i64>(),
            salt in any::<i64>(),
            ids in proptest::collection::vec(0..1000i32, 0..20),
            unsigned in proptest::option::of("[a-z]{0,8}"),
            mask in proptest::collection::vec(any::<i64>(), 0..3),
            chat_type in 0..100i32,
        ) {
            let packet = PlayerChat {
                global_index: VarInt(global_index),
                sender: Uuid::from_u128(42),
                index: VarInt(index),
                signature,
                body: SignedMessageBody {
                    content,
                    timestamp,
                    salt,
                    last_seen: ids.into_iter().map(PackedSignature::Id).collect(),
                },
                unsigned_content: unsigned.map(TextComponent::text),
                filter_mask: if mask.is_empty() {
                    FilterMask::PassThrough
                } else {
                    FilterMask::PartiallyFiltered(mask)
                },
                chat_type: ChatTypeBound {
                    chat_type,
                    name: "Steve".into(),
                    target_name: Some("Alex".into()),
                },
            };
            let bytes = enc(&packet);
            prop_assert_eq!(decode_exact::<PlayerChat>(&bytes).unwrap(), packet);
        }
    }
}
