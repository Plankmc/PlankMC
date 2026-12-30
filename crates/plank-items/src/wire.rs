//! Network encoding: pre-encoded stacks for clientbound packets and delimited serverbound stacks
//! (D5).
//!
//! `plank-protocol` (a contract crate) cannot depend on this domain crate, so stacks cross the
//! boundary as bytes: [`encode_optional_stack`] produces the body of an `EncodedStack` (vanilla
//! `ItemStack.OPTIONAL_STREAM_CODEC`), [`decode_optional_stack`] reads one back (the testkit
//! decodes Paper's stacks with it), and [`decode_delimited_stack`] turns the structural decode of
//! `set_creative_mode_slot` (`DelimitedStack`: count, item, `(type, bytes)` added, removed) into a
//! validated stack (see [`crate::creative`]).
//!
//! The module also holds the primitive stream codecs ([`Reader`], [`Writer`], [`Wire`] and the
//! field markers used by [`wire_record!`](crate::wire_record)). Numbers are big-endian like
//! Netty's `ByteBuf`; `VarInt`s are LEB128 with at most five bytes.

use std::marker::PhantomData;

use plank_nbt::{Compound, Tag};
use plank_types::Identifier;

use crate::codec::{Error, Result};
use crate::registry::IdTranslation;
use crate::stack::ItemStack;

/// The NBT quota of vanilla's `NbtAccounter.defaultQuota()` (2 MiB of estimated heap), applied
/// to every NBT value read from the network. The decoder enforces it during decoding
/// ([`plank_nbt::NETWORK_QUOTA`]); [`Reader::nbt`] additionally checks vanilla's own size
/// estimate of the decoded value against it.
pub const NBT_QUOTA: usize = plank_nbt::NETWORK_QUOTA;

/// Paper's limit on nested codec levels while decoding a stack (stacks inside stacks, text
/// inside text).
pub const MAX_CODEC_DEPTH: usize = 64;

/// Maximum characters of a `STRING_UTF8` field.
pub const MAX_STRING: usize = 32767;

// =============================================================================================
// Reader and writer
// =============================================================================================

/// Reads stream-codec values from a byte slice.
#[derive(Debug)]
pub struct Reader<'a> {
    buf: &'a [u8],
    depth: usize,
    translation: Option<IdTranslation>,
}

impl<'a> Reader<'a> {
    /// A reader over `buf`.
    pub const fn new(buf: &'a [u8]) -> Self {
        Self {
            buf,
            depth: 0,
            translation: None,
        }
    }

    /// A reader over `buf` that translates registry ids from one version to another as it
    /// reads them (see [`IdTranslation`]).
    pub const fn with_translation(buf: &'a [u8], translation: IdTranslation) -> Self {
        Self {
            buf,
            depth: 0,
            translation: Some(translation),
        }
    }

    /// The id translation this reader applies, if any.
    pub const fn translation(&self) -> Option<IdTranslation> {
        self.translation
    }

