//! NBT decoding with depth and memory limits.
//!
//! The decoder is iterative: open lists and compounds live on an explicit stack, so nesting is
//! bounded by [`MAX_DEPTH`] and never by the thread's stack (a debug build on the 1 MiB Windows
//! main thread would otherwise overflow long before the cap). Memory is bounded by the
//! quota the decode started with (see [`NETWORK_QUOTA`] and [`HEAP_QUOTA`]), charged like
//! vanilla's `NbtAccounter` but with Plank's own sizes, so a small input can never expand
//! into an allocation that aborts the process and an oversized network value is refused
//! while it is still being read.

use std::mem::size_of;

use crate::{Compound, HEAP_QUOTA, MAX_DEPTH, NETWORK_QUOTA, NbtError, Tag, TagType, mutf8};

/// Estimated heap bytes of one list element: the `Tag` in the list's buffer.
const LIST_ELEMENT_BYTES: usize = size_of::<Tag>();

/// Estimated heap bytes of one compound entry besides its key text: the key `String`, the
/// `Tag` and the index map's hash and index slots.
const COMPOUND_ENTRY_BYTES: usize = size_of::<String>() + size_of::<Tag>() + 3 * size_of::<usize>();

/// List elements reserved up front; longer lists grow as their elements arrive, so a forged
/// length in a truncated input does not allocate before the data is there.
const PREALLOCATED_ELEMENTS: usize = 4096;

/// Decodes a value in the network form (type byte + payload, no root name).
///
/// Returns the value (`None` for an `End` root, which vanilla uses for "no NBT") and the number
/// of bytes consumed, so callers can decode NBT embedded in a larger buffer.
pub fn from_network_bytes(bytes: &[u8]) -> Result<(Option<Tag>, usize), NbtError> {
    from_network_bytes_with_quota(bytes, NETWORK_QUOTA)
}

/// [`from_network_bytes`] with an explicit heap quota (tests use small ones).
pub fn from_network_bytes_with_quota(
    bytes: &[u8],
    quota: usize,
) -> Result<(Option<Tag>, usize), NbtError> {
    let mut reader = Reader::new(bytes, quota);
    let tag_type = reader.tag_type()?;
    if tag_type == TagType::End {
        return Ok((None, reader.pos));
    }
    let tag = reader.value(tag_type)?;
    Ok((Some(tag), reader.pos))
}

/// Decodes a whole file-form document (type byte + root name + compound payload).
///
/// Returns the root name and the root compound. Fails on trailing bytes.
pub fn from_file_bytes(bytes: &[u8]) -> Result<(String, Compound), NbtError> {
    let (name, root, used) = from_file_prefix(bytes)?;
    let trailing = bytes.len() - used;
    if trailing != 0 {
        return Err(NbtError::TrailingBytes(trailing));
    }
    Ok((name, root))
}

/// Decodes the file-form document at the start of `bytes` and ignores whatever follows it.
///
/// Returns the root name, the root compound and the number of bytes the document used.
///
/// This is how vanilla reads saved files: `NbtIo.read` consumes exactly one root tag from the
/// (decompressed) stream and never looks further, so bytes after the root, or a damaged
/// compression trailer after them, do not make a chunk or `level.dat` unreadable. Storage code
/// parses the bytes a decompressor produced before failing with this function.
pub fn from_file_prefix(bytes: &[u8]) -> Result<(String, Compound, usize), NbtError> {
    file_prefix_with_quota(bytes, HEAP_QUOTA)
}

/// [`from_file_prefix`] without the heap quota, for the files of the world folder only: the
/// official server reads its chunks, saved data and player files with an unlimited accounter,
/// and what the server could store it must be able to read back. The nesting limit
/// ([`MAX_DEPTH`]) stays. Anything that comes from a client or a download is decoded with a
/// quota.
pub fn from_world_file_prefix(bytes: &[u8]) -> Result<(String, Compound, usize), NbtError> {
    file_prefix_with_quota(bytes, usize::MAX)
}

