//! `handshake` state: the first packet of every connection.

use crate::ids::handshake::serverbound as sb;
use crate::types::{BoundedString, VarInt};
use crate::{Decode, DecodeError, Encode, EncodeError, Packet};

/// What the client wants to do after the handshake.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Intent {
    /// Server list ping.
    Status,
    /// Join the server.
    Login,
    /// Join after being transferred from another server.
    Transfer,
}

impl Encode for Intent {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        VarInt(match self {
            Self::Status => 1,
            Self::Login => 2,
            Self::Transfer => 3,
        })
        .encode(out)
    }
}

impl Decode for Intent {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        match VarInt::decode(input)?.0 {
            1 => Ok(Self::Status),
            2 => Ok(Self::Login),
            3 => Ok(Self::Transfer),
            other => Err(DecodeError::InvalidValue {
                what: "handshake intent",
                value: other.into(),
            }),
        }
    }
}

/// `minecraft:intention`
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::INTENTION)]
pub struct Intention {
    /// Client protocol version.
    pub protocol_version: VarInt,
    /// Host name the client connected to (Paper caps it at 32767 UTF-16 units).
    pub host: BoundedString<32767>,
    /// Port the client connected to.
    pub port: u16,
    /// Next state.
    pub intent: Intent,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{decode_exact, encode_packet};

    #[test]
    fn intention_layout() {
        let packet = Intention {
            protocol_version: VarInt(777),
            host: "localhost".into(),
            port: 25565,
            intent: Intent::Login,
        };
        let bytes = encode_packet(&packet).unwrap();
        // id 0, VarInt 777 = 0x89 0x06, "localhost", 0x63DD, intent 2
        let mut expected = vec![0x00, 0x89, 0x06, 9];
        expected.extend_from_slice(b"localhost");
        expected.extend_from_slice(&[0x63, 0xDD, 0x02]);
        assert_eq!(bytes, expected);
        assert_eq!(decode_exact::<Intention>(&bytes[1..]).unwrap(), packet);
    }

    #[test]
    fn rejects_unknown_intent() {
        assert!(decode_exact::<Intent>(&[4]).is_err());
    }

    #[test]
    fn handshake_host_accepts_32767_and_rejects_32768() {
        let host = "a".repeat(32_767);
        let packet = Intention {
            protocol_version: VarInt(777),
            host: host.as_str().into(),
            port: 25565,
            intent: Intent::Login,
        };
        let bytes = encode_packet(&packet).unwrap();
        assert_eq!(decode_exact::<Intention>(&bytes[1..]).unwrap(), packet);

        let too_long = Intention {
            host: "a".repeat(32_768).as_str().into(),
            ..packet
        };
        assert_eq!(
            encode_packet(&too_long),
            Err(EncodeError::StringTooLong {
                len: 32_768,
                max: 32_767
            })
        );

        // The same length hand-encoded (as a legacy client would send it) must fail decode.
        let mut body = Vec::new();
        VarInt(777).encode(&mut body).unwrap();
        crate::types::write_string(&"a".repeat(32_768), 32_768, &mut body).unwrap();
        25565u16.encode(&mut body).unwrap();
        Intent::Login.encode(&mut body).unwrap();
        assert_eq!(
            decode_exact::<Intention>(&body),
            Err(DecodeError::StringTooLong(32_767))
        );
    }
}
