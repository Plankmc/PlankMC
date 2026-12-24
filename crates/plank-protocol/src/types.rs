//! Protocol data types and their wire codecs.

use std::cell::Cell;
use std::sync::OnceLock;

use bytes::Bytes;
use plank_data::game_version::GameVersion;
use plank_nbt::Tag;
use plank_types::{BlockPos, GameProfile, Identifier, ProfileProperty, SectionPos, Vec3};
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

/// A VarInt-length-prefixed byte array of at most `MAX` bytes
/// (`FriendlyByteBuf.readByteArray(maxSize)`), e.g. public keys and key signatures.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BoundedByteArray<const MAX: usize>(pub Vec<u8>);

impl<const MAX: usize> Encode for BoundedByteArray<MAX> {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        if self.0.len() > MAX {
            return Err(EncodeError::CollectionTooLarge(self.0.len()));
        }
        ByteArray(self.0.clone()).encode(out)
    }
}

impl<const MAX: usize> Decode for BoundedByteArray<MAX> {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let len = read_length(input)?;
        if len > MAX {
            return Err(DecodeError::InvalidLength(
                i64::try_from(len).unwrap_or(i64::MAX),
            ));
        }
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

/// All remaining bytes of the packet, without a length prefix, limited to `MAX` bytes.
///
/// This is the bounded form of [`RawBytes`] for fields such as the login custom-query payload,
/// where a peer could otherwise send an arbitrarily large body inside one frame.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BoundedRawBytes<const MAX: usize>(pub Vec<u8>);

impl<const MAX: usize> Encode for BoundedRawBytes<MAX> {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        if self.0.len() > MAX {
            return Err(EncodeError::CollectionTooLarge(self.0.len()));
        }
        out.extend_from_slice(&self.0);
        Ok(())
    }
}

impl<const MAX: usize> Decode for BoundedRawBytes<MAX> {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        if input.len() > MAX {
            return Err(DecodeError::InvalidLength(
                i64::try_from(input.len()).unwrap_or(i64::MAX),
            ));
        }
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

/// `Vec3.STREAM_CODEC`: three `f64`.
impl Encode for Vec3 {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        self.x.encode(out)?;
        self.y.encode(out)?;
        self.z.encode(out)
    }
}

impl Decode for Vec3 {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        Ok(Self::new(
            f64::decode(input)?,
            f64::decode(input)?,
            f64::decode(input)?,
        ))
    }
}

/// A low-precision vector (`LpVec3`, `Vec3.LP_STREAM_CODEC`), used for entity velocities.
///
/// A vector whose largest component is below about 3.05e-5 is a single zero byte. Otherwise the
/// components are divided by `scale = ceil(max |component|)` and quantized to 15 bits each,
/// packed with the scale into 6 bytes (2 low bytes, then a big-endian `u32`); scales above 3 add
/// a `VarInt` with the high scale bits.
///
/// Decoding then encoding reproduces the same bytes except in degenerate cases where quantization
/// lowers the largest component by a whole scale step (e.g. components just above the zero
/// threshold).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct LpVec3(pub Vec3);

impl LpVec3 {
    /// The zero vector (one `0x00` byte on the wire).
    pub const ZERO: Self = Self(Vec3::ZERO);

    /// Largest absolute component value that can be encoded.
    pub const ABS_MAX_VALUE: f64 = 1.717_986_918_3E10;
    /// Below this largest absolute component the vector is written as zero.
    pub const ABS_MIN_VALUE: f64 = 3.051_944_088_384_301E-5;
    const MAX_QUANTIZED: f64 = 32766.0;

    fn sanitize(value: f64) -> f64 {
        if value.is_nan() {
            0.0
        } else {
            value.clamp(-Self::ABS_MAX_VALUE, Self::ABS_MAX_VALUE)
        }
    }

    /// `Math.round((value * 0.5 + 0.5) * 32766.0)`.
    // The value is clamped to [0, 32767] before the cast.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn pack(value: f64) -> u64 {
        ((value * 0.5 + 0.5) * Self::MAX_QUANTIZED + 0.5)
            .floor()
            .clamp(0.0, 32767.0) as u64
    }

    #[allow(clippy::cast_precision_loss)] // at most 15 bits
    fn unpack(value: u64) -> f64 {
        ((value & 32767) as f64).min(Self::MAX_QUANTIZED) * 2.0 / Self::MAX_QUANTIZED - 1.0
    }
}

impl Encode for LpVec3 {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )]
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        let clean_x = Self::sanitize(self.0.x);
        let clean_y = Self::sanitize(self.0.y);
        let clean_z = Self::sanitize(self.0.z);
        let largest_component = clean_x.abs().max(clean_y.abs()).max(clean_z.abs());
        if largest_component < Self::ABS_MIN_VALUE {
            out.push(0);
            return Ok(());
        }
        // The scale is the ceiling of the largest component; it is at most
        // ABS_MAX_VALUE, so the conversion cannot overflow.
        let whole_scale = largest_component.ceil() as u64;
        let split_scale = whole_scale & 3 != whole_scale;
        let low_bits = if split_scale {
            whole_scale & 3 | 4
        } else {
            whole_scale
        };
        let scale_factor = whole_scale as f64;
        let packed = low_bits
            | Self::pack(clean_x / scale_factor) << 3
            | Self::pack(clean_y / scale_factor) << 18
            | Self::pack(clean_z / scale_factor) << 33;
        // Wire order: the low byte, the second byte, then the remaining
        // bytes from most to least significant.
        let wire_bytes = packed.to_be_bytes();
        out.push(wire_bytes[7]);
        out.push(wire_bytes[6]);
        out.extend_from_slice(&wire_bytes[2..6]);
        if split_scale {
            VarInt((whole_scale >> 2) as i32).encode(out)?;
        }
        Ok(())
    }
}

impl Decode for LpVec3 {
    #[allow(clippy::cast_precision_loss)]
    fn decode(bytes: &mut &[u8]) -> Result<Self, DecodeError> {
        // Wire order: the low byte, the next byte, then the upper word.
        let first_byte = u8::decode(bytes)?;
        if first_byte == 0 {
            return Ok(Self::ZERO);
        }
        let second_byte = u8::decode(bytes)?;
        let upper_word = u32::decode(bytes)?;
        let packed_components =
            u64::from(upper_word) << 16 | u64::from(second_byte) << 8 | u64::from(first_byte);
        let extra_scale_bits = if first_byte & 4 != 0 {
            u64::from(VarInt::decode(bytes)?.0.cast_unsigned()) << 2
        } else {
            0
        };
        let whole_scale = (u64::from(first_byte & 3) | extra_scale_bits) as f64;
        let scaled_x = Self::unpack(packed_components >> 3) * whole_scale;
        let scaled_y = Self::unpack(packed_components >> 18) * whole_scale;
        let scaled_z = Self::unpack(packed_components >> 33) * whole_scale;
        Ok(Self(Vec3::new(scaled_x, scaled_y, scaled_z)))
    }
}

