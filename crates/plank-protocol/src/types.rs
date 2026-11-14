//! Protocol data types and their wire codecs.

use plank_nbt::Tag;
use plank_types::{BlockPos, GameProfile, Identifier, ProfileProperty};
use uuid::Uuid;

use crate::codec::{read_length, take};
use crate::{Decode, DecodeError, Encode, EncodeError};

/// Default maximum string length in UTF-16 units (`FriendlyByteBuf.readUtf()`).
pub const DEFAULT_MAX_STRING: usize = 32767;

// ---------------------------------------------------------------------------------------------
// Variable-length integers
// ---------------------------------------------------------------------------------------------

/// A variable-length `i32`: 7 bits per byte, least significant group first, at most 5 bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, PartialOrd, Ord)]
pub struct VarInt(pub i32);

impl VarInt {
    /// Maximum encoded size in bytes.
    pub const MAX_SIZE: usize = 5;

    /// Encoded size of `value` in bytes.
    #[allow(clippy::cast_sign_loss)] // two's complement reinterpretation is the encoding
    pub const fn size(value: i32) -> usize {
        let mut v = value as u32;
        let mut n = 1;
        while v >= 0x80 {
            v >>= 7;
            n += 1;
        }
        n
    }
}

impl Encode for VarInt {
    #[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        let mut v = self.0 as u32;
        loop {
            if v < 0x80 {
                out.push(v as u8);
                return Ok(());
            }
            out.push((v as u8 & 0x7F) | 0x80);
            v >>= 7;
        }
    }
}

impl Decode for VarInt {
    #[allow(clippy::cast_possible_wrap)]
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let mut value = 0u32;
        for i in 0..Self::MAX_SIZE {
            let byte = u8::decode(input)?;
            value |= u32::from(byte & 0x7F) << (7 * i);
            if byte & 0x80 == 0 {
                return Ok(Self(value as i32));
            }
        }
        Err(DecodeError::VarIntTooLong)
    }
}

impl From<i32> for VarInt {
    fn from(v: i32) -> Self {
        Self(v)
    }
}

/// Reads a `VarInt` from the front of a byte slice without a cursor. Returns the value and the
/// number of bytes used, `Ok(None)` if more bytes are needed.
pub fn peek_varint(bytes: &[u8]) -> Result<Option<(i32, usize)>, DecodeError> {
    let mut cursor = bytes;
    match VarInt::decode(&mut cursor) {
        Ok(v) => Ok(Some((v.0, bytes.len() - cursor.len()))),
        Err(DecodeError::UnexpectedEof) => Ok(None),
        Err(e) => Err(e),
    }
}

/// A variable-length `i64`, at most 10 bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct VarLong(pub i64);

impl Encode for VarLong {
    #[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        let mut v = self.0 as u64;
        loop {
            if v < 0x80 {
                out.push(v as u8);
                return Ok(());
            }
            out.push((v as u8 & 0x7F) | 0x80);
            v >>= 7;
        }
    }
}

impl Decode for VarLong {
    #[allow(clippy::cast_possible_wrap)]
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let mut value = 0u64;
        for i in 0..10 {
            let byte = u8::decode(input)?;
            value |= u64::from(byte & 0x7F) << (7 * i);
            if byte & 0x80 == 0 {
                return Ok(Self(value as i64));
            }
        }
        Err(DecodeError::VarIntTooLong)
    }
}

// ---------------------------------------------------------------------------------------------
// Strings
// ---------------------------------------------------------------------------------------------

/// Writes a string with a maximum length of `max` UTF-16 units.
pub fn write_string(text: &str, max: usize, out: &mut Vec<u8>) -> Result<(), EncodeError> {
    let units = text.encode_utf16().count();
    if units > max {
        return Err(EncodeError::StringTooLong { len: units, max });
    }
    let len = i32::try_from(text.len()).map_err(|_| EncodeError::CollectionTooLarge(text.len()))?;
    VarInt(len).encode(out)?;
    out.extend_from_slice(text.as_bytes());
    Ok(())
}

