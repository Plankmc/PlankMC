//! `login` state: identification, encryption and compression setup.

use plank_types::{GameProfile, Identifier};
use uuid::Uuid;

use crate::ids::login::{clientbound as cb, serverbound as sb};
use crate::packets::serverbound_enum;
use crate::text::JsonText;
use crate::types::{BoundedRawBytes, BoundedString, ByteArray, VarInt};
use crate::{Decode, Encode, Packet};

/// `minecraft:hello` (serverbound): the player name (and the UUID the client believes it has,
/// which servers ignore).
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::HELLO)]
pub struct Hello {
    /// Player name, at most 16 characters.
    pub name: BoundedString<16>,
    /// The client's profile UUID (ignored by vanilla).
    pub profile_id: Uuid,
}

/// `minecraft:key` (serverbound): the RSA-encrypted shared secret and challenge.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::KEY)]
pub struct Key {
    /// Encrypted AES shared secret.
    pub key_bytes: ByteArray,
    /// Encrypted challenge.
    pub encrypted_challenge: ByteArray,
}

/// `minecraft:login_acknowledged` (serverbound, empty): switches to configuration.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::LOGIN_ACKNOWLEDGED)]
pub struct LoginAcknowledged;

/// `minecraft:custom_query` (clientbound): a login plugin request, such as Velocity's
/// `velocity:player_info` forwarding query.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::CUSTOM_QUERY)]
pub struct CustomQuery {
    /// Server-generated transaction id the answer must echo.
    pub transaction_id: VarInt,
    /// Query channel, e.g. `velocity:player_info`.
    pub channel: Identifier,
    /// Query payload (rest of the packet).
    pub payload: BoundedRawBytes<1_048_576>,
}

/// `minecraft:custom_query_answer` (serverbound): answer to a login plugin request.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::CUSTOM_QUERY_ANSWER)]
pub struct CustomQueryAnswer {
    /// Transaction id of the request.
    pub transaction_id: VarInt,
    /// Optional payload (rest of the packet).
    pub payload: Option<BoundedRawBytes<1_048_576>>,
}

/// `minecraft:login_disconnect` (clientbound): the reason is JSON text in this state.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::LOGIN_DISCONNECT)]
pub struct LoginDisconnect {
    /// Disconnect reason.
    pub reason: JsonText,
}

/// `minecraft:hello` (clientbound, 26.3; `minecraft:key` from 26.4): encryption request.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::KEY)]
pub struct EncryptionRequest {
    /// Server id (vanilla sends an empty string).
    pub server_id: BoundedString<20>,
    /// X.509 DER encoded RSA public key.
    pub public_key: ByteArray,
    /// Random challenge.
    pub challenge: ByteArray,
    /// Whether the client must authenticate with Mojang.
    pub should_authenticate: bool,
}

/// `minecraft:login_compression` (clientbound, 26.3; `minecraft:setup_compression` from 26.4):
/// enables compression.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::SETUP_COMPRESSION)]
pub struct LoginCompression {
    /// Packets of at least this many bytes are compressed.
    pub threshold: VarInt,
}

/// `minecraft:login_finished` (clientbound): the final profile and a session id.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::LOGIN_FINISHED)]
pub struct LoginFinished {
    /// The player's profile as decided by the server.
    pub profile: GameProfile,
    /// Random id shared by all connections of the current server session.
    pub session_id: Uuid,
}

serverbound_enum! {
    /// Serverbound packets of the login state.
    pub enum Serverbound {
        Hello(Hello),
        Key(Key),
        LoginAcknowledged(LoginAcknowledged),
        CustomQueryAnswer(CustomQueryAnswer),
    }
}

/// Clientbound packets of the login state (decoded by test clients).
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum Clientbound {
    LoginDisconnect(LoginDisconnect),
    EncryptionRequest(EncryptionRequest),
    CustomQuery(CustomQuery),
    LoginCompression(LoginCompression),
    LoginFinished(LoginFinished),
    Other(crate::packets::Unknown),
}