/// Writes the name and properties of a profile (`GAME_PROFILE` without the UUID, as in the
/// `ADD_PLAYER` action of player info updates).
pub(crate) fn write_profile_name_and_properties(
    profile: &GameProfile,
    out: &mut Vec<u8>,
) -> Result<(), EncodeError> {
    write_string(&profile.name, 16, out)?;
    if profile.properties.len() > 16 {
        return Err(EncodeError::CollectionTooLarge(profile.properties.len()));
    }
    VarInt(i32::try_from(profile.properties.len()).unwrap_or(16)).encode(out)?;
    for property in &profile.properties {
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

/// Reads the name and properties of the profile with UUID `id` (the inverse of
/// [`write_profile_name_and_properties`]).
pub(crate) fn read_profile_name_and_properties(
    id: Uuid,
    input: &mut &[u8],
) -> Result<GameProfile, DecodeError> {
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
    Ok(GameProfile {
        id,
        name,
        properties,
    })
}

/// `ByteBufCodecs.GAME_PROFILE`: UUID, name (16), properties (at most 16).
impl Encode for GameProfile {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        self.id.encode(out)?;
        write_profile_name_and_properties(self, out)
    }
}

impl Decode for GameProfile {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let id = Uuid::decode(input)?;
        read_profile_name_and_properties(id, input)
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

// ---------------------------------------------------------------------------------------------
// Sections, directions and block hit results
// ---------------------------------------------------------------------------------------------

/// Packs a section position into one `i64` (`SectionPos.asLong`): X in the top 22 bits, Z in
/// the next 22 and Y in the low 20, each two's complement.
#[allow(clippy::cast_lossless)] // `i64::from` is not const
pub const fn pack_section_pos(pos: SectionPos) -> i64 {
    ((pos.x as i64 & 0x3F_FFFF) << 42)
        | ((pos.z as i64 & 0x3F_FFFF) << 20)
        | (pos.y as i64 & 0xF_FFFF)
}

/// Unpacks a section position packed by [`pack_section_pos`] (sign-extending each field).
#[allow(clippy::cast_possible_truncation)] // every field fits in 22 bits after the shifts
pub const fn unpack_section_pos(packed: i64) -> SectionPos {
    SectionPos::new(
        (packed >> 42) as i32,
        ((packed << 44) >> 44) as i32,
        ((packed << 22) >> 42) as i32,
    )
}

/// `SectionPos.STREAM_CODEC`: the packed `i64` of [`pack_section_pos`].
impl Encode for SectionPos {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        pack_section_pos(*self).encode(out)
    }
}

impl Decode for SectionPos {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        Ok(unpack_section_pos(i64::decode(input)?))
    }
}

/// `Direction` 3D data values, the form block faces take on the wire.
pub mod direction {
    /// -Y.
    pub const DOWN: u8 = 0;
    /// +Y.
    pub const UP: u8 = 1;
    /// -Z.
    pub const NORTH: u8 = 2;
    /// +Z.
    pub const SOUTH: u8 = 3;
    /// -X.
    pub const WEST: u8 = 4;
    /// +X.
    pub const EAST: u8 = 5;

    /// `Direction.from3DDataValue`: any integer maps to a face as `|value % 6|`.
    #[allow(clippy::cast_possible_truncation)] // the remainder is below 6
    pub const fn from_3d_data_value(value: i32) -> u8 {
        (value % 6).unsigned_abs() as u8
    }
}

/// Where a player's crosshair hit a block (`BlockHitResult.STREAM_CODEC`): the block, the face
/// (a `VarInt` 3D data value), the hit point relative to the block's minimum corner as three
/// `f32`, whether the eye is inside the block and whether the ray hit the world border.
///
/// Decoding maps any face value like vanilla (see [`direction::from_3d_data_value`]); encoding
/// rejects faces above 5.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BlockHitResult {
    /// The block that was hit.
    pub pos: BlockPos,
    /// The face that was hit (see [`direction`]).
    pub face: u8,
    /// Hit point relative to `pos`, usually within 0..=1 on each axis.
    pub cursor: [f32; 3],
    /// The player's eye is inside the block.
    pub inside: bool,
    /// The ray stopped at the world border.
    pub world_border_hit: bool,
}

impl BlockHitResult {
    /// The absolute hit location (`pos + cursor`), as vanilla rebuilds it.
    pub fn location(&self) -> Vec3 {
        Vec3::new(
            f64::from(self.pos.x) + f64::from(self.cursor[0]),
            f64::from(self.pos.y) + f64::from(self.cursor[1]),
            f64::from(self.pos.z) + f64::from(self.cursor[2]),
        )
    }
}

impl Encode for BlockHitResult {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        if self.face > direction::EAST {
            return Err(EncodeError::InvalidValue("block face above 5"));
        }
        self.pos.encode(out)?;
        VarInt(i32::from(self.face)).encode(out)?;
        for value in self.cursor {
            value.encode(out)?;
        }
        self.inside.encode(out)?;
        self.world_border_hit.encode(out)
    }
}

impl Decode for BlockHitResult {
    fn decode(bytes: &mut &[u8]) -> Result<Self, DecodeError> {
        // Wire order: block, face value, the three hit-point components, then the flags.
        let hit_block = BlockPos::decode(bytes)?;
        let struck_face = direction::from_3d_data_value(VarInt::decode(bytes)?.0);
        let mut cursor = [0.0f32; 3];
        for component in &mut cursor {
            *component = f32::decode(bytes)?;
        }
        let eye_inside_block = bool::decode(bytes)?;
        let stopped_at_border = bool::decode(bytes)?;
        Ok(Self {
            pos: hit_block,
            face: struck_face,
            cursor,
            inside: eye_inside_block,
            world_border_hit: stopped_at_border,
        })
    }
}