/// Reads a string with a maximum length of `max` UTF-16 units. Like vanilla, the byte length
/// is first checked against `max * 3`.
pub fn read_string(input: &mut &[u8], max: usize) -> Result<String, DecodeError> {
    let len = VarInt::decode(input)?.0;
    let len = usize::try_from(len).map_err(|_| DecodeError::InvalidLength(len.into()))?;
    if len > max.saturating_mul(3) {
        return Err(DecodeError::StringTooLong(max));
    }
    let bytes = take(input, len)?;
    let text = std::str::from_utf8(bytes).map_err(|_| DecodeError::InvalidUtf8)?;
    if text.encode_utf16().count() > max {
        return Err(DecodeError::StringTooLong(max));
    }
    Ok(text.to_owned())
}

/// A string limited to `MAX` UTF-16 units on the wire (e.g. player names: 16).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct BoundedString<const MAX: usize>(pub String);

impl<const MAX: usize> Encode for BoundedString<MAX> {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        write_string(&self.0, MAX, out)
    }
}

impl<const MAX: usize> Decode for BoundedString<MAX> {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        read_string(input, MAX).map(Self)
    }
}

impl<const MAX: usize> From<&str> for BoundedString<MAX> {
    fn from(s: &str) -> Self {
        Self(s.to_owned())
    }
}

// ---------------------------------------------------------------------------------------------
// Byte arrays
// ---------------------------------------------------------------------------------------------

/// A VarInt-length-prefixed byte array (`FriendlyByteBuf.writeByteArray`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ByteArray(pub Vec<u8>);

impl Encode for ByteArray {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        let len = i32::try_from(self.0.len())
            .map_err(|_| EncodeError::CollectionTooLarge(self.0.len()))?;
        VarInt(len).encode(out)?;
        out.extend_from_slice(&self.0);
        Ok(())
    }
}

impl Decode for ByteArray {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let len = read_length(input)?;
        Ok(Self(take(input, len)?.to_vec()))
    }
}

/// All remaining bytes of the packet, without a length prefix (custom payload data).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RawBytes(pub Vec<u8>);

impl Encode for RawBytes {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        out.extend_from_slice(&self.0);
        Ok(())
    }
}

impl Decode for RawBytes {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let all = input.to_vec();
        *input = &[];
        Ok(Self(all))
    }
}

// ---------------------------------------------------------------------------------------------
// Bit sets
// ---------------------------------------------------------------------------------------------

/// A growable bit set encoded as a `VarInt` byte count followed by the bytes of Java's
/// `BitSet.toByteArray()` (little-endian, trailing zero bytes trimmed). Used by light data.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BitSet {
    bytes: Vec<u8>,
}

impl BitSet {
    /// An empty bit set.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets bit `index`.
    pub fn set(&mut self, index: usize) {
        let byte = index / 8;
        if self.bytes.len() <= byte {
            self.bytes.resize(byte + 1, 0);
        }
        self.bytes[byte] |= 1 << (index % 8);
    }

    /// Whether bit `index` is set.
    pub fn get(&self, index: usize) -> bool {
        self.bytes
            .get(index / 8)
            .is_some_and(|b| b & (1 << (index % 8)) != 0)
    }

    /// Whether no bit is set.
    pub fn is_empty(&self) -> bool {
        self.bytes.iter().all(|&b| b == 0)
    }

    fn trimmed(&self) -> &[u8] {
        let len = self
            .bytes
            .iter()
            .rposition(|&b| b != 0)
            .map_or(0, |i| i + 1);
        &self.bytes[..len]
    }
}

impl Encode for BitSet {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        ByteArray(self.trimmed().to_vec()).encode(out)
    }
}

impl Decode for BitSet {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        Ok(Self {
            bytes: ByteArray::decode(input)?.0,
        })
    }
}

