//! The wire codec traits and their implementations for primitive types.
//!
//! All multi-byte numbers are big-endian, like Java's `DataOutput`.

use crate::types::VarInt;

/// Errors produced while encoding a value.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EncodeError {
    /// A string exceeds its maximum length (in UTF-16 code units).
    #[error("string of {len} UTF-16 units exceeds the maximum of {max}")]
    StringTooLong {
        /// Actual length in UTF-16 units.
        len: usize,
        /// Maximum allowed length.
        max: usize,
    },
    /// A collection is too large to be length-prefixed.
    #[error("collection of {0} elements is too large")]
    CollectionTooLarge(usize),
    /// A value that cannot be represented on the wire.
    #[error("invalid value: {0}")]
    InvalidValue(&'static str),
    /// An embedded NBT value could not be encoded.
    #[error("NBT: {0}")]
    Nbt(#[from] plank_nbt::NbtError),
}

/// Errors produced while decoding a value.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DecodeError {
    /// The input ended in the middle of a value.
    #[error("unexpected end of packet")]
    UnexpectedEof,
    /// A `VarInt` or `VarLong` longer than allowed.
    #[error("VarInt too long")]
    VarIntTooLong,
    /// A negative or oversized length prefix.
    #[error("invalid length {0}")]
    InvalidLength(i64),
    /// A string exceeds its maximum length.
    #[error("string too long (max {0})")]
    StringTooLong(usize),
    /// A string is not valid UTF-8.
    #[error("invalid UTF-8 string")]
    InvalidUtf8,
    /// A value outside the set of valid values (enum id, boolean byte, ...).
    #[error("invalid value for {what}: {value}")]
    InvalidValue {
        /// What was being decoded.
        what: &'static str,
        /// The offending raw value.
        value: i64,
    },
    /// An identifier failed validation.
    #[error("invalid identifier: {0}")]
    InvalidIdentifier(#[from] plank_types::IdentifierError),
    /// An embedded NBT value could not be decoded.
    #[error("NBT: {0}")]
    Nbt(#[from] plank_nbt::NbtError),
    /// Bytes were left over after decoding a whole packet.
    #[error("{0} unexpected trailing bytes")]
    TrailingBytes(usize),
    /// JSON text could not be parsed.
    #[error("invalid JSON: {0}")]
    InvalidJson(String),
}

/// Types that can be written to the wire.
pub trait Encode {
    /// Appends the wire form of `self` to `out`.
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError>;
}

/// Types that can be read from the wire.
pub trait Decode: Sized {
    /// Reads a value from the front of `input`, advancing it past the consumed bytes.
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError>;
}

/// A packet: an encodable body with a protocol id.
pub trait Packet {
    /// The packet id in its state and direction.
    const ID: i32;
    /// The packet's Rust type name, for diagnostics.
    const NAME: &'static str;
}

/// Encodes a whole packet: `VarInt` id followed by the body.
pub fn encode_packet<P: Packet + Encode>(packet: &P) -> Result<Vec<u8>, EncodeError> {
    let mut out = Vec::with_capacity(64);
    VarInt(P::ID).encode(&mut out)?;
    packet.encode(&mut out)?;
    Ok(out)
}

/// Decodes a value that must consume all of `bytes` (vanilla rejects trailing bytes).
pub fn decode_exact<T: Decode>(mut bytes: &[u8]) -> Result<T, DecodeError> {
    let value = T::decode(&mut bytes)?;
    if bytes.is_empty() {
        Ok(value)
    } else {
        Err(DecodeError::TrailingBytes(bytes.len()))
    }
}

/// Splits `n` bytes off the front of `input`.
pub(crate) fn take<'a>(input: &mut &'a [u8], n: usize) -> Result<&'a [u8], DecodeError> {
    if input.len() < n {
        return Err(DecodeError::UnexpectedEof);
    }
    let (head, tail) = input.split_at(n);
    *input = tail;
    Ok(head)
}

fn take_array<const N: usize>(input: &mut &[u8]) -> Result<[u8; N], DecodeError> {
    let bytes = take(input, N)?;
    let mut array = [0u8; N];
    array.copy_from_slice(bytes);
    Ok(array)
}