// ---------------------------------------------------------------------------------------------
// Holder sets
// ---------------------------------------------------------------------------------------------

/// A set of registry entries (`ByteBufCodecs.holderSet`): either a named tag, written as
/// `VarInt 0` and the tag identifier (without `#`), or a direct list, written as `VarInt n + 1`
/// and `n` registry ids. Ingredients and recipe slot displays use it for items.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum HolderSet {
    /// A tag of the registry, e.g. `minecraft:planks`.
    Named(Identifier),
    /// Registry ids, in order.
    Direct(Vec<i32>),
}

impl Encode for HolderSet {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        match self {
            Self::Named(tag) => {
                VarInt(0).encode(out)?;
                tag.encode(out)
            }
            Self::Direct(ids) => {
                let count = i32::try_from(ids.len())
                    .ok()
                    .and_then(|n| n.checked_add(1))
                    .ok_or(EncodeError::CollectionTooLarge(ids.len()))?;
                VarInt(count).encode(out)?;
                ids.iter().try_for_each(|id| VarInt(*id).encode(out))
            }
        }
    }
}

impl Decode for HolderSet {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let raw = VarInt::decode(input)?.0;
        if raw == 0 {
            return Ok(Self::Named(Identifier::decode(input)?));
        }
        let count = usize::try_from(i64::from(raw) - 1)
            .ok()
            .filter(|&n| n <= input.len())
            .ok_or(DecodeError::InvalidLength(i64::from(raw) - 1))?;
        let mut ids = Vec::with_capacity(count);
        for _ in 0..count {
            ids.push(VarInt::decode(input)?.0);
        }
        Ok(Self::Direct(ids))
    }
}

// ---------------------------------------------------------------------------------------------
// Item stacks (pre-encoded: plank-items owns the component codecs, design D5)
// ---------------------------------------------------------------------------------------------

/// Measures one data component value in its wire form: given the component type id
/// (`minecraft:data_component_type` registry id) and the bytes that start with the value,
/// returns the value's length in bytes, or `None` when it cannot be read.
///
/// Values of the regular (not length-prefixed) patch codec carry no length, so only code that
/// knows every component's stream codec can delimit them. That code lives in `plank-items`,
/// which this crate cannot depend on: tools that decode clientbound stacks (the test kit, the
/// world lab) install a measuring function once per process with
/// [`install_component_value_length`], or pass one to the `read_with` constructors.
pub type ComponentValueLength = fn(component_type: i32, value: &[u8]) -> Option<usize>;

static COMPONENT_VALUE_LENGTH: OnceLock<ComponentValueLength> = OnceLock::new();

/// Installs the process-wide [`ComponentValueLength`] used by the [`Decode`] impls of
/// [`EncodedStack`] and [`EncodedStackTemplate`]. Returns `false` (and keeps the first one) if
/// a function was already installed.
pub fn install_component_value_length(measure: ComponentValueLength) -> bool {
    COMPONENT_VALUE_LENGTH.set(measure).is_ok()
}

/// The installed [`ComponentValueLength`], if any.
pub fn component_value_length() -> Option<ComponentValueLength> {
    COMPONENT_VALUE_LENGTH.get().copied()
}

/// One encoded stack form that carries item and component registry ids.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StackForm {
    /// `ItemStack.OPTIONAL_STREAM_CODEC` ([`EncodedStack`]).
    Optional,
    /// `ItemStackTemplate.STREAM_CODEC` ([`EncodedStackTemplate`]).
    Template,
    /// `ItemCost.STREAM_CODEC` ([`EncodedItemCost`]).
    ItemCost,
    /// `ItemStack.OPTIONAL_UNTRUSTED_STREAM_CODEC` ([`DelimitedStack`]).
    Delimited,
}

/// Translates one encoded stack from `from`'s registry ids to `to`'s, returning the rewritten
/// bytes. `plank-items` implements it (it owns the component codecs) and the crate that owns
/// the running process installs it with [`install_stack_translate`].
pub type StackTranslate = fn(
    form: StackForm,
    stack: &[u8],
    from: GameVersion,
    to: GameVersion,
) -> Result<Vec<u8>, String>;

static STACK_TRANSLATE: OnceLock<StackTranslate> = OnceLock::new();

/// Installs the process-wide [`StackTranslate`]. Returns `false` (and keeps the first one) if
/// a translator was already installed.
pub fn install_stack_translate(translate: StackTranslate) -> bool {
    STACK_TRANSLATE.set(translate).is_ok()
}

/// The installed [`StackTranslate`], if any.
pub fn stack_translate() -> Option<StackTranslate> {
    STACK_TRANSLATE.get().copied()
}

thread_local! {
    /// The version whose wire bytes are being decoded when reading a stack inside a packet
    /// (set by the version adapter around a session-to-canonical decode).
    static STACK_DECODE_VERSION: Cell<Option<GameVersion>> = const { Cell::new(None) };
    /// The version whose wire bytes are being encoded inside a translated packet (set by the
    /// version adapter around the re-encode of a translated payload).
    static PACKET_ENCODE_VERSION: Cell<Option<GameVersion>> = const { Cell::new(None) };
}

/// The version whose stack bytes are currently being decoded, if it is not the canonical one.
pub fn stack_decode_version() -> Option<GameVersion> {
    STACK_DECODE_VERSION.with(Cell::get)
}

/// Runs `f` with [`stack_decode_version`] set to `version`.
pub fn with_stack_decode_version<T>(version: Option<GameVersion>, f: impl FnOnce() -> T) -> T {
    struct Restore(Option<GameVersion>);
    impl Drop for Restore {
        fn drop(&mut self) {
            STACK_DECODE_VERSION.with(|slot| slot.set(self.0));
        }
    }
    let _restore = Restore(STACK_DECODE_VERSION.with(|slot| slot.replace(version)));
    f()
}

/// The version whose wire bytes are being encoded, if a translated payload is being written.
pub fn packet_encode_version() -> Option<GameVersion> {
    PACKET_ENCODE_VERSION.with(Cell::get)
}

/// Runs `f` with [`packet_encode_version`] set to `version`: the context a translated payload
/// is encoded in (the adapter sets it; tests use it to encode one version's wire form).
pub fn with_packet_encode_version<T>(version: Option<GameVersion>, f: impl FnOnce() -> T) -> T {
    struct Restore(Option<GameVersion>);
    impl Drop for Restore {
        fn drop(&mut self) {
            PACKET_ENCODE_VERSION.with(|slot| slot.set(self.0));
        }
    }
    let _restore = Restore(PACKET_ENCODE_VERSION.with(|slot| slot.replace(version)));
    f()
}