impl Clientbound {
    /// Decodes a whole packet (`VarInt id` + body).
    pub fn decode_packet(packet: &[u8]) -> Result<Self, crate::DecodeError> {
        use crate::ids_26_3::login::clientbound as cb;
        let (id, body) = crate::frame::split_packet_id(packet)?;
        Ok(match id {
            cb::LOGIN_DISCONNECT => Self::LoginDisconnect(crate::decode_exact(body)?),
            cb::HELLO => Self::EncryptionRequest(crate::decode_exact(body)?),
            cb::CUSTOM_QUERY => Self::CustomQuery(crate::decode_exact(body)?),
            cb::LOGIN_COMPRESSION => Self::LoginCompression(crate::decode_exact(body)?),
            cb::LOGIN_FINISHED => Self::LoginFinished(crate::decode_exact(body)?),
            _ => Self::Other(crate::packets::Unknown {
                id,
                body: body.to_vec(),
            }),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::BoundedRawBytes;
    use crate::{DecodeError, EncodeError, decode_exact, encode_packet};
    use plank_types::Identifier;

    const MAX_QUERY_PAYLOAD: usize = 1_048_576;

    fn channel() -> Identifier {
        Identifier::parse("velocity:player_info").unwrap()
    }

    #[test]
    fn custom_query_round_trip() {
        let packet = CustomQuery {
            transaction_id: VarInt(7),
            channel: channel(),
            payload: BoundedRawBytes(vec![0x04]),
        };
        let bytes = encode_packet(&packet).unwrap();
        assert_eq!(i32::from(bytes[0]), cb::CUSTOM_QUERY);
        assert_eq!(bytes[0], 4);
        assert_eq!(
            Clientbound::decode_packet(&bytes).unwrap(),
            Clientbound::CustomQuery(packet)
        );
    }

    #[test]
    fn custom_query_answer_round_trip() {
        for payload in [None, Some(BoundedRawBytes(vec![0xDE, 0xAD, 0xBE, 0xEF]))] {
            let packet = CustomQueryAnswer {
                transaction_id: VarInt(3),
                payload,
            };
            let bytes = encode_packet(&packet).unwrap();
            assert_eq!(i32::from(bytes[0]), sb::CUSTOM_QUERY_ANSWER);
            assert_eq!(bytes[0], 2);
            assert_eq!(
                decode_exact::<CustomQueryAnswer>(&bytes[1..]).unwrap(),
                packet
            );
            assert_eq!(
                Serverbound::decode_packet(&bytes).unwrap(),
                Serverbound::CustomQueryAnswer(packet.clone())
            );
        }
    }

    #[test]
    fn bounded_raw_accepts_1_mib_and_rejects_1_mib_plus_one() {
        let exact = BoundedRawBytes(vec![0xAB; MAX_QUERY_PAYLOAD]);
        let query = CustomQuery {
            transaction_id: VarInt(1),
            channel: channel(),
            payload: exact.clone(),
        };
        let bytes = encode_packet(&query).unwrap();
        assert_eq!(
            Clientbound::decode_packet(&bytes).unwrap(),
            Clientbound::CustomQuery(query)
        );

        let oversized = BoundedRawBytes(vec![0xAB; MAX_QUERY_PAYLOAD + 1]);
        assert_eq!(
            encode_packet(&CustomQuery {
                transaction_id: VarInt(1),
                channel: channel(),
                payload: oversized.clone(),
            }),
            Err(EncodeError::CollectionTooLarge(MAX_QUERY_PAYLOAD + 1))
        );

        let mut bytes = Vec::new();
        VarInt(cb::CUSTOM_QUERY).encode(&mut bytes).unwrap();
        VarInt(1).encode(&mut bytes).unwrap();
        channel().encode(&mut bytes).unwrap();
        bytes.extend_from_slice(&oversized.0);
        assert_eq!(
            Clientbound::decode_packet(&bytes),
            Err(DecodeError::InvalidLength(
                i64::try_from(MAX_QUERY_PAYLOAD + 1).unwrap()
            ))
        );

        let answer = CustomQueryAnswer {
            transaction_id: VarInt(1),
            payload: Some(exact),
        };
        let bytes = encode_packet(&answer).unwrap();
        assert_eq!(
            Serverbound::decode_packet(&bytes).unwrap(),
            Serverbound::CustomQueryAnswer(answer)
        );
        assert_eq!(
            encode_packet(&CustomQueryAnswer {
                transaction_id: VarInt(1),
                payload: Some(oversized.clone()),
            }),
            Err(EncodeError::CollectionTooLarge(MAX_QUERY_PAYLOAD + 1))
        );

        let mut bytes = Vec::new();
        VarInt(sb::CUSTOM_QUERY_ANSWER).encode(&mut bytes).unwrap();
        VarInt(1).encode(&mut bytes).unwrap();
        true.encode(&mut bytes).unwrap();
        bytes.extend_from_slice(&oversized.0);
        assert_eq!(
            Serverbound::decode_packet(&bytes),
            Err(DecodeError::InvalidLength(
                i64::try_from(MAX_QUERY_PAYLOAD + 1).unwrap()
            ))
        );
    }
}