macro_rules! impl_number {
    ($($ty:ty),*) => {
        $(
            impl Encode for $ty {
                fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
                    out.extend_from_slice(&self.to_be_bytes());
                    Ok(())
                }
            }

            impl Decode for $ty {
                fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
                    Ok(<$ty>::from_be_bytes(take_array(input)?))
                }
            }
        )*
    };
}

impl_number!(u8, i8, u16, i16, i32, u32, i64, u64, f32, f64);

impl Encode for bool {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        out.push(u8::from(*self));
        Ok(())
    }
}

impl Decode for bool {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        match u8::decode(input)? {
            0 => Ok(false),
            1 => Ok(true),
            other => Err(DecodeError::InvalidValue {
                what: "boolean",
                value: other.into(),
            }),
        }
    }
}

impl<T: Encode + ?Sized> Encode for &T {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        (**self).encode(out)
    }
}

impl<T: Encode> Encode for Box<T> {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        (**self).encode(out)
    }
}

/// `Optional<T>`: a boolean presence flag followed by the value if present.
impl<T: Encode> Encode for Option<T> {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        match self {
            Some(value) => {
                true.encode(out)?;
                value.encode(out)
            }
            None => false.encode(out),
        }
    }
}

impl<T: Decode> Decode for Option<T> {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        if bool::decode(input)? {
            Ok(Some(T::decode(input)?))
        } else {
            Ok(None)
        }
    }
}

/// Collections: a `VarInt` element count followed by the elements.
impl<T: Encode> Encode for Vec<T> {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        self.as_slice().encode(out)
    }
}

impl<T: Encode> Encode for [T] {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        let len =
            i32::try_from(self.len()).map_err(|_| EncodeError::CollectionTooLarge(self.len()))?;
        VarInt(len).encode(out)?;
        for item in self {
            item.encode(out)?;
        }
        Ok(())
    }
}

impl<T: Decode> Decode for Vec<T> {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let len = read_length(input)?;
        let mut items = Vec::with_capacity(len);
        for _ in 0..len {
            items.push(T::decode(input)?);
        }
        Ok(items)
    }
}

/// Reads a `VarInt` length and checks it against the remaining input (every element occupies at
/// least one byte), so forged lengths cannot cause huge allocations.
pub(crate) fn read_length(input: &mut &[u8]) -> Result<usize, DecodeError> {
    let len = VarInt::decode(input)?.0;
    let len_usize = usize::try_from(len).map_err(|_| DecodeError::InvalidLength(len.into()))?;
    if len_usize > input.len() {
        return Err(DecodeError::InvalidLength(len.into()));
    }
    Ok(len_usize)
}

/// Strings: a `VarInt` byte length and UTF-8 bytes, at most 32767 UTF-16 units by default.
/// Use [`crate::types::BoundedString`] for other limits.
impl Encode for str {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        crate::types::write_string(self, crate::types::DEFAULT_MAX_STRING, out)
    }
}

impl Encode for String {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        self.as_str().encode(out)
    }
}

impl Decode for String {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        crate::types::read_string(input, crate::types::DEFAULT_MAX_STRING)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_big_endian() {
        let mut out = Vec::new();
        0x0102_0304i32.encode(&mut out).unwrap();
        1.0f32.encode(&mut out).unwrap();
        assert_eq!(out, [1, 2, 3, 4, 0x3F, 0x80, 0, 0]);
    }

    #[test]
    fn option_and_vec_layout() {
        let mut out = Vec::new();
        Some(7u8).encode(&mut out).unwrap();
        None::<u8>.encode(&mut out).unwrap();
        vec![1u8, 2].encode(&mut out).unwrap();
        assert_eq!(out, [1, 7, 0, 2, 1, 2]);
    }

    #[test]
    fn rejects_forged_collection_length() {
        // Claims 100 elements with only 2 bytes left.
        let bytes = [100, 1, 2];
        assert!(matches!(
            decode_exact::<Vec<u8>>(&bytes),
            Err(DecodeError::InvalidLength(100))
        ));
    }

    #[test]
    fn rejects_trailing_bytes() {
        assert_eq!(
            decode_exact::<u8>(&[1, 2]),
            Err(DecodeError::TrailingBytes(1))
        );
    }

    #[test]
    fn rejects_invalid_bool() {
        assert!(matches!(
            decode_exact::<bool>(&[2]),
            Err(DecodeError::InvalidValue {
                what: "boolean",
                ..
            })
        ));
    }
}