/// Skips a regular component patch (`DataComponentPatch.STREAM_CODEC`): `VarInt` added count,
/// `VarInt` removed count, the added `(type, value)` pairs, then the removed types.
fn skip_patch(input: &mut &[u8], measure: Option<ComponentValueLength>) -> Result<(), DecodeError> {
    let added = read_length(input)?;
    let removed = read_length(input)?;
    for _ in 0..added {
        let component_type = VarInt::decode(input)?.0;
        let Some(measure) = measure else {
            return Err(DecodeError::InvalidValue {
                what: "stack component (no component reader installed)",
                value: component_type.into(),
            });
        };
        let measure_type = match stack_decode_version() {
            Some(from) => plank_data::translation::map_id(
                "minecraft:data_component_type",
                component_type,
                from,
                plank_data::translation::canonical_version(),
            )
            .ok_or(DecodeError::InvalidValue {
                what: "stack component type",
                value: component_type.into(),
            })?,
            None => component_type,
        };
        let len = measure(measure_type, input).ok_or(DecodeError::InvalidValue {
            what: "stack component value",
            value: component_type.into(),
        })?;
        take(input, len)?;
    }
    for _ in 0..removed {
        VarInt::decode(input)?;
    }
    Ok(())
}

/// The bytes consumed from `start` to `rest`.
fn consumed(start: &[u8], rest: &[u8]) -> Bytes {
    Bytes::copy_from_slice(&start[..start.len() - rest.len()])
}

/// Peeks the leading `VarInt`s of `bytes`.
fn peek_varints<const N: usize>(mut bytes: &[u8]) -> Option<[i32; N]> {
    let mut values = [0; N];
    for value in &mut values {
        *value = VarInt::decode(&mut bytes).ok()?.0;
    }
    Some(values)
}

/// An optional item stack already in its wire form (`ItemStack.OPTIONAL_STREAM_CODEC`):
/// `VarInt count`, and for a count above zero `VarInt item` and the component patch. The empty
/// stack is the single byte `0`.
///
/// `plank-items` produces these bytes (D5); this crate only copies them. Decoding needs a
/// [`ComponentValueLength`] when the patch adds components; a stack with an empty patch or
/// only removals decodes without one. A count of zero or less decodes as [`Self::EMPTY`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct EncodedStack(Bytes);

impl EncodedStack {
    /// The empty stack.
    pub const EMPTY: Self = Self(Bytes::from_static(&[0]));

    /// Wraps bytes that are already a valid optional stack (from `plank-items`). They are not
    /// checked: invalid bytes would make the whole packet invalid for the client.
    pub fn from_wire(bytes: impl Into<Bytes>) -> Self {
        Self(bytes.into())
    }

    /// A stack of `count` × `item` with an empty patch (the empty stack when `count <= 0`).
    pub fn bare(item: i32, count: i32) -> Self {
        if count <= 0 {
            return Self::EMPTY;
        }
        let mut out = Vec::with_capacity(8);
        for value in [count, item, 0, 0] {
            write_varint(value, &mut out);
        }
        Self(out.into())
    }

    /// Whether this is the empty stack.
    pub fn is_empty(&self) -> bool {
        peek_varints::<1>(&self.0).is_none_or(|[count]| count <= 0)
    }

    /// The item registry id and the count, `None` for the empty stack.
    pub fn item_and_count(&self) -> Option<(i32, i32)> {
        match peek_varints::<2>(&self.0) {
            Some([count, item]) if count > 0 => Some((item, count)),
            _ => None,
        }
    }

    /// The wire bytes.
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// The wire bytes, shared.
    pub fn into_bytes(self) -> Bytes {
        self.0
    }

    /// Reads one optional stack, delimiting component values with `measure`.
    pub fn read_with(
        input: &mut &[u8],
        measure: Option<ComponentValueLength>,
    ) -> Result<Self, DecodeError> {
        let start = *input;
        if VarInt::decode(input)?.0 <= 0 {
            return Ok(Self::EMPTY);
        }
        VarInt::decode(input)?;
        skip_patch(input, measure)?;
        Ok(Self(consumed(start, input)))
    }
}

impl Default for EncodedStack {
    fn default() -> Self {
        Self::EMPTY
    }
}

impl Encode for EncodedStack {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        if self.0.is_empty() {
            return Err(EncodeError::InvalidValue("encoded stack without bytes"));
        }
        out.extend_from_slice(&self.0);
        Ok(())
    }
}

impl Decode for EncodedStack {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        Self::read_with(input, component_value_length())
    }
}

/// A non-empty stack template already in its wire form (`ItemStackTemplate.STREAM_CODEC`, used
/// by the `item_stack` recipe slot display): `VarInt item`, `VarInt count`, component patch.
/// Note the order: the item comes first, unlike [`EncodedStack`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct EncodedStackTemplate(Bytes);

impl EncodedStackTemplate {
    /// Wraps bytes that are already a valid template (from `plank-items`), unchecked.
    pub fn from_wire(bytes: impl Into<Bytes>) -> Self {
        Self(bytes.into())
    }

    /// A template of `count` × `item` with an empty patch.
    pub fn bare(item: i32, count: i32) -> Self {
        let mut out = Vec::with_capacity(8);
        for value in [item, count, 0, 0] {
            write_varint(value, &mut out);
        }
        Self(out.into())
    }

    /// The item registry id and the count.
    pub fn item_and_count(&self) -> Option<(i32, i32)> {
        peek_varints::<2>(&self.0).map(|[item, count]| (item, count))
    }

    /// The wire bytes.
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// Reads one template, delimiting component values with `measure`.
    pub fn read_with(
        input: &mut &[u8],
        measure: Option<ComponentValueLength>,
    ) -> Result<Self, DecodeError> {
        let start = *input;
        VarInt::decode(input)?;
        VarInt::decode(input)?;
        skip_patch(input, measure)?;
        Ok(Self(consumed(start, input)))
    }
}

impl Encode for EncodedStackTemplate {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        if self.0.len() < 4 {
            return Err(EncodeError::InvalidValue(
                "encoded stack template too short",
            ));
        }
        out.extend_from_slice(&self.0);
        Ok(())
    }
}