    /// The bytes not read yet.
    pub const fn remaining(&self) -> &'a [u8] {
        self.buf
    }

    /// Whether everything has been read.
    pub const fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    /// Runs `read` one codec level deeper, failing past [`MAX_CODEC_DEPTH`].
    pub fn nested<T>(&mut self, read: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        if self.depth >= MAX_CODEC_DEPTH {
            return Err(Error::invalid("codec nesting too deep"));
        }
        self.depth += 1;
        let result = read(self);
        self.depth -= 1;
        result
    }

    /// Takes `n` raw bytes.
    pub fn bytes(&mut self, n: usize) -> Result<&'a [u8]> {
        if self.buf.len() < n {
            return Err(Error::invalid("unexpected end of data"));
        }
        let (head, tail) = self.buf.split_at(n);
        self.buf = tail;
        Ok(head)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        let mut out = [0; N];
        out.copy_from_slice(self.bytes(N)?);
        Ok(out)
    }

    /// An unsigned byte.
    pub fn u8(&mut self) -> Result<u8> {
        Ok(self.bytes(1)?[0])
    }

    /// A boolean (any non-zero byte is true, like Netty).
    pub fn bool(&mut self) -> Result<bool> {
        Ok(self.u8()? != 0)
    }

    /// A big-endian int.
    pub fn i32(&mut self) -> Result<i32> {
        Ok(i32::from_be_bytes(self.array()?))
    }

    /// A big-endian long.
    pub fn i64(&mut self) -> Result<i64> {
        Ok(i64::from_be_bytes(self.array()?))
    }

    /// A big-endian float.
    pub fn f32(&mut self) -> Result<f32> {
        Ok(f32::from_be_bytes(self.array()?))
    }

    /// A big-endian double.
    pub fn f64(&mut self) -> Result<f64> {
        Ok(f64::from_be_bytes(self.array()?))
    }

    /// A `VarInt`.
    pub fn var_int(&mut self) -> Result<i32> {
        let mut value: u32 = 0;
        for i in 0..5 {
            let byte = self.u8()?;
            value |= u32::from(byte & 0x7F) << (7 * i);
            if byte & 0x80 == 0 {
                return Ok(value.cast_signed());
            }
        }
        Err(Error::invalid("VarInt too big"))
    }

    /// A `VarLong`.
    pub fn var_long(&mut self) -> Result<i64> {
        let mut value: u64 = 0;
        for i in 0..10 {
            let byte = self.u8()?;
            value |= u64::from(byte & 0x7F) << (7 * i);
            if byte & 0x80 == 0 {
                return Ok(value.cast_signed());
            }
        }
        Err(Error::invalid("VarLong too big"))
    }

    /// A non-negative `VarInt` used as a length or count.
    pub fn length(&mut self) -> Result<usize> {
        let n = self.var_int()?;
        usize::try_from(n).map_err(|_| Error::invalid(format!("negative length {n}")))
    }

    /// A UTF-8 string of at most `max` UTF-16 code units (vanilla `Utf8String.read`).
    pub fn string(&mut self, max: usize) -> Result<String> {
        let len = self.length()?;
        if len > max.saturating_mul(3) {
            return Err(Error::invalid(format!(
                "string of {len} bytes is longer than allowed {}",
                max * 3
            )));
        }
        let bytes = self.bytes(len)?;
        let text =
            std::str::from_utf8(bytes).map_err(|_| Error::invalid("string is not valid UTF-8"))?;
        if text.encode_utf16().count() > max {
            return Err(Error::invalid(format!(
                "string is longer than allowed {max} characters"
            )));
        }
        Ok(text.to_owned())
    }

    /// An identifier (`STRING_UTF8` parsed).
    pub fn identifier(&mut self) -> Result<Identifier> {
        let text = self.string(MAX_STRING)?;
        Identifier::parse(&text).map_err(|e| Error::invalid(e.to_string()))
    }

    /// A network NBT value (type byte and payload, no name) within [`NBT_QUOTA`]. `None` for an
    /// `End` tag.
    pub fn nbt(&mut self) -> Result<Option<Tag>> {
        let (tag, used) = plank_nbt::from_network_bytes(self.buf)
            .map_err(|e| Error::invalid(format!("bad NBT: {e}")))?;
        self.buf = &self.buf[used..];
        if let Some(tag) = &tag
            && nbt_size(tag) > NBT_QUOTA
        {
            return Err(Error::invalid(format!(
                "NBT value is larger than the {NBT_QUOTA} byte quota"
            )));
        }
        Ok(tag)
    }

    /// A network compound (vanilla `COMPOUND_TAG`).
    pub fn compound(&mut self) -> Result<Compound> {
        match self.nbt()? {
            Some(Tag::Compound(c)) => Ok(c),
            _ => Err(Error::invalid("not a compound tag")),
        }
    }
}

/// Vanilla's estimate of the heap a tag uses (`Tag.sizeInBytes`), which the NBT quota counts.
pub fn nbt_size(tag: &Tag) -> usize {
    let string = |s: &str| 36 + 2 * s.encode_utf16().count();
    match tag {
        Tag::Byte(_) => 9,
        Tag::Short(_) => 10,
        Tag::Int(_) | Tag::Float(_) => 12,
        Tag::Long(_) | Tag::Double(_) => 16,
        Tag::String(s) => string(s),
        Tag::ByteArray(a) => 24 + a.len(),
        Tag::IntArray(a) => 24 + 4 * a.len(),
        Tag::LongArray(a) => 24 + 8 * a.len(),
        Tag::List(items) => 36 + 4 * items.len() + items.iter().map(nbt_size).sum::<usize>(),
        Tag::Compound(c) => {
            48 + c
                .iter()
                .map(|(k, v)| 28 + 2 * k.encode_utf16().count() + 36 + nbt_size(v))
                .sum::<usize>()
        }
    }
}