/// [`from_file_prefix`] with an explicit heap quota (tests use small ones).
fn file_prefix_with_quota(
    bytes: &[u8],
    quota: usize,
) -> Result<(String, Compound, usize), NbtError> {
    let mut reader = Reader::new(bytes, quota);
    let tag_type = reader.tag_type()?;
    if tag_type != TagType::Compound {
        return Err(NbtError::RootNotCompound(tag_type));
    }
    let name = reader.string()?;
    match reader.value(TagType::Compound)? {
        Tag::Compound(root) => Ok((name, root, reader.pos)),
        // `value` returns a value of the type it was asked for.
        other => Err(NbtError::RootNotCompound(other.tag_type())),
    }
}

/// A list or compound whose payload is still being read.
enum Open {
    /// A compound; `key` names the entry whose value is being read.
    Compound { compound: Compound, key: String },
    /// A list still waiting for `remaining` elements of `element_type`.
    List {
        items: Vec<Tag>,
        element_type: TagType,
        remaining: usize,
    },
}

impl Open {
    fn finish(self) -> Tag {
        match self {
            Self::Compound { compound, .. } => Tag::Compound(compound),
            Self::List { items, .. } => Tag::List(items),
        }
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
    /// The heap quota this decode started with (reported on failure).
    quota: usize,
    /// Estimated heap bytes still available.
    budget: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8], quota: usize) -> Self {
        Self {
            bytes,
            pos: 0,
            quota,
            budget: quota,
        }
    }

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

    /// Charges `count` items of `bytes_each` estimated heap bytes against the quota.
    fn charge(&mut self, bytes_each: usize, count: usize) -> Result<(), NbtError> {
        let quota = self.quota;
        self.budget = bytes_each
            .checked_mul(count)
            .and_then(|bytes| self.budget.checked_sub(bytes))
            .ok_or(NbtError::TooLarge(quota))?;
        Ok(())
    }

    fn tag_type(&mut self) -> Result<TagType, NbtError> {
        let [id] = self.take::<1>()?;
        TagType::from_id(id).ok_or(NbtError::InvalidTagType(id))
    }

    fn string(&mut self) -> Result<String, NbtError> {
        let len = usize::from(u16::from_be_bytes(self.take::<2>()?));
        let raw = self.take_slice(len)?;
        let text = mutf8::decode(raw)
            .map(std::borrow::Cow::into_owned)
            .ok_or(NbtError::InvalidString)?;
        self.charge(1, text.len())?;
        Ok(text)
    }

    /// Reads an `i32` length and checks that `len * min_element_size` bytes remain, so a forged
    /// length cannot claim more elements than the input could possibly contain.
    fn length(&mut self, min_element_size: usize) -> Result<usize, NbtError> {
        let len = i32::from_be_bytes(self.take::<4>()?);
        let len_usize = usize::try_from(len).map_err(|_| NbtError::InvalidLength(len.into()))?;
        if len_usize.saturating_mul(min_element_size) > self.remaining() {
            return Err(NbtError::InvalidLength(len.into()));
        }
        Ok(len_usize)
    }

    /// Checks the nesting limit for a list or compound with `depth` containers above it.
    fn enter(depth: usize) -> Result<(), NbtError> {
        if depth >= MAX_DEPTH {
            return Err(NbtError::DepthLimit);
        }
        Ok(())
    }

    /// Reads one payload of `tag_type` (anything but `End`), including everything nested in
    /// it, without recursion.
    fn value(&mut self, tag_type: TagType) -> Result<Tag, NbtError> {
        let mut open: Vec<Open> = Vec::new();
        let mut next = tag_type;
        loop {
            // Start a value of type `next`; the open containers are the ones above it.
            let mut done = match next {
                TagType::Compound => {
                    Self::enter(open.len())?;
                    open.push(Open::Compound {
                        compound: Compound::new(),
                        key: String::new(),
                    });
                    None
                }
                TagType::List => {
                    Self::enter(open.len())?;
                    let element_type = self.tag_type()?;
                    let len = self.length(min_payload_size(element_type))?;
                    if element_type == TagType::End && len > 0 {
                        return Err(NbtError::InvalidTagType(0));
                    }
                    self.charge(LIST_ELEMENT_BYTES, len)?;
                    if len == 0 {
                        Some(Tag::List(Vec::new()))
                    } else {
                        open.push(Open::List {
                            items: Vec::with_capacity(len.min(PREALLOCATED_ELEMENTS)),
                            element_type,
                            remaining: len,
                        });
                        None
                    }
                }
                scalar => Some(self.scalar(scalar)?),
            };
            // Hand finished values to their parents until one of them needs another value.
            loop {
                let wanted = match open.last_mut() {
                    // Only the outermost value finishes with nothing open.
                    None => return done.ok_or(NbtError::UnexpectedEof),
                    Some(Open::List {
                        items,
                        element_type,
                        remaining,
                    }) => {
                        if let Some(item) = done.take() {
                            items.push(unwrap_list_element(item));
                            *remaining -= 1;
                        }
                        (*remaining > 0).then_some(*element_type)
                    }
                    Some(Open::Compound { compound, key }) => {
                        if let Some(value) = done.take() {
                            compound.insert(std::mem::take(key), value);
                        }
                        let entry_type = self.tag_type()?;
                        if entry_type == TagType::End {
                            None
                        } else {
                            *key = self.string()?;
                            self.charge(COMPOUND_ENTRY_BYTES, 1)?;
                            Some(entry_type)
                        }
                    }
                };
                if let Some(tag_type) = wanted {
                    next = tag_type;
                    break;
                }
                done = open.pop().map(Open::finish);
            }
        }
    }

    /// Reads a payload that contains no other tags.
    #[allow(clippy::cast_possible_wrap)] // u8 -> i8 is a bit reinterpretation
    fn scalar(&mut self, tag_type: TagType) -> Result<Tag, NbtError> {
        Ok(match tag_type {
            // `End` only appears as a list element type or compound terminator; lists and
            // compounds are read by `value`.
            TagType::End | TagType::List | TagType::Compound => {
                return Err(NbtError::InvalidTagType(tag_type.id()));
            }
            TagType::Byte => Tag::Byte(self.take::<1>()?[0] as i8),
            TagType::Short => Tag::Short(i16::from_be_bytes(self.take()?)),
            TagType::Int => Tag::Int(i32::from_be_bytes(self.take()?)),
            TagType::Long => Tag::Long(i64::from_be_bytes(self.take()?)),
            TagType::Float => Tag::Float(f32::from_be_bytes(self.take()?)),
            TagType::Double => Tag::Double(f64::from_be_bytes(self.take()?)),
            TagType::ByteArray => {
                let len = self.length(1)?;
                self.charge(1, len)?;
                Tag::ByteArray(self.take_slice(len)?.iter().map(|&b| b as i8).collect())
            }
            TagType::String => Tag::String(self.string()?),
            TagType::IntArray => {
                let len = self.length(4)?;
                self.charge(4, len)?;
                let mut values = Vec::with_capacity(len);
                for _ in 0..len {
                    values.push(i32::from_be_bytes(self.take()?));
                }
                Tag::IntArray(values)
            }
            TagType::LongArray => {
                let len = self.length(8)?;
                self.charge(8, len)?;
                let mut values = Vec::with_capacity(len);
                for _ in 0..len {
                    values.push(i64::from_be_bytes(self.take()?));
                }
                Tag::LongArray(values)
            }
        })
    }
}