impl Decode for EncodedStackTemplate {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        Self::read_with(input, component_value_length())
    }
}

fn write_varint(value: i32, out: &mut Vec<u8>) {
    // Writing a VarInt into a Vec cannot fail.
    let _ = VarInt(value).encode(out);
}

/// An `ItemCost` already in its wire form (`ItemCost.STREAM_CODEC`): `VarInt item`,
/// `VarInt count`, then the `DataComponentExactPredicate` as a list of typed components (each
/// a `VarInt` type followed by the value's own stream codec, with no length prefix).
///
/// `plank-items` produces these bytes; this crate only copies them. Decoding the predicate
/// needs a [`ComponentValueLength`], like [`EncodedStack`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct EncodedItemCost(Bytes);

impl EncodedItemCost {
    /// Wraps bytes that are already a valid item cost (from `plank-items`), unchecked.
    pub fn from_wire(bytes: impl Into<Bytes>) -> Self {
        Self(bytes.into())
    }

    /// A cost of `count` × `item` with no component predicate.
    pub fn bare(item: i32, count: i32) -> Self {
        let mut out = Vec::with_capacity(8);
        write_varint(item, &mut out);
        write_varint(count, &mut out);
        write_varint(0, &mut out);
        Self(out.into())
    }

    /// The item registry id and the count.
    pub fn item_and_count(&self) -> Option<(i32, i32)> {
        peek_varints::<2>(&self.0).map(|[item, count]| (item, count))
    }

    /// The wire bytes.
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// Reads one item cost, delimiting component values with `measure`.
    pub fn read_with(
        input: &mut &[u8],
        measure: Option<ComponentValueLength>,
    ) -> Result<Self, DecodeError> {
        let start = *input;
        VarInt::decode(input)?;
        VarInt::decode(input)?;
        let expected = read_length(input)?;
        for _ in 0..expected {
            let component_type = VarInt::decode(input)?.0;
            let Some(measure) = measure else {
                return Err(DecodeError::InvalidValue {
                    what: "item cost component (no component reader installed)",
                    value: component_type.into(),
                });
            };
            let len = measure(component_type, input).ok_or(DecodeError::InvalidValue {
                what: "item cost component value",
                value: component_type.into(),
            })?;
            take(input, len)?;
        }
        Ok(Self(consumed(start, input)))
    }
}

impl Encode for EncodedItemCost {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        if self.0.len() < 3 {
            return Err(EncodeError::InvalidValue("encoded item cost too short"));
        }
        out.extend_from_slice(&self.0);
        Ok(())
    }
}

impl Decode for EncodedItemCost {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        Self::read_with(input, component_value_length())
    }
}

/// One added component of a [`DelimitedStack`]: the type id and the value's wire bytes
/// (without the length prefix).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DelimitedComponent {
    /// `minecraft:data_component_type` registry id.
    pub component_type: i32,
    /// The value in its stream codec form.
    pub value: Bytes,
}

/// The non-empty part of a [`DelimitedStack`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DelimitedItem {
    /// Item registry id.
    pub item: i32,
    /// Count (above zero).
    pub count: i32,
    /// Added components, in wire order; each type at most once.
    pub added: Vec<DelimitedComponent>,
    /// Removed component type ids, in wire order; each at most once and none also in `added`.
    pub removed: Vec<i32>,
}

/// An untrusted optional stack (`ItemStack.OPTIONAL_UNTRUSTED_STREAM_CODEC`, the stack of
/// `set_creative_mode_slot`), decoded structurally: like [`EncodedStack`], but every added
/// component value is prefixed with its `VarInt` byte length, so the values can be split
/// without knowing their codecs. `plank-items` decodes and validates each value (each must
/// consume exactly its bytes, D20).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub enum DelimitedStack {
    /// The empty stack (count 0 or less on the wire).
    #[default]
    Empty,
    /// A stack.
    Item(DelimitedItem),
}

impl DelimitedStack {
    /// The same stack in the regular optional stack form (the value bytes are identical; only
    /// the length prefixes go).
    pub fn to_encoded(&self) -> EncodedStack {
        let Self::Item(stack) = self else {
            return EncodedStack::EMPTY;
        };
        if stack.count <= 0 {
            return EncodedStack::EMPTY;
        }
        let mut out = Vec::new();
        write_varint(stack.count, &mut out);
        write_varint(stack.item, &mut out);
        write_varint(
            i32::try_from(stack.added.len()).unwrap_or(i32::MAX),
            &mut out,
        );
        write_varint(
            i32::try_from(stack.removed.len()).unwrap_or(i32::MAX),
            &mut out,
        );
        for component in &stack.added {
            write_varint(component.component_type, &mut out);
            out.extend_from_slice(&component.value);
        }
        for &component_type in &stack.removed {
            write_varint(component_type, &mut out);
        }
        EncodedStack(out.into())
    }
}

fn write_len(len: usize, out: &mut Vec<u8>) -> Result<(), EncodeError> {
    let len = i32::try_from(len).map_err(|_| EncodeError::CollectionTooLarge(len))?;
    VarInt(len).encode(out)
}

impl Encode for DelimitedStack {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        let Self::Item(stack) = self else {
            return VarInt(0).encode(out);
        };
        if stack.count <= 0 {
            return Err(EncodeError::InvalidValue(
                "delimited stack count must be positive",
            ));
        }
        VarInt(stack.count).encode(out)?;
        VarInt(stack.item).encode(out)?;
        write_len(stack.added.len(), out)?;
        write_len(stack.removed.len(), out)?;
        for component in &stack.added {
            VarInt(component.component_type).encode(out)?;
            ByteArray(component.value.to_vec()).encode(out)?;
        }
        stack
            .removed
            .iter()
            .try_for_each(|component_type| VarInt(*component_type).encode(out))
    }
}

/// How many data component types exist: the larger count of the supported releases.
fn component_type_count() -> Result<usize, DecodeError> {
    [
        plank_data::GameVersion::V26_3,
        plank_data::GameVersion::V26_4,
    ]
    .into_iter()
    .filter_map(|version| {
        plank_data::registry::static_registry_for(version, "minecraft:data_component_type")
    })
    .map(plank_data::registry::Registry::len)
    .max()
    .ok_or(DecodeError::InvalidValue {
        what: "data component type registry",
        value: 0,
    })
}

