//! NBT decoding with depth and allocation limits.

use crate::{Compound, MAX_DEPTH, NbtError, Tag, TagType, mutf8};

/// Decodes a value in the network form (type byte + payload, no root name).
///
/// Returns the value (`None` for an `End` root, which vanilla uses for "no NBT") and the number
/// of bytes consumed, so callers can decode NBT embedded in a larger buffer.
pub fn from_network_bytes(bytes: &[u8]) -> Result<(Option<Tag>, usize), NbtError> {
    let mut reader = Reader { bytes, pos: 0 };
    let tag_type = reader.tag_type()?;
    if tag_type == TagType::End {
        return Ok((None, reader.pos));
    }
    let tag = reader.payload(tag_type, 0)?;
    Ok((Some(tag), reader.pos))
}

/// Decodes a whole file-form document (type byte + root name + compound payload).
///
/// Returns the root name and the root compound. Fails on trailing bytes.
pub fn from_file_bytes(bytes: &[u8]) -> Result<(String, Compound), NbtError> {
    let mut reader = Reader { bytes, pos: 0 };
    let tag_type = reader.tag_type()?;
    if tag_type != TagType::Compound {
        return Err(NbtError::RootNotCompound(tag_type));
    }
    let name = reader.string()?;
    let root = reader.compound(0)?;
    let trailing = bytes.len() - reader.pos;
    if trailing != 0 {
        return Err(NbtError::TrailingBytes(trailing));
    }
    Ok((name, root))
}

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl Reader<'_> {
    fn take<const N: usize>(&mut self) -> Result<[u8; N], NbtError> {
        let slice = self
            .bytes
            .get(self.pos..self.pos + N)
            .ok_or(NbtError::UnexpectedEof)?;
        self.pos += N;
        // The slice has exactly N bytes, so the conversion cannot fail.
        slice.try_into().map_err(|_| NbtError::UnexpectedEof)
    }

    fn take_slice(&mut self, len: usize) -> Result<&[u8], NbtError> {
        let end = self.pos.checked_add(len).ok_or(NbtError::UnexpectedEof)?;
        let slice = self
            .bytes
            .get(self.pos..end)
            .ok_or(NbtError::UnexpectedEof)?;
        self.pos = end;
        Ok(slice)
    }

    fn remaining(&self) -> usize {
        self.bytes.len() - self.pos
    }

    fn tag_type(&mut self) -> Result<TagType, NbtError> {
        let [id] = self.take::<1>()?;
        TagType::from_id(id).ok_or(NbtError::InvalidTagType(id))
    }

    fn string(&mut self) -> Result<String, NbtError> {
        let len = usize::from(u16::from_be_bytes(self.take::<2>()?));
        let raw = self.take_slice(len)?;
        mutf8::decode(raw)
            .map(std::borrow::Cow::into_owned)
            .ok_or(NbtError::InvalidString)
    }

    /// Reads an `i32` length and checks that `len * min_element_size` bytes remain, so a forged
    /// length cannot make us allocate more than the input could possibly contain.
    fn length(&mut self, min_element_size: usize) -> Result<usize, NbtError> {
        let len = i32::from_be_bytes(self.take::<4>()?);
        let len_usize = usize::try_from(len).map_err(|_| NbtError::InvalidLength(len.into()))?;
        if len_usize.saturating_mul(min_element_size) > self.remaining() {
            return Err(NbtError::InvalidLength(len.into()));
        }
        Ok(len_usize)
    }

    fn compound(&mut self, depth: usize) -> Result<Compound, NbtError> {
        if depth >= MAX_DEPTH {
            return Err(NbtError::DepthLimit);
        }
        let mut compound = Compound::new();
        loop {
            let tag_type = self.tag_type()?;
            if tag_type == TagType::End {
                return Ok(compound);
            }
            let key = self.string()?;
            let value = self.payload(tag_type, depth + 1)?;
            compound.insert(key, value);
        }
    }

    #[allow(clippy::cast_possible_wrap)] // u8 -> i8 is a bit reinterpretation
    fn payload(&mut self, tag_type: TagType, depth: usize) -> Result<Tag, NbtError> {
        Ok(match tag_type {
            // `End` only appears as a list element type or compound terminator.
            TagType::End => return Err(NbtError::InvalidTagType(0)),
            TagType::Byte => Tag::Byte(self.take::<1>()?[0] as i8),
            TagType::Short => Tag::Short(i16::from_be_bytes(self.take()?)),
            TagType::Int => Tag::Int(i32::from_be_bytes(self.take()?)),
            TagType::Long => Tag::Long(i64::from_be_bytes(self.take()?)),
            TagType::Float => Tag::Float(f32::from_be_bytes(self.take()?)),
            TagType::Double => Tag::Double(f64::from_be_bytes(self.take()?)),
            TagType::ByteArray => {
                let len = self.length(1)?;
                Tag::ByteArray(self.take_slice(len)?.iter().map(|&b| b as i8).collect())
            }
            TagType::String => Tag::String(self.string()?),
            TagType::List => {
                if depth >= MAX_DEPTH {
                    return Err(NbtError::DepthLimit);
                }
                let element_type = self.tag_type()?;
                let len = self.length(min_payload_size(element_type))?;
                if element_type == TagType::End && len > 0 {
                    return Err(NbtError::InvalidTagType(0));
                }
                let mut items = Vec::with_capacity(len);
                for _ in 0..len {
                    let item = self.payload(element_type, depth + 1)?;
                    // Unwrap `{"": value}` elements of heterogeneous lists (`ListTag.tryUnwrap`).
                    items.push(match item {
                        Tag::Compound(mut c) if crate::encode::is_wrapper(&c) => {
                            c.remove("").unwrap_or(Tag::Compound(c))
                        }
                        other => other,
                    });
                }
                Tag::List(items)
            }
            TagType::Compound => Tag::Compound(self.compound(depth)?),
            TagType::IntArray => {
                let len = self.length(4)?;
                let mut values = Vec::with_capacity(len);
                for _ in 0..len {
                    values.push(i32::from_be_bytes(self.take()?));
                }
                Tag::IntArray(values)
            }
            TagType::LongArray => {
                let len = self.length(8)?;
                let mut values = Vec::with_capacity(len);
                for _ in 0..len {
                    values.push(i64::from_be_bytes(self.take()?));
                }
                Tag::LongArray(values)
            }
        })
    }
}