/// Writes stream-codec values.
#[derive(Debug)]
pub struct Writer<'a> {
    out: &'a mut Vec<u8>,
    translation: Option<IdTranslation>,
    /// The length of `out` past which a stack is given up.
    cap: usize,
}

impl<'a> Writer<'a> {
    /// A writer appending to `out`.
    pub fn new(out: &'a mut Vec<u8>) -> Self {
        Self {
            out,
            translation: None,
            cap: usize::MAX,
        }
    }

    /// A writer appending to `out` that stops a stack once `out` has passed `cap` bytes.
    pub fn capped(out: &'a mut Vec<u8>, cap: usize) -> Self {
        Self {
            out,
            translation: None,
            cap,
        }
    }

    /// A writer appending to `out` that translates registry ids from one version to another as
    /// it writes them (see [`IdTranslation`]).
    pub fn with_translation(out: &'a mut Vec<u8>, translation: IdTranslation) -> Self {
        Self {
            out,
            translation: Some(translation),
            cap: usize::MAX,
        }
    }

    /// The id translation this writer applies, if any.
    pub const fn translation(&self) -> Option<IdTranslation> {
        self.translation
    }

    /// Fails once `out` is past the cap of a [`Writer::capped`] writer. A stack asks after
    /// each component, so it stops one component past the cap at most.
    pub(crate) fn check_cap(&self) -> Result<()> {
        if self.out.len() > self.cap {
            return Err(Error::invalid("over the writer's cap"));
        }
        Ok(())
    }

    /// Raw bytes.
    pub fn bytes(&mut self, bytes: &[u8]) {
        self.out.extend_from_slice(bytes);
    }

    /// An unsigned byte.
    pub fn u8(&mut self, value: u8) {
        self.out.push(value);
    }

    /// A boolean.
    pub fn bool(&mut self, value: bool) {
        self.out.push(u8::from(value));
    }

    /// A big-endian int.
    pub fn i32(&mut self, value: i32) {
        self.bytes(&value.to_be_bytes());
    }

    /// A big-endian long.
    pub fn i64(&mut self, value: i64) {
        self.bytes(&value.to_be_bytes());
    }

    /// A big-endian float.
    pub fn f32(&mut self, value: f32) {
        self.bytes(&value.to_be_bytes());
    }

    /// A big-endian double.
    pub fn f64(&mut self, value: f64) {
        self.bytes(&value.to_be_bytes());
    }

    /// A `VarInt`.
    pub fn var_int(&mut self, value: i32) {
        let mut v = value.cast_unsigned();
        loop {
            #[allow(clippy::cast_possible_truncation)] // the low 7 bits
            let byte = (v & 0x7F) as u8;
            v >>= 7;
            if v == 0 {
                self.out.push(byte);
                return;
            }
            self.out.push(byte | 0x80);
        }
    }

    /// A `VarLong`.
    pub fn var_long(&mut self, value: i64) {
        let mut v = value.cast_unsigned();
        loop {
            #[allow(clippy::cast_possible_truncation)] // the low 7 bits
            let byte = (v & 0x7F) as u8;
            v >>= 7;
            if v == 0 {
                self.out.push(byte);
                return;
            }
            self.out.push(byte | 0x80);
        }
    }

    /// A length or count as a `VarInt`.
    pub fn length(&mut self, len: usize) -> Result<()> {
        let len = i32::try_from(len).map_err(|_| Error::invalid("length too large"))?;
        self.var_int(len);
        Ok(())
    }

    /// A UTF-8 string of at most `max` UTF-16 code units.
    pub fn string(&mut self, text: &str, max: usize) -> Result<()> {
        if text.encode_utf16().count() > max {
            return Err(Error::invalid(format!(
                "string is longer than allowed {max} characters"
            )));
        }
        self.length(text.len())?;
        self.bytes(text.as_bytes());
        Ok(())
    }

    /// An identifier.
    pub fn identifier(&mut self, id: &Identifier) -> Result<()> {
        self.string(id.as_str(), MAX_STRING)
    }

    /// A network NBT value.
    pub fn nbt(&mut self, tag: &Tag) -> Result<()> {
        plank_nbt::write_network(tag, self.out)
            .map_err(|e| Error::invalid(format!("cannot write NBT: {e}")))
    }

    /// Bytes written so far by the underlying buffer.
    pub fn len(&self) -> usize {
        self.out.len()
    }

    /// Whether nothing was written to the underlying buffer.
    pub fn is_empty(&self) -> bool {
        self.out.is_empty()
    }
}