impl Decode for DelimitedStack {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let count = VarInt::decode(input)?.0;
        if count <= 0 {
            return Ok(Self::Empty);
        }
        let item = VarInt::decode(input)?.0;
        // The official patch is one map keyed by component type, so neither count can
        // usefully exceed the number of types: both are checked before anything is kept.
        let types = component_type_count()?;
        let added_count = read_bounded_count(input, types)?;
        let removed_count = read_bounded_count(input, types)?;
        let mut added: Vec<DelimitedComponent> = Vec::with_capacity(added_count);
        for _ in 0..added_count {
            let component_type = VarInt::decode(input)?.0;
            let len = read_length(input)?;
            let value = Bytes::copy_from_slice(take(input, len)?);
            match added
                .iter_mut()
                .find(|component| component.component_type == component_type)
            {
                Some(component) => component.value = value,
                None => added.push(DelimitedComponent {
                    component_type,
                    value,
                }),
            }
        }
        let mut removed = Vec::with_capacity(removed_count);
        for _ in 0..removed_count {
            let component_type = VarInt::decode(input)?.0;
            added.retain(|component| component.component_type != component_type);
            if !removed.contains(&component_type) {
                removed.push(component_type);
            }
        }
        Ok(Self::Item(DelimitedItem {
            item,
            count,
            added,
            removed,
        }))
    }
}

/// Most components a [`HashedItem`] may list as added, and separately as removed
/// (`HashedPatchMap.STREAM_CODEC`).
pub const MAX_HASHED_COMPONENTS: usize = 256;

/// One added component of a [`HashedItem`]: the type id and the CRC32C hash of its value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HashedComponent {
    /// `minecraft:data_component_type` registry id.
    pub component_type: i32,
    /// The hash, written as a big-endian `int`.
    pub hash: i32,
}

/// The non-empty part of a [`HashedStack`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct HashedItem {
    /// Item registry id.
    pub item: i32,
    /// Count.
    pub count: i32,
    /// Added components with their value hashes, in wire order. Vanilla reads them into a map,
    /// so a repeated type keeps only its last hash there.
    pub added: Vec<HashedComponent>,
    /// Removed component type ids, in wire order (a set in vanilla).
    pub removed: Vec<i32>,
}

/// A stack as the client describes it in `container_click` (`HashedStack.STREAM_CODEC`):
/// a presence flag, then item, count, the added components with value hashes (at most
/// [`MAX_HASHED_COMPONENTS`]) and the removed component types (at most as many).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct HashedStack(pub Option<HashedItem>);

impl HashedStack {
    /// The empty stack (a single `false` byte).
    pub const EMPTY: Self = Self(None);
}

fn read_bounded_count(input: &mut &[u8], max: usize) -> Result<usize, DecodeError> {
    let count = read_length(input)?;
    if count > max {
        return Err(DecodeError::InvalidLength(
            i64::try_from(count).unwrap_or(i64::MAX),
        ));
    }
    Ok(count)
}

impl Encode for HashedStack {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        let Some(stack) = &self.0 else {
            return false.encode(out);
        };
        if stack.added.len() > MAX_HASHED_COMPONENTS {
            return Err(EncodeError::CollectionTooLarge(stack.added.len()));
        }
        if stack.removed.len() > MAX_HASHED_COMPONENTS {
            return Err(EncodeError::CollectionTooLarge(stack.removed.len()));
        }
        true.encode(out)?;
        VarInt(stack.item).encode(out)?;
        VarInt(stack.count).encode(out)?;
        write_len(stack.added.len(), out)?;
        for component in &stack.added {
            VarInt(component.component_type).encode(out)?;
            component.hash.encode(out)?;
        }
        write_len(stack.removed.len(), out)?;
        stack
            .removed
            .iter()
            .try_for_each(|component_type| VarInt(*component_type).encode(out))
    }
}