/// Unwraps a `{"": value}` element of a heterogeneous list (`ListTag.tryUnwrap`).
fn unwrap_list_element(item: Tag) -> Tag {
    match item {
        Tag::Compound(mut c) if crate::encode::is_wrapper(&c) => {
            c.remove("").unwrap_or(Tag::Compound(c))
        }
        other => other,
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

    #[test]
    fn file_prefix_ignores_trailing_bytes() {
        let mut bytes = to_file_bytes("", &sample()).unwrap();
        let document = bytes.len();
        bytes.extend_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]);
        let (name, root, used) = from_file_prefix(&bytes).unwrap();
        assert_eq!(name, "");
        assert_eq!(root, sample());
        assert_eq!(used, document);
        // The whole-file decoder still rejects them.
        assert_eq!(from_file_bytes(&bytes), Err(NbtError::TrailingBytes(4)));
    }

    #[test]
    fn file_prefix_needs_a_complete_compound_root() {
        let bytes = to_file_bytes("root", &sample()).unwrap();
        assert_eq!(
            from_file_prefix(&bytes[..bytes.len() - 1]),
            Err(NbtError::UnexpectedEof)
        );
        assert_eq!(
            from_file_prefix(&[0]),
            Err(NbtError::RootNotCompound(TagType::End))
        );
        assert_eq!(
            from_file_prefix(&[8, 0, 0, 0, 1, b'x']),
            Err(NbtError::RootNotCompound(TagType::String))
        );
        assert_eq!(from_file_prefix(&[]), Err(NbtError::UnexpectedEof));
    }

    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Kind {
        Compound,
        List,
    }

    /// The file form of a chain of nested containers, outermost first (`kinds[0]` is the root
    /// compound): every compound holds its child under `a`, every list holds one element.
    fn chain(kinds: &[Kind]) -> Vec<u8> {
        let id = |kind| match kind {
            Kind::Compound => 10,
            Kind::List => 9,
        };
        let mut bytes = vec![10, 0, 0];
        for (i, &kind) in kinds.iter().enumerate() {
            match (kind, kinds.get(i + 1).copied()) {
                (Kind::Compound, Some(child)) => bytes.extend_from_slice(&[id(child), 0, 1, b'a']),
                (Kind::Compound, None) => {}
                (Kind::List, Some(child)) => bytes.extend_from_slice(&[id(child), 0, 0, 0, 1]),
                (Kind::List, None) => bytes.extend_from_slice(&[0, 0, 0, 0, 0]),
            }
        }
        for &kind in kinds.iter().rev() {
            if kind == Kind::Compound {
                bytes.push(0);
            }
        }
        bytes
    }

    #[test]
    fn deepest_documents_round_trip_on_a_one_mib_stack() {
        // The Windows main thread has a 1 MiB stack, where `open_world` reads `level.dat`;
        // debug builds use large frames. 512 nested containers are the most vanilla accepts.
        let shapes: [Vec<Kind>; 3] = [
            vec![Kind::Compound; MAX_DEPTH],
            std::iter::once(Kind::Compound)
                .chain(std::iter::repeat_n(Kind::List, MAX_DEPTH - 1))
                .collect(),
            (0..MAX_DEPTH)
                .map(|i| {
                    if i % 2 == 0 {
                        Kind::Compound
                    } else {
                        Kind::List
                    }
                })
                .collect(),
        ];
        let worker = std::thread::Builder::new()
            .stack_size(1 << 20)
            .spawn(move || {
                for kinds in shapes {
                    let bytes = chain(&kinds);
                    let (_, root, used) = from_file_prefix(&bytes).unwrap();
                    assert_eq!(used, bytes.len());
                    // Encoding is iterative too. Dropping recurses, but 512 levels use well
                    // under half of this stack. (A derived deep `clone` does not fit: code
                    // on the main thread must not clone untrusted documents.)
                    assert_eq!(to_file_bytes("", &root).unwrap(), bytes);
                    drop(root);
                    let mut deeper = kinds;
                    deeper.push(Kind::Compound);
                    assert_eq!(from_file_prefix(&chain(&deeper)), Err(NbtError::DepthLimit));
                }
            })
            .unwrap();
        worker.join().unwrap();
    }

    #[test]
    fn a_list_of_bytes_cannot_expand_past_the_quota() {
        // `{l: [B; 20_000_000]}` as a list of Byte tags: 20 MB of input would need about
        // 1.4 GB of `Tag`s. It is refused before anything is allocated.
        let len: i32 = 20_000_000;
        let mut bytes = vec![10, 0, 0, 9, 0, 1, b'l', 1];
        bytes.extend_from_slice(&len.to_be_bytes());
        bytes.resize(bytes.len() + 20_000_000, 0);
        bytes.push(0);
        assert_eq!(
            from_file_prefix(&bytes),
            Err(NbtError::TooLarge(HEAP_QUOTA))
        );
        // Only a file of the world folder may cost that much.
        let (_, root, _) = from_world_file_prefix(&bytes).unwrap();
        assert_eq!(root.list("l").map(<[Tag]>::len), Some(20_000_000));
        // The same data as a byte array costs one byte per element and decodes.
        bytes[3] = 7;
        bytes.remove(7);
        let (_, root, _) = from_file_prefix(&bytes).unwrap();
        assert_eq!(root.byte_array("l").map(<[i8]>::len), Some(20_000_000));
    }

    #[test]
    fn every_allocation_is_charged_to_the_quota() {
        let tag = size_of::<Tag>();
        // A list of 10 empty compounds: 10 elements.
        let mut list = vec![10, 0, 0, 9, 0, 1, b'l', 10, 0, 0, 0, 10];
        list.extend_from_slice(&[0; 10]);
        list.push(0);
        let list_cost = COMPOUND_ENTRY_BYTES + 1 + 10 * tag;
        assert!(file_prefix_with_quota(&list, list_cost).is_ok());
        assert_eq!(
            file_prefix_with_quota(&list, list_cost - 1),
            Err(NbtError::TooLarge(list_cost - 1))
        );

        // Strings, keys and arrays are charged by length.
        let root = Compound::new()
            .with("text", "x".repeat(100))
            .with("ints", vec![0i32; 50])
            .with("longs", vec![0i64; 20])
            .with("bytes", Tag::ByteArray(vec![0; 30]));
        let bytes = to_file_bytes("", &root).unwrap();
        let cost = 4 * COMPOUND_ENTRY_BYTES + (4 + 4 + 5 + 5) + 100 + 200 + 160 + 30;
        assert_eq!(file_prefix_with_quota(&bytes, cost).unwrap().1, root);
        assert_eq!(
            file_prefix_with_quota(&bytes, cost - 1),
            Err(NbtError::TooLarge(cost - 1))
        );
    }

    #[test]
    fn network_decoding_fails_at_the_two_mib_quota_during_decode() {
        // A list of a million empty compounds: about a megabyte on the wire, but each
        // element is charged during decoding, so the network quota refuses it while
        // decoding instead of after building the list. The file quota still accepts it.
        let count: i32 = 1_000_000;
        let mut bytes = vec![9, 10];
        bytes.extend_from_slice(&count.to_be_bytes());
        bytes.resize(bytes.len() + 1_000_000, 0);
        assert_eq!(
            from_network_bytes(&bytes),
            Err(NbtError::TooLarge(2 * 1024 * 1024))
        );
        // The same shape as a file document (a compound holding the list) decodes under
        // the file quota.
        let mut file = vec![10, 0, 0, 9, 0, 1, b'l', 10];
        file.extend_from_slice(&count.to_be_bytes());
        file.resize(file.len() + 1_000_000, 0);
        file.push(0);
        assert!(from_file_prefix(&file).is_ok());
    }

    #[test]
    fn long_lists_grow_past_the_preallocation() {
        let count = i32::try_from(2 * PREALLOCATED_ELEMENTS + 3).unwrap();
        let root = Compound::new().with("l", Tag::List((0..count).map(Tag::Int).collect()));
        let bytes = to_file_bytes("", &root).unwrap();
        assert_eq!(from_file_bytes(&bytes).unwrap().1, root);

        // A million compound elements fit the input's size, but the first one is garbage:
        // decoding fails after reserving only `PREALLOCATED_ELEMENTS`.
        let mut garbage = vec![10, 0, 0, 9, 0, 1, b'l', 10];
        garbage.extend_from_slice(&1_000_000i32.to_be_bytes());
        garbage.resize(garbage.len() + 1_000_000, 0xFF);
        assert_eq!(
            from_file_prefix(&garbage),
            Err(NbtError::InvalidTagType(0xFF))
        );
    }

    proptest! {
        #[test]
        fn never_panics_on_garbage(bytes in proptest::collection::vec(any::<u8>(), 0..256)) {
            let _ = from_network_bytes(&bytes);
            let _ = from_file_bytes(&bytes);
            if let Ok((_, _, used)) = from_file_prefix(&bytes) {
                prop_assert!(used <= bytes.len());
            }
        }
    }
}