// =============================================================================================
// Stream codecs
// =============================================================================================

/// A type with a stream codec of its own (vanilla `StreamCodec`).
pub trait Wire: Sized {
    /// Writes the value.
    fn write(&self, w: &mut Writer<'_>) -> Result<()>;
    /// Reads a value.
    fn read(r: &mut Reader<'_>) -> Result<Self>;
}

/// A stream codec for values of type `T`, used as a field marker by
/// [`wire_record!`](crate::wire_record) when a field's encoding is not its type's own (a `VarInt`
/// versus an `Int`, an optional, a list).
pub trait WireAs<T> {
    /// Writes the value.
    fn write(value: &T, w: &mut Writer<'_>) -> Result<()>;
    /// Reads a value.
    fn read(r: &mut Reader<'_>) -> Result<T>;
}

/// `VAR_INT`.
pub struct VarInt;
/// `INT`.
pub struct Int;
/// `VAR_LONG`.
pub struct VarLong;
/// `LONG`.
pub struct Long;
/// `FLOAT`.
pub struct Float;
/// `DOUBLE`.
pub struct Double;
/// `BOOL`.
pub struct Bool;
/// `STRING_UTF8` (32767 characters).
pub struct Str;
/// The type's own [`Wire`] codec.
pub struct Same;
/// `optional(M)`: a boolean then the value.
pub struct Opt<M>(PhantomData<M>);
/// `list(M)` / `list(M, MAX)`: a `VarInt` count then the elements.
pub struct List<M, const MAX: usize = { usize::MAX }>(PhantomData<M>);

macro_rules! simple_marker {
    ($($marker:ty => $ty:ty, $write:ident, $read:ident;)*) => {$(
        impl WireAs<$ty> for $marker {
            fn write(value: &$ty, w: &mut Writer<'_>) -> Result<()> {
                w.$write(*value);
                Ok(())
            }

            fn read(r: &mut Reader<'_>) -> Result<$ty> {
                r.$read()
            }
        }
    )*};
}

simple_marker! {
    VarInt => i32, var_int, var_int;
    Int => i32, i32, i32;
    VarLong => i64, var_long, var_long;
    Long => i64, i64, i64;
    Float => f32, f32, f32;
    Double => f64, f64, f64;
    Bool => bool, bool, bool;
}

impl WireAs<String> for Str {
    fn write(value: &String, w: &mut Writer<'_>) -> Result<()> {
        w.string(value, MAX_STRING)
    }

    fn read(r: &mut Reader<'_>) -> Result<String> {
        r.string(MAX_STRING)
    }
}

impl WireAs<Identifier> for Str {
    fn write(value: &Identifier, w: &mut Writer<'_>) -> Result<()> {
        w.identifier(value)
    }

    fn read(r: &mut Reader<'_>) -> Result<Identifier> {
        r.identifier()
    }
}

impl<T: Wire> WireAs<T> for Same {
    fn write(value: &T, w: &mut Writer<'_>) -> Result<()> {
        value.write(w)
    }

    fn read(r: &mut Reader<'_>) -> Result<T> {
        T::read(r)
    }
}

impl<T, M: WireAs<T>> WireAs<Option<T>> for Opt<M> {
    fn write(value: &Option<T>, w: &mut Writer<'_>) -> Result<()> {
        w.bool(value.is_some());
        if let Some(value) = value {
            M::write(value, w)?;
        }
        Ok(())
    }

    fn read(r: &mut Reader<'_>) -> Result<Option<T>> {
        if r.bool()? {
            M::read(r).map(Some)
        } else {
            Ok(None)
        }
    }
}

impl<T, M: WireAs<T>, const MAX: usize> WireAs<Vec<T>> for List<M, MAX> {
    fn write(value: &Vec<T>, w: &mut Writer<'_>) -> Result<()> {
        if value.len() > MAX {
            return Err(Error::invalid(format!(
                "{} elements exceed the limit of {MAX}",
                value.len()
            )));
        }
        w.length(value.len())?;
        for item in value {
            M::write(item, w)?;
        }
        Ok(())
    }

    fn read(r: &mut Reader<'_>) -> Result<Vec<T>> {
        let n = r.length()?;
        if n > MAX {
            return Err(Error::invalid(format!(
                "{n} elements exceed the limit of {MAX}"
            )));
        }
        crate::caps::elements(n)?;
        // Never trust the count for the allocation: each element takes at least one byte or
        // none (unit codecs), so cap the reservation.
        let mut items = Vec::with_capacity(n.min(r.remaining().len()).min(65_536));
        for _ in 0..n {
            items.push(M::read(r)?);
        }
        Ok(items)
    }
}

/// Implements [`Wire`] for a struct by writing its fields in order, each with a marker of
/// [`WireAs`] (vanilla `StreamCodec.composite`):
///
/// ```ignore
/// wire_record!(UseCooldown { seconds: Float, cooldown_group: Opt<Str> });
/// ```
#[macro_export]
macro_rules! wire_record {
    ($name:ident { $($field:ident : $marker:ty),* $(,)? }) => {
        impl $crate::wire::Wire for $name {
            fn write(&self, w: &mut $crate::wire::Writer<'_>) -> $crate::codec::Result<()> {
                $( <$marker as $crate::wire::WireAs<_>>::write(&self.$field, w)?; )*
                Ok(())
            }

            fn read(r: &mut $crate::wire::Reader<'_>) -> $crate::codec::Result<Self> {
                Ok(Self {
                    $( $field: <$marker as $crate::wire::WireAs<_>>::read(r)?, )*
                })
            }
        }
    };
}

// =============================================================================================
// Stacks across the protocol boundary
// =============================================================================================

/// Encodes a stack with vanilla `ItemStack.OPTIONAL_STREAM_CODEC` (the body of the protocol's
/// `EncodedStack`): `VarInt count` (0 for empty, nothing follows), `VarInt item` and the
/// component patch.
pub fn encode_optional_stack(stack: &ItemStack) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    write_optional_stack(stack, &mut Writer::new(&mut out))?;
    Ok(out)
}

/// [`encode_optional_stack`], giving up (`None`) on a stack of more than `cap` bytes.
pub fn encode_optional_stack_capped(stack: &ItemStack, cap: usize) -> Result<Option<Vec<u8>>> {
    let mut out = Vec::new();
    let written = write_optional_stack(stack, &mut Writer::capped(&mut out, cap));
    if out.len() > cap {
        return Ok(None);
    }
    written.map(|()| Some(out))
}

/// Writes a stack with `OPTIONAL_STREAM_CODEC`.
pub fn write_optional_stack(stack: &ItemStack, w: &mut Writer<'_>) -> Result<()> {
    if stack.is_empty() {
        w.var_int(0);
        return Ok(());
    }
    w.var_int(stack.count());
    w.var_int(i32::from(stack.item().raw()));
    stack.patch().write_wire(w)
}

/// Reads a stack written with `OPTIONAL_STREAM_CODEC` (the patch is normalised against the
/// item's defaults, like vanilla's stack constructor).
pub fn read_optional_stack(r: &mut Reader<'_>) -> Result<ItemStack> {
    let count = r.var_int()?;
    if count <= 0 {
        return Ok(ItemStack::EMPTY);
    }
    let item = crate::stack::ItemId::read_wire(r)?;
    let patch = crate::patch::ComponentPatch::read_wire(r)?;
    Ok(ItemStack::new(item, count, patch))
}

/// Decodes a whole buffer holding one `OPTIONAL_STREAM_CODEC` stack.
pub fn decode_optional_stack(bytes: &[u8]) -> Result<ItemStack> {
    let mut r = Reader::new(bytes);
    let stack = read_optional_stack(&mut r)?;
    if !r.is_empty() {
        return Err(Error::invalid(format!(
            "{} bytes left after the stack",
            r.remaining().len()
        )));
    }
    Ok(stack)
}

/// The structural decode of a serverbound untrusted stack (`DelimitedStack` in
/// `plank-protocol`): every added component value is length-prefixed on the wire, so the
/// protocol layer can split it without knowing the component schemas.
#[derive(Debug, Clone, Copy, Default)]
pub struct DelimitedStackRef<'a> {
    /// Stack size; `<= 0` is the empty stack.
    pub count: i32,
    /// Raw item id.
    pub item: i32,
    /// Added components: `(type id, value bytes)`.
    pub added: &'a [(i32, &'a [u8])],
    /// Removed component type ids.
    pub removed: &'a [i32],
}

