//! `login` state: identification, encryption and compression setup.

use plank_types::GameProfile;
use uuid::Uuid;

use crate::ids::login::{clientbound as cb, serverbound as sb};
use crate::packets::serverbound_enum;
use crate::text::JsonText;
use crate::types::{BoundedString, ByteArray, VarInt};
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

/// `minecraft:custom_query_answer` (serverbound): answer to a login plugin request.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::CUSTOM_QUERY_ANSWER)]
pub struct CustomQueryAnswer {
    /// Transaction id of the request.
    pub transaction_id: VarInt,
    /// Optional payload (rest of the packet).
    pub payload: Option<crate::types::RawBytes>,
}

/// `minecraft:login_disconnect` (clientbound): the reason is JSON text in this state.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::LOGIN_DISCONNECT)]
pub struct LoginDisconnect {
    /// Disconnect reason.
    pub reason: JsonText,
}

/// `minecraft:hello` (clientbound): encryption request.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::HELLO)]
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

/// `minecraft:login_compression` (clientbound): enables compression.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::LOGIN_COMPRESSION)]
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
    LoginCompression(LoginCompression),
    LoginFinished(LoginFinished),
    Other(crate::packets::Unknown),
}

impl Clientbound {
    /// Decodes a whole packet (`VarInt id` + body).
    pub fn decode_packet(packet: &[u8]) -> Result<Self, crate::DecodeError> {
        let (id, body) = crate::frame::split_packet_id(packet)?;
        Ok(match id {
            cb::LOGIN_DISCONNECT => Self::LoginDisconnect(crate::decode_exact(body)?),
            cb::HELLO => Self::EncryptionRequest(crate::decode_exact(body)?),
            cb::LOGIN_COMPRESSION => Self::LoginCompression(crate::decode_exact(body)?),
            cb::LOGIN_FINISHED => Self::LoginFinished(crate::decode_exact(body)?),
            _ => Self::Other(crate::packets::Unknown {
                id,
                body: body.to_vec(),
            }),
        })
    }
}