impl Decode for HashedStack {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        if !bool::decode(input)? {
            return Ok(Self::EMPTY);
        }
        let item = VarInt::decode(input)?.0;
        let count = VarInt::decode(input)?.0;
        let added_count = read_bounded_count(input, MAX_HASHED_COMPONENTS)?;
        let mut added = Vec::with_capacity(added_count);
        for _ in 0..added_count {
            added.push(HashedComponent {
                component_type: VarInt::decode(input)?.0,
                hash: i32::decode(input)?,
            });
        }
        let removed_count = read_bounded_count(input, MAX_HASHED_COMPONENTS)?;
        let mut removed = Vec::with_capacity(removed_count);
        for _ in 0..removed_count {
            removed.push(VarInt::decode(input)?.0);
        }
        Ok(Self(Some(HashedItem {
            item,
            count,
            added,
            removed,
        })))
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
    fn bounded_raw_bytes_consume_the_rest_and_enforce_the_cap() {
        let value = BoundedRawBytes::<4>(vec![1, 2, 3, 4]);
        let bytes = enc(&value);
        assert_eq!(bytes, [1, 2, 3, 4]);
        assert_eq!(decode_exact::<BoundedRawBytes<4>>(&bytes).unwrap(), value);

        let mut out = Vec::new();
        assert_eq!(
            BoundedRawBytes::<4>(vec![1, 2, 3, 4, 5]).encode(&mut out),
            Err(EncodeError::CollectionTooLarge(5))
        );
        assert_eq!(
            decode_exact::<BoundedRawBytes<4>>(&[1, 2, 3, 4, 5]),
            Err(DecodeError::InvalidLength(5))
        );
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

    /// A test measure: component 1 is a `VarInt`, component 2 a 4-byte `int`, others unknown.
    fn test_measure(component_type: i32, value: &[u8]) -> Option<usize> {
        match component_type {
            1 => {
                let mut input = value;
                VarInt::decode(&mut input).ok()?;
                Some(value.len() - input.len())
            }
            2 => (value.len() >= 4).then_some(4),
            _ => None,
        }
    }

    #[test]
    fn section_pos_packs_like_vanilla() {
        assert_eq!(pack_section_pos(SectionPos::new(0, 0, 0)), 0);
        assert_eq!(pack_section_pos(SectionPos::new(1, 0, 0)), 1 << 42);
        assert_eq!(pack_section_pos(SectionPos::new(0, 0, 1)), 1 << 20);
        assert_eq!(pack_section_pos(SectionPos::new(0, 1, 0)), 1);
        assert_eq!(pack_section_pos(SectionPos::new(-1, -1, -1)), -1);
        let pos = SectionPos::new(-2, -4, 3);
        assert_eq!(unpack_section_pos(pack_section_pos(pos)), pos);
    }

    #[test]
    fn directions_wrap_like_vanilla() {
        assert_eq!(direction::from_3d_data_value(5), direction::EAST);
        assert_eq!(direction::from_3d_data_value(6), direction::DOWN);
        assert_eq!(direction::from_3d_data_value(-1), direction::UP);
        assert_eq!(direction::from_3d_data_value(i32::MIN), direction::NORTH);
    }

    #[test]
    fn lp_vec3_zero_byte_consumes_one_byte() {
        let mut input: &[u8] = &[0, 9, 9];
        assert_eq!(LpVec3::decode(&mut input).unwrap(), LpVec3::ZERO);
        assert_eq!(input, [9, 9]);
    }

    #[test]
    fn block_hit_result_layout() {
        let hit = BlockHitResult {
            pos: BlockPos::new(0, 0, 0),
            face: direction::UP,
            cursor: [0.5, 1.0, 0.25],
            inside: true,
            world_border_hit: false,
        };
        let bytes = enc(&hit);
        assert_eq!(bytes.len(), 8 + 1 + 12 + 2);
        assert_eq!(bytes[8], 1);
        assert_eq!(bytes[21..], [1, 0]);
        assert_eq!(decode_exact::<BlockHitResult>(&bytes).unwrap(), hit);
        assert!((hit.location().z - 0.25).abs() < 1e-9);
        let bad = BlockHitResult { face: 6, ..hit };
        assert!(bad.encode(&mut Vec::new()).is_err());
    }

    #[test]
    fn holder_set_layout() {
        let named = HolderSet::Named(Identifier::minecraft("logs").unwrap());
        let bytes = enc(&named);
        assert_eq!(bytes[..2], [0, 14]);
        assert_eq!(decode_exact::<HolderSet>(&bytes).unwrap(), named);
        let direct = HolderSet::Direct(vec![1, 300]);
        assert_eq!(enc(&direct), [3, 1, 0xAC, 0x02]);
        assert_eq!(
            decode_exact::<HolderSet>(&[3, 1, 0xAC, 0x02]).unwrap(),
            direct
        );
        assert_eq!(enc(&HolderSet::Direct(Vec::new())), [1]);
        // Negative and forged counts are rejected.
        assert!(decode_exact::<HolderSet>(&[0xFF, 0xFF, 0xFF, 0xFF, 0x0F]).is_err());
        assert!(decode_exact::<HolderSet>(&[100, 1]).is_err());
    }

    #[test]
    fn encoded_stack_basics() {
        assert_eq!(EncodedStack::EMPTY.as_bytes(), [0]);
        assert!(EncodedStack::EMPTY.is_empty());
        assert_eq!(EncodedStack::default(), EncodedStack::EMPTY);
        assert_eq!(EncodedStack::bare(1, 0), EncodedStack::EMPTY);
        let stone = EncodedStack::bare(1, 64);
        assert_eq!(stone.as_bytes(), [64, 1, 0, 0]);
        assert_eq!(stone.item_and_count(), Some((1, 64)));
        assert!(!stone.is_empty());
        assert_eq!(decode_exact::<EncodedStack>(&[64, 1, 0, 0]).unwrap(), stone);
        // Negative counts decode as the empty stack (vanilla re-encodes them as 0).
        assert_eq!(
            decode_exact::<EncodedStack>(&[0xFF, 0xFF, 0xFF, 0xFF, 0x0F]).unwrap(),
            EncodedStack::EMPTY
        );
        // Removals need no measure.
        let removed = decode_exact::<EncodedStack>(&[1, 5, 0, 2, 7, 8]).unwrap();
        assert_eq!(removed.as_bytes(), [1, 5, 0, 2, 7, 8]);
        assert!(
            EncodedStack::from_wire(Vec::new())
                .encode(&mut Vec::new())
                .is_err()
        );
    }

    #[test]
    fn encoded_stack_components_need_a_measure() {
        // count 2, item 9, one added (type 1, VarInt 300) and one removed (type 4), then a
        // second stack with a 4-byte component (type 2).
        let bytes = [2, 9, 1, 1, 1, 0xAC, 0x02, 4, 1, 3, 1, 0, 2, 0, 0, 0, 7];
        let mut input = &bytes[..];
        assert!(EncodedStack::read_with(&mut input, None).is_err());
        let mut input = &bytes[..];
        let first = EncodedStack::read_with(&mut input, Some(test_measure)).unwrap();
        assert_eq!(first.as_bytes(), &bytes[..8]);
        assert_eq!(first.item_and_count(), Some((9, 2)));
        let second = EncodedStack::read_with(&mut input, Some(test_measure)).unwrap();
        assert_eq!(second.as_bytes(), &bytes[8..]);
        assert!(input.is_empty());
        // Unknown component types fail.
        let mut unknown: &[u8] = &[1, 9, 1, 0, 3, 0];
        assert!(EncodedStack::read_with(&mut unknown, Some(test_measure)).is_err());
        // The process-wide measure feeds `Decode`.
        install_component_value_length(test_measure);
        assert!(component_value_length().is_some());
        assert_eq!(decode_exact::<EncodedStack>(&bytes[..8]).unwrap(), first);
    }

    #[test]
    fn encoded_template_puts_the_item_first() {
        let template = EncodedStackTemplate::bare(7, 3);
        assert_eq!(template.as_bytes(), [7, 3, 0, 0]);
        assert_eq!(template.item_and_count(), Some((7, 3)));
        let mut input: &[u8] = &[7, 3, 1, 0, 2, 0, 0, 0, 1];
        let read = EncodedStackTemplate::read_with(&mut input, Some(test_measure)).unwrap();
        assert_eq!(read.as_bytes(), [7, 3, 1, 0, 2, 0, 0, 0, 1]);
        assert_eq!(enc(&read), read.as_bytes());
    }

    #[test]
    fn delimited_stack_layout() {
        let stack = DelimitedStack::Item(DelimitedItem {
            item: 9,
            count: 2,
            added: vec![DelimitedComponent {
                component_type: 1,
                value: Bytes::from_static(&[0xAC, 0x02]),
            }],
            removed: vec![4],
        });
        let bytes = enc(&stack);
        assert_eq!(bytes, [2, 9, 1, 1, 1, 2, 0xAC, 0x02, 4]);
        assert_eq!(decode_exact::<DelimitedStack>(&bytes).unwrap(), stack);
        assert_eq!(
            stack.to_encoded().as_bytes(),
            [2, 9, 1, 1, 1, 0xAC, 0x02, 4]
        );
        assert_eq!(enc(&DelimitedStack::Empty), [0]);
        assert_eq!(DelimitedStack::Empty.to_encoded(), EncodedStack::EMPTY);
        let zero = DelimitedStack::Item(DelimitedItem {
            item: 1,
            count: 0,
            added: Vec::new(),
            removed: Vec::new(),
        });
        assert!(zero.encode(&mut Vec::new()).is_err());
        // A negative value length is rejected.
        let negative = [1, 1, 1, 0, 3, 0xFF, 0xFF, 0xFF, 0xFF, 0x0F];
        assert!(decode_exact::<DelimitedStack>(&negative).is_err());
    }

    #[test]
    fn hashed_stack_layout() {
        assert_eq!(enc(&HashedStack::EMPTY), [0]);
        let stack = HashedStack(Some(HashedItem {
            item: 1,
            count: 64,
            added: vec![HashedComponent {
                component_type: 0,
                hash: 0x0102_0304,
            }],
            removed: vec![3],
        }));
        let bytes = enc(&stack);
        assert_eq!(bytes, [1, 1, 64, 1, 0, 1, 2, 3, 4, 1, 3]);
        assert_eq!(decode_exact::<HashedStack>(&bytes).unwrap(), stack);
    }

    fn arb_component() -> impl Strategy<Value = (i32, Vec<u8>)> {
        prop_oneof![
            any::<i32>().prop_map(|v| (1, enc(&VarInt(v)))),
            any::<i32>().prop_map(|v| (2, v.to_be_bytes().to_vec())),
        ]
    }

    proptest! {
        #[test]
        fn holder_set_roundtrip(
            ids in proptest::collection::vec(any::<i32>(), 0..8),
            named in any::<bool>(),
        ) {
            let set = if named {
                HolderSet::Named(Identifier::minecraft("planks").unwrap())
            } else {
                HolderSet::Direct(ids)
            };
            prop_assert_eq!(decode_exact::<HolderSet>(&enc(&set)).unwrap(), set);
        }

        #[test]
        fn hashed_stack_roundtrip(
            present in any::<bool>(),
            item in any::<i32>(),
            count in any::<i32>(),
            added in proptest::collection::vec((0..122i32, any::<i32>()), 0..6),
            removed in proptest::collection::vec(0..122i32, 0..6),
        ) {
            let stack = HashedStack(present.then(|| HashedItem {
                item,
                count,
                added: added
                    .into_iter()
                    .map(|(component_type, hash)| HashedComponent { component_type, hash })
                    .collect(),
                removed,
            }));
            prop_assert_eq!(decode_exact::<HashedStack>(&enc(&stack)).unwrap(), stack);
        }

        #[test]
        fn delimited_and_encoded_stacks_agree(
            item in 0..1700i32,
            count in 1..100i32,
            mut values in proptest::collection::vec(arb_component(), 0..4),
            removed in proptest::collection::btree_set(3..122i32, 0..4),
        ) {
            // A decoded stack lists each type once, added or removed.
            let mut seen = removed.clone();
            values.retain(|(component_type, _)| seen.insert(*component_type));
            let removed: Vec<i32> = removed.into_iter().collect();
            let stack = DelimitedStack::Item(DelimitedItem {
                item,
                count,
                added: values
                    .into_iter()
                    .map(|(component_type, value)| DelimitedComponent {
                        component_type,
                        value: value.into(),
                    })
                    .collect(),
                removed,
            });
            prop_assert_eq!(decode_exact::<DelimitedStack>(&enc(&stack)).unwrap(), stack.clone());
            let encoded = stack.to_encoded();
            let mut input = encoded.as_bytes();
            let read = EncodedStack::read_with(&mut input, Some(test_measure)).unwrap();
            prop_assert!(input.is_empty());
            prop_assert_eq!(read, encoded);
        }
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

#[cfg(test)]
mod delimited_bounds_tests {
    use super::*;
    use crate::decode_exact;

    fn types() -> i32 {
        let registry = plank_data::registry::static_registry_for(
            plank_data::GameVersion::V26_4,
            "minecraft:data_component_type",
        )
        .expect("component types");
        i32::try_from(registry.len()).expect("count")
    }

    fn body(added: &[(i32, u8)], removed: &[i32]) -> Vec<u8> {
        let mut out = Vec::new();
        for value in [1, 1, added.len(), removed.len()] {
            VarInt(i32::try_from(value).expect("count"))
                .encode(&mut out)
                .expect("varint");
        }
        for &(component_type, value) in added {
            VarInt(component_type).encode(&mut out).expect("type");
            VarInt(1).encode(&mut out).expect("length");
            out.push(value);
        }
        for &component_type in removed {
            VarInt(component_type).encode(&mut out).expect("removed");
        }
        out
    }

    /// The official patch is a map keyed by component type, so a stack never lists more
    /// types than exist.
    #[test]
    fn a_delimited_stack_lists_at_most_every_component_type_once() {
        let types = usize::try_from(types()).expect("count");
        let all: Vec<(i32, u8)> = (0..types).map(|t| (i32::try_from(t).unwrap(), 7)).collect();
        assert!(decode_exact::<DelimitedStack>(&body(&all, &[])).is_ok());
        let ids: Vec<i32> = all.iter().map(|&(t, _)| t).collect();
        assert!(decode_exact::<DelimitedStack>(&body(&[], &ids)).is_ok());
        let more = vec![(0, 7); types + 1];
        assert!(decode_exact::<DelimitedStack>(&body(&more, &[])).is_err());
        assert!(decode_exact::<DelimitedStack>(&body(&[], &vec![0; types + 1])).is_err());
    }

    /// A type that comes twice keeps one entry, the last one.
    #[test]
    fn a_repeated_component_type_keeps_its_last_entry() {
        let Ok(DelimitedStack::Item(stack)) =
            decode_exact::<DelimitedStack>(&body(&[(1, 10), (2, 20), (1, 11)], &[3, 2, 3]))
        else {
            panic!("a stack");
        };
        let added: Vec<(i32, u8)> = stack
            .added
            .iter()
            .map(|c| (c.component_type, c.value[0]))
            .collect();
        assert_eq!(added, [(1, 11)]);
        assert_eq!(stack.removed, [3, 2]);
    }
}
