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

/// The 26.4 login exchange (protocol 778).
///
/// 26.4 replaced 26.3's `hello`/`login_compression` exchange with an X25519
/// key request, optional compression setup, and an options acknowledgement.
/// The 26.3 types above stay unchanged; this module is selected by the
/// session's version and by the 26.4 packet id table.
pub mod v26_4 {
    use uuid::Uuid;

    use plank_types::GameProfile;

    use crate::packets::Unknown;
    use crate::types::{BoundedByteArray, BoundedString, VarInt};
    use crate::version_ids;
    use crate::{Decode, DecodeError, Encode, EncodeError, decode_exact};

    /// `minecraft:key` (clientbound): the server's X25519 key and login salt.
    #[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
    pub struct KeyRequest {
        /// Random salt, mixed into the HKDF salt.
        pub salt: i64,
        /// Server id, at most 20 characters (`server` for a vanilla server).
        pub server_id: BoundedString<20>,
        /// The server's X25519 public key as X.509 `SubjectPublicKeyInfo` DER.
        pub public_key: BoundedByteArray<384>,
        /// Whether the client must authenticate with the session service.
        pub should_authenticate: bool,
    }

    /// `minecraft:key` (serverbound): the client's X25519 key and integrity MAC.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct KeyResponse {
        /// The client's X25519 public key as X.509 `SubjectPublicKeyInfo` DER.
        pub client_key: BoundedByteArray<384>,
        /// The 32-byte integrity digest.
        pub signature: [u8; 32],
    }

    impl Encode for KeyResponse {
        fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
            self.client_key.encode(out)?;
            out.extend_from_slice(&self.signature);
            Ok(())
        }
    }

    impl Decode for KeyResponse {
        fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
            let client_key = BoundedByteArray::<384>::decode(input)?;
            let Some((head, tail)) = input.split_at_checked(32) else {
                return Err(DecodeError::UnexpectedEof);
            };
            let mut signature = [0u8; 32];
            signature.copy_from_slice(head);
            *input = tail;
            Ok(Self {
                client_key,
                signature,
            })
        }
    }

    /// `minecraft:setup_compression` (clientbound): the compression threshold.
    #[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
    pub struct SetupCompression {
        /// Packets at least this large are compressed.
        pub threshold: VarInt,
    }

    /// `minecraft:apply_options` (clientbound) and `minecraft:login_finished`'s options byte.
    ///
    /// Bit 0 is encryption, bit 1 is compression.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Options(pub u8);

    impl Options {
        /// Encryption is enabled.
        pub const ENCRYPTION: Self = Self(1);
        /// Compression is enabled.
        pub const COMPRESSION: Self = Self(2);

        /// Whether the encryption bit is set.
        pub const fn is_encryption(self) -> bool {
            self.0 & Self::ENCRYPTION.0 != 0
        }

        /// Whether the compression bit is set.
        pub const fn is_compression(self) -> bool {
            self.0 & Self::COMPRESSION.0 != 0
        }
    }

    impl Encode for Options {
        fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
            self.0.encode(out)
        }
    }

    impl Decode for Options {
        fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
            u8::decode(input).map(Self)
        }
    }

    /// `minecraft:apply_options` (clientbound): asks the client to turn on options.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode)]
    pub struct ApplyOptions {
        /// Option flags, see [`Options`].
        pub options: Options,
    }

    /// `minecraft:options_applied` (serverbound, empty): acknowledges [`ApplyOptions`].
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode)]
    pub struct OptionsApplied;

    /// `minecraft:login_finished` (clientbound): profile, session id and the options to apply
    /// after the acknowledgement.
    #[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
    pub struct LoginFinished {
        /// The player's profile.
        pub profile: GameProfile,
        /// Server-session id.
        pub session_id: Uuid,
        /// Option flags, see [`Options`].
        pub options: Options,
    }

    /// Clientbound 26.4 login packets.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum Clientbound {
        /// A login-state kick (JSON text).
        LoginDisconnect(super::LoginDisconnect),
        /// The server's key request.
        Key(KeyRequest),
        /// The final profile and options.
        LoginFinished(LoginFinished),
        /// Compression threshold.
        SetupCompression(SetupCompression),
        /// A login plugin request.
        CustomQuery(super::CustomQuery),
        /// Options to apply before the next packet.
        ApplyOptions(ApplyOptions),
        /// A packet this module does not model.
        Other(Unknown),
    }

    impl Clientbound {
        /// Decodes a 26.4 clientbound login packet body by its id in the 26.4 table.
        pub fn decode(id: i32, body: &[u8]) -> Result<Self, DecodeError> {
            let name = version_ids::table("26.4", "login", "clientbound")
                .and_then(|table| table.name_of(id))
                .ok_or(DecodeError::InvalidValue {
                    what: "26.4 clientbound login packet id",
                    value: i64::from(id),
                })?;
            Ok(match name {
                "minecraft:login_disconnect" => Self::LoginDisconnect(decode_exact(body)?),
                "minecraft:key" => Self::Key(decode_exact(body)?),
                "minecraft:login_finished" => Self::LoginFinished(decode_exact(body)?),
                "minecraft:setup_compression" => Self::SetupCompression(decode_exact(body)?),
                "minecraft:custom_query" => Self::CustomQuery(decode_exact(body)?),
                "minecraft:apply_options" => Self::ApplyOptions(decode_exact(body)?),
                _ => Self::Other(Unknown {
                    id,
                    body: body.to_vec(),
                }),
            })
        }
    }

    /// Serverbound 26.4 login packets.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum Serverbound {
        /// The player name and the UUID the client believes it has.
        Hello(super::Hello),
        /// The client's key and integrity MAC.
        Key(KeyResponse),
        /// Answer to a login plugin request.
        CustomQueryAnswer(super::CustomQueryAnswer),
        /// Switches to configuration.
        LoginAcknowledged(super::LoginAcknowledged),
        /// Acknowledges the applied options.
        OptionsApplied(OptionsApplied),
    }

    impl Serverbound {
        /// The packet's name in the 26.4 table.
        pub fn name(&self) -> &'static str {
            match self {
                Self::Hello(_) => "minecraft:hello",
                Self::Key(_) => "minecraft:key",
                Self::CustomQueryAnswer(_) => "minecraft:custom_query_answer",
                Self::LoginAcknowledged(_) => "minecraft:login_acknowledged",
                Self::OptionsApplied(_) => "minecraft:options_applied",
            }
        }

        /// The packet body.
        pub fn body(&self) -> Result<Vec<u8>, EncodeError> {
            let mut out = Vec::new();
            match self {
                Self::Hello(packet) => packet.encode(&mut out)?,
                Self::Key(packet) => packet.encode(&mut out)?,
                Self::CustomQueryAnswer(packet) => packet.encode(&mut out)?,
                Self::LoginAcknowledged(packet) => packet.encode(&mut out)?,
                Self::OptionsApplied(packet) => packet.encode(&mut out)?,
            }
            Ok(out)
        }

        /// The whole packet: the 26.4 id followed by the body.
        pub fn encode_packet(&self) -> Result<Vec<u8>, EncodeError> {
            let id = version_ids::table("26.4", "login", "serverbound")
                .and_then(|table| table.id_of(self.name()))
                .ok_or(EncodeError::InvalidValue(
                    "26.4 serverbound login packet name",
                ))?;
            let mut out = Vec::new();
            VarInt(id).encode(&mut out)?;
            out.extend_from_slice(&self.body()?);
            Ok(out)
        }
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
    fn v26_4_login_packets_round_trip() {
        use crate::types::BoundedByteArray;
        use v26_4::{ApplyOptions, Clientbound, KeyRequest, KeyResponse, Options, Serverbound};

        let key = KeyRequest {
            salt: -0x0123_4567_89ab_cdef,
            server_id: BoundedString("server".into()),
            public_key: BoundedByteArray((0..44).collect()),
            should_authenticate: true,
        };
        let body = {
            let mut out = Vec::new();
            key.encode(&mut out).unwrap();
            out
        };
        let id = crate::version_ids::table("26.4", "login", "clientbound")
            .unwrap()
            .id_of("minecraft:key")
            .unwrap();
        assert_eq!(
            Clientbound::decode(id, &body).unwrap(),
            Clientbound::Key(key)
        );

        let response = KeyResponse {
            client_key: BoundedByteArray((0..44).collect()),
            signature: [0xA5; 32],
        };
        let encoded = Serverbound::Key(response.clone()).encode_packet().unwrap();
        assert_eq!(encoded[0], 1);
        assert_eq!(encoded.len(), 1 + 1 + 44 + 32);
        let body = &encoded[1..];
        assert_eq!(decode_exact::<KeyResponse>(body).unwrap(), response);

        for (packet, id) in [
            (Serverbound::OptionsApplied(v26_4::OptionsApplied), 5),
            (Serverbound::LoginAcknowledged(LoginAcknowledged), 3),
        ] {
            assert_eq!(packet.encode_packet().unwrap(), vec![id]);
        }

        let apply = ApplyOptions {
            options: Options(Options::ENCRYPTION.0 | Options::COMPRESSION.0),
        };
        let mut body = Vec::new();
        apply.encode(&mut body).unwrap();
        assert_eq!(
            Clientbound::decode(6, &body).unwrap(),
            Clientbound::ApplyOptions(apply)
        );
        assert!(apply.options.is_encryption() && apply.options.is_compression());
    }

    #[test]
    fn v26_4_login_packets_match_the_captured_bytes() {
        use v26_4::{KeyRequest, KeyResponse};

        let hex = |text: &str| -> Vec<u8> {
            (0..text.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
                .collect()
        };

        // Paper 26.4 build 67, online mode: salt, server id, X25519 SPKI, auth flag.
        let request = hex(
            "53661b07393cdbcb067365727665722c302a300506032b656e032100c09c905901296835\
             9f120ae852a42123859e005f159a233193482a82bb1c732501",
        );
        let decoded: KeyRequest = decode_exact(&request).unwrap();
        assert_eq!(decoded.salt, 6_009_520_470_611_516_363);
        assert_eq!(decoded.server_id.0, "server");
        assert!(decoded.should_authenticate);
        let mut reencoded = Vec::new();
        decoded.encode(&mut reencoded).unwrap();
        assert_eq!(reencoded, request);

        // The client's answer: its SPKI, then the 32-byte integrity digest.
        let response = hex(
            "2c302a300506032b656e032100132c442be010fbd57e72603328aa76e71fccc1503aae219\
             327d14d9c9993f4727fc3278e4d4abd0edab6db44a35566003089848a4fae26995870391c\
             bca431de",
        );
        let decoded: KeyResponse = decode_exact(&response).unwrap();
        assert_eq!(decoded.signature[0], 0x7f);
        assert_eq!(decoded.signature[31], 0xde);
        let mut reencoded = Vec::new();
        decoded.encode(&mut reencoded).unwrap();
        assert_eq!(reencoded, response);
    }

    #[test]
    fn v26_4_login_finished_carries_the_options_byte() {
        use v26_4::{LoginFinished, Options};

        let packet = LoginFinished {
            profile: GameProfile::offline("Alex"),
            session_id: Uuid::from_u128(7),
            options: Options(Options::COMPRESSION.0),
        };
        let mut body = Vec::new();
        packet.encode(&mut body).unwrap();
        assert_eq!(decode_exact::<LoginFinished>(&body).unwrap(), packet);
        assert_eq!(body.last(), Some(&2));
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