/// The smallest number of bytes one payload of `tag_type` can occupy.
const fn min_payload_size(tag_type: TagType) -> usize {
    match tag_type {
        TagType::End => 0,
        TagType::Byte | TagType::Compound => 1,
        TagType::Short | TagType::String => 2,
        TagType::Int
        | TagType::Float
        | TagType::ByteArray
        | TagType::IntArray
        | TagType::LongArray => 4,
        TagType::Long | TagType::Double => 8,
        TagType::List => 5,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{to_file_bytes, to_network_bytes};
    use proptest::prelude::*;

    fn sample() -> Compound {
        Compound::new()
            .with("byte", 1i8)
            .with("short", -2i16)
            .with("int", 300_000i32)
            .with("long", i64::MIN)
            .with("float", 1.5f32)
            .with("double", -0.25f64)
            .with("string", "héllo\0 😀")
            .with("bytes", Tag::ByteArray(vec![-1, 0, 1]))
            .with("ints", vec![1, 2, 3])
            .with("longs", vec![i64::MAX])
            .with(
                "list",
                Tag::List(vec![Tag::Compound(Compound::new().with("a", 1i32))]),
            )
            .with("empty_list", Tag::List(vec![]))
    }

    #[test]
    fn network_roundtrip() {
        let tag = Tag::Compound(sample());
        let bytes = to_network_bytes(&tag).unwrap();
        let (decoded, used) = from_network_bytes(&bytes).unwrap();
        assert_eq!(used, bytes.len());
        assert_eq!(decoded, Some(tag));
    }

    #[test]
    fn file_roundtrip() {
        let bytes = to_file_bytes("root", &sample()).unwrap();
        let (name, root) = from_file_bytes(&bytes).unwrap();
        assert_eq!(name, "root");
        assert_eq!(root, sample());
    }

    #[test]
    fn network_string_root_layout() {
        // Network NBT has no root name: type 8, u16 length, bytes.
        let bytes = to_network_bytes(&Tag::from("hi")).unwrap();
        assert_eq!(bytes, [8, 0, 2, b'h', b'i']);
    }

    #[test]
    fn end_root_means_absent() {
        assert_eq!(from_network_bytes(&[0]).unwrap(), (None, 1));
    }

    #[test]
    fn rejects_forged_lengths() {
        // Int array claiming 1 billion elements with 0 bytes of data.
        let bytes = [11, 0x3B, 0x9A, 0xCA, 0x00];
        assert!(matches!(
            from_network_bytes(&bytes),
            Err(NbtError::InvalidLength(_))
        ));
    }

    #[test]
    fn rejects_deep_nesting() {
        // 600 nested lists of lists.
        let mut bytes = Vec::new();
        bytes.push(9);
        for _ in 0..600 {
            bytes.extend_from_slice(&[9, 0, 0, 0, 1]);
        }
        bytes.extend_from_slice(&[0, 0, 0, 0, 0]);
        assert_eq!(from_network_bytes(&bytes), Err(NbtError::DepthLimit));
    }

    #[test]
    fn heterogeneous_lists_are_wrapped_like_vanilla() {
        let list = Tag::List(vec![
            Tag::Int(1),
            Tag::Compound(Compound::new().with("a", 2i32)),
            Tag::from("x"),
        ]);
        let bytes = to_network_bytes(&list).unwrap();
        // List of compounds; the int and the string are wrapped as {"": value}.
        assert_eq!(&bytes[..6], &[9, 10, 0, 0, 0, 3]);
        assert_eq!(&bytes[6..14], &[3, 0, 0, 0, 0, 0, 1, 0]); // {"": 1}
        let (decoded, _) = from_network_bytes(&bytes).unwrap();
        assert_eq!(decoded, Some(list));
    }

    proptest! {
        #[test]
        fn never_panics_on_garbage(bytes in proptest::collection::vec(any::<u8>(), 0..256)) {
            let _ = from_network_bytes(&bytes);
            let _ = from_file_bytes(&bytes);
        }
    }
}