/// A bit set of exactly `BITS` bits encoded in `ceil(BITS / 8)` bytes without a length prefix
/// (`FriendlyByteBuf.writeFixedBitSet`), e.g. player info update actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FixedBitSet<const BYTES: usize>(pub [u8; BYTES]);

impl<const BYTES: usize> Default for FixedBitSet<BYTES> {
    fn default() -> Self {
        Self([0; BYTES])
    }
}

impl<const BYTES: usize> FixedBitSet<BYTES> {
    /// Sets bit `index`.
    pub fn set(&mut self, index: usize) {
        self.0[index / 8] |= 1 << (index % 8);
    }

    /// Whether bit `index` is set.
    pub fn get(&self, index: usize) -> bool {
        self.0[index / 8] & (1 << (index % 8)) != 0
    }
}

impl<const BYTES: usize> Encode for FixedBitSet<BYTES> {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        out.extend_from_slice(&self.0);
        Ok(())
    }
}

impl<const BYTES: usize> Decode for FixedBitSet<BYTES> {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let mut bytes = [0u8; BYTES];
        bytes.copy_from_slice(take(input, BYTES)?);
        Ok(Self(bytes))
    }
}

// ---------------------------------------------------------------------------------------------
// Domain value types
// ---------------------------------------------------------------------------------------------

impl Encode for Uuid {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        out.extend_from_slice(self.as_bytes());
        Ok(())
    }
}

impl Decode for Uuid {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let mut bytes = [0u8; 16];
        bytes.copy_from_slice(take(input, 16)?);
        Ok(Self::from_bytes(bytes))
    }
}

impl Encode for Identifier {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        self.as_str().encode(out)
    }
}

impl Decode for Identifier {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        Ok(Self::parse(&String::decode(input)?)?)
    }
}

/// Block positions are a single packed `i64` (see [`BlockPos::pack`]).
impl Encode for BlockPos {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        self.pack().encode(out)
    }
}

impl Decode for BlockPos {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        Ok(Self::unpack(i64::decode(input)?))
    }
}

/// `ByteBufCodecs.GAME_PROFILE`: UUID, name (16), properties (at most 16).
impl Encode for GameProfile {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        self.id.encode(out)?;
        write_string(&self.name, 16, out)?;
        if self.properties.len() > 16 {
            return Err(EncodeError::CollectionTooLarge(self.properties.len()));
        }
        VarInt(i32::try_from(self.properties.len()).unwrap_or(16)).encode(out)?;
        for property in &self.properties {
            write_string(&property.name, 64, out)?;
            write_string(&property.value, DEFAULT_MAX_STRING, out)?;
            property
                .signature
                .as_ref()
                .map(|s| BoundedString::<1024>(s.clone()))
                .encode(out)?;
        }
        Ok(())
    }
}

impl Decode for GameProfile {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let id = Uuid::decode(input)?;
        let name = read_string(input, 16)?;
        let count = read_length(input)?;
        if count > 16 {
            return Err(DecodeError::InvalidLength(
                i64::try_from(count).unwrap_or(i64::MAX),
            ));
        }
        let mut properties = Vec::with_capacity(count);
        for _ in 0..count {
            properties.push(ProfileProperty {
                name: read_string(input, 64)?,
                value: read_string(input, DEFAULT_MAX_STRING)?,
                signature: Option::<BoundedString<1024>>::decode(input)?.map(|s| s.0),
            });
        }
        Ok(Self {
            id,
            name,
            properties,
        })
    }
}

/// Network NBT (no root name). `None` is encoded as a single `TAG_End` byte.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Nbt(pub Option<Tag>);

impl Encode for Nbt {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        match &self.0 {
            Some(tag) => plank_nbt::write_network(tag, out)?,
            None => out.push(0),
        }
        Ok(())
    }
}