/// Decodes a `DelimitedStack` into a stack (no creative validation; see
/// [`crate::creative::validate_creative_stack`] for the full D20 check). Every added value must
/// consume exactly its length.
pub fn decode_delimited_stack(stack: &DelimitedStackRef<'_>) -> Result<ItemStack> {
    if stack.count <= 0 {
        return Ok(ItemStack::EMPTY);
    }
    let item = crate::stack::ItemId::from_wire_id(stack.item)?;
    let patch = crate::patch::ComponentPatch::from_delimited(stack.added, stack.removed)?;
    Ok(ItemStack::new(item, stack.count, patch))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn var_ints_round_trip() {
        for value in [
            0,
            1,
            127,
            128,
            255,
            25565,
            2_097_151,
            i32::MAX,
            -1,
            i32::MIN,
        ] {
            let mut out = Vec::new();
            Writer::new(&mut out).var_int(value);
            let mut r = Reader::new(&out);
            assert_eq!(r.var_int().ok(), Some(value));
            assert!(r.is_empty());
        }
        let mut out = Vec::new();
        Writer::new(&mut out).var_int(-1);
        assert_eq!(out, [0xFF, 0xFF, 0xFF, 0xFF, 0x0F]);
        assert!(Reader::new(&[0xFF; 6]).var_int().is_err());
    }

    #[test]
    #[allow(
        clippy::disallowed_methods,
        reason = "the owner's form is what is under test"
    )]
    fn a_stack_over_the_cap_is_not_built_past_it() {
        use plank_nbt::{Compound, Tag};

        const PAGE: usize = 8 * 1024;
        const CAP: usize = 64 * 1024;
        plank_mojang::testing::install_registries().expect("official server jar");
        let paper = Compound::new()
            .with("id", "minecraft:paper")
            .with("count", 1)
            .with(
                "components",
                Compound::new().with(
                    "minecraft:custom_data",
                    Compound::new().with("page", "x".repeat(PAGE).as_str()),
                ),
            );
        let slots: Vec<Tag> = (0..27)
            .map(|slot| {
                Tag::Compound(
                    Compound::new()
                        .with("slot", slot)
                        .with("item", paper.clone()),
                )
            })
            .collect();
        let shulker = Compound::new()
            .with("id", "minecraft:shulker_box")
            .with("count", 1)
            .with(
                "components",
                Compound::new().with("minecraft:container", Tag::List(slots)),
            );
        let shulker = ItemStack::from_nbt(&shulker).unwrap();
        let whole = encode_optional_stack(&shulker).unwrap();
        assert!(whole.len() > 27 * PAGE);
        assert_eq!(encode_optional_stack_capped(&shulker, CAP).unwrap(), None);
        assert_eq!(
            encode_optional_stack_capped(&shulker, whole.len()).unwrap(),
            Some(whole)
        );
        let mut out = Vec::new();
        assert!(write_optional_stack(&shulker, &mut Writer::capped(&mut out, CAP)).is_err());
        // The writer gives up at the component that passes the cap.
        assert!(out.len() < CAP + 2 * PAGE, "built {} bytes", out.len());
    }

    #[test]
    fn strings_are_bounded() {
        let mut out = Vec::new();
        assert!(Writer::new(&mut out).string("hello", 5).is_ok());
        assert_eq!(Reader::new(&out).string(5).ok().as_deref(), Some("hello"));
        assert!(Reader::new(&out).string(4).is_err());
    }

    #[test]
    fn network_nbt_fails_during_decode_at_the_quota() {
        // A list of a million empty compounds is refused by the decoder itself (the
        // message names the quota it refused at), not by a size check after the list
        // was built.
        let count: i32 = 1_000_000;
        let mut bytes = vec![9, 10];
        bytes.extend_from_slice(&count.to_be_bytes());
        bytes.resize(bytes.len() + 1_000_000, 0);
        let error = Reader::new(&bytes)
            .nbt()
            .expect_err("oversized network NBT");
        assert!(
            error
                .message()
                .contains("decoding it needs more than 2097152 bytes"),
            "unexpected refusal: {}",
            error.message()
        );
    }

    #[test]
    fn nbt_quota_counts_estimated_heap() {
        let big = Tag::ByteArray(vec![0; NBT_QUOTA]);
        let mut out = Vec::new();
        assert!(Writer::new(&mut out).nbt(&big).is_ok());
        assert!(Reader::new(&out).nbt().is_err());
        let small = Tag::ByteArray(vec![0; 16]);
        let mut out = Vec::new();
        assert!(Writer::new(&mut out).nbt(&small).is_ok());
        assert_eq!(Reader::new(&out).nbt().ok(), Some(Some(small)));
    }
}