impl Decode for Nbt {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let (tag, used) = plank_nbt::from_network_bytes(input)?;
        *input = &input[used..];
        Ok(Self(tag))
    }
}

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
    fn varint_reference_values() {
        // Reference values from the protocol documentation.
        let cases: &[(i32, &[u8])] = &[
            (0, &[0x00]),
            (1, &[0x01]),
            (127, &[0x7f]),
            (128, &[0x80, 0x01]),
            (255, &[0xff, 0x01]),
            (25565, &[0xdd, 0xc7, 0x01]),
            (2_097_151, &[0xff, 0xff, 0x7f]),
            (i32::MAX, &[0xff, 0xff, 0xff, 0xff, 0x07]),
            (-1, &[0xff, 0xff, 0xff, 0xff, 0x0f]),
            (i32::MIN, &[0x80, 0x80, 0x80, 0x80, 0x08]),
        ];
        for &(value, bytes) in cases {
            assert_eq!(enc(&VarInt(value)), bytes, "encoding {value}");
            assert_eq!(decode_exact::<VarInt>(bytes).unwrap().0, value);
            assert_eq!(VarInt::size(value), bytes.len());
        }
    }

    #[test]
    fn varint_too_long() {
        assert_eq!(
            decode_exact::<VarInt>(&[0x80, 0x80, 0x80, 0x80, 0x80, 0x01]),
            Err(DecodeError::VarIntTooLong)
        );
    }

    #[test]
    fn varlong_reference_values() {
        assert_eq!(
            enc(&VarLong(i64::MAX)),
            [0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x7f]
        );
        assert_eq!(
            enc(&VarLong(-1)),
            [0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01]
        );
    }

    #[test]
    fn string_limits_count_utf16_units() {
        // "😀" is 2 UTF-16 units and 4 UTF-8 bytes.
        assert!(write_string("😀", 1, &mut Vec::new()).is_err());
        assert!(write_string("😀", 2, &mut Vec::new()).is_ok());
        let bytes = enc(&BoundedString::<16>("Notch".into()));
        assert_eq!(bytes, [5, b'N', b'o', b't', b'c', b'h']);
        assert!(decode_exact::<BoundedString<4>>(&bytes).is_err());
    }

    #[test]
    fn bitset_matches_java_to_byte_array() {
        let mut bits = BitSet::new();
        bits.set(0);
        bits.set(9);
        assert_eq!(enc(&bits), [2, 0b0000_0001, 0b0000_0010]);
        assert_eq!(enc(&BitSet::new()), [0]);
    }

    #[test]
    fn uuid_is_two_big_endian_longs() {
        let id = Uuid::from_u128(0x0011_2233_4455_6677_8899_aabb_ccdd_eeff);
        assert_eq!(enc(&id), id.as_bytes());
    }

    #[test]
    fn game_profile_roundtrip() {
        let profile = GameProfile {
            id: Uuid::from_u128(42),
            name: "Steve".into(),
            properties: vec![ProfileProperty {
                name: "textures".into(),
                value: "abc".into(),
                signature: Some("sig".into()),
            }],
        };
        assert_eq!(
            decode_exact::<GameProfile>(&enc(&profile)).unwrap(),
            profile
        );
    }

    proptest! {
        #[test]
        fn varint_roundtrip(v in any::<i32>()) {
            let bytes = enc(&VarInt(v));
            prop_assert_eq!(bytes.len(), VarInt::size(v));
            prop_assert_eq!(decode_exact::<VarInt>(&bytes).unwrap().0, v);
        }

        #[test]
        fn varlong_roundtrip(v in any::<i64>()) {
            prop_assert_eq!(decode_exact::<VarLong>(&enc(&VarLong(v))).unwrap().0, v);
        }

        #[test]
        fn string_roundtrip(s in "\\PC{0,64}") {
            prop_assert_eq!(decode_exact::<String>(&enc(&s)).unwrap(), s);
        }
    }
}
