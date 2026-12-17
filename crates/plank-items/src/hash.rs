//! CRC32C component hashes compared with the client's hashed stacks (D18).
//!
//! The client sends `container_click` with *hashed* stacks: per added component a 32-bit hash of
//! the value encoded with its persistent codec into a hashing ops target (vanilla's `HashOps`).
//! [`HashOps`] is that target for Plank's [`Ops`] trait:
//!
//! * every value is hashed from a type tag byte followed by its payload; multi-byte numbers are
//!   fed **little-endian** (`01` empty, `02`/`03` map, `04`/`05` list, `06`..`0B` byte, short,
//!   int, long, float, double, `0C` string as UTF-16 length + code units, `0D` boolean,
//!   `0E`/`0F`, `10`/`11`, `12`/`13` byte, int and long arrays);
//! * a nested value contributes the four bytes of its own hash (little-endian);
//! * map entries are sorted by key hash, then value hash, both compared as unsigned 32-bit
//!   values; lists keep their order.
//!
//! The hash function is CRC32C (Castagnoli, reflected polynomial `0x82F63B78`, initial value and
//! final xor `0xFFFFFFFF`), implemented here with a 256-entry table: the `crc32c` crate is not
//! available offline, and the table form is small and fast enough for the per-holder cache.
//!
//! A component Plank cannot hash (a value kept raw, see [`crate::raw::Dyn`]) makes
//! [`component_hash`] return `None`; the caller then treats the remote slot as "differs", so the
//! server resends it and the client heals.

use std::borrow::Cow;

use crate::components::{ComponentType, ComponentValue};
use crate::ops::{Number, Ops, View};
use crate::registry::{Holder, LegacyDirect};
use crate::stack::ItemStack;

// =============================================================================================
// CRC32C
// =============================================================================================

/// The reflected Castagnoli polynomial.
const POLY: u32 = 0x82F6_3B78;

/// The byte-at-a-time lookup table, built at compile time.
const TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        #[allow(clippy::cast_possible_truncation)] // i < 256
        let mut crc = i as u32;
        let mut bit = 0;
        while bit < 8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ POLY
            } else {
                crc >> 1
            };
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
};

/// A streaming CRC32C hasher.
#[derive(Debug, Clone, Copy)]
pub struct Crc32c {
    state: u32,
}

impl Default for Crc32c {
    fn default() -> Self {
        Self::new()
    }
}

impl Crc32c {
    /// A fresh hasher.
    pub const fn new() -> Self {
        Self { state: 0xFFFF_FFFF }
    }

    /// Feeds bytes.
    pub fn update(&mut self, bytes: &[u8]) {
        let mut crc = self.state;
        for &byte in bytes {
            crc = TABLE[((crc ^ u32::from(byte)) & 0xFF) as usize] ^ (crc >> 8);
        }
        self.state = crc;
    }

    /// Feeds one byte.
    pub fn byte(&mut self, byte: u8) {
        self.update(&[byte]);
    }

    /// The checksum of everything fed so far.
    pub const fn finish(&self) -> u32 {
        self.state ^ 0xFFFF_FFFF
    }
}

/// The CRC32C checksum of `bytes`.
pub fn crc32c(bytes: &[u8]) -> u32 {
    let mut hasher = Crc32c::new();
    hasher.update(bytes);
    hasher.finish()
}

// =============================================================================================
// Hash ops
// =============================================================================================

const TAG_EMPTY: u8 = 1;
const TAG_MAP_START: u8 = 2;
const TAG_MAP_END: u8 = 3;
const TAG_LIST_START: u8 = 4;
const TAG_LIST_END: u8 = 5;
const TAG_BYTE: u8 = 6;
const TAG_SHORT: u8 = 7;
const TAG_INT: u8 = 8;
const TAG_LONG: u8 = 9;
const TAG_FLOAT: u8 = 10;
const TAG_DOUBLE: u8 = 11;
const TAG_STRING: u8 = 12;
const TAG_BOOLEAN: u8 = 13;
const TAG_BYTE_ARRAY_START: u8 = 14;
const TAG_BYTE_ARRAY_END: u8 = 15;
const TAG_INT_ARRAY_START: u8 = 16;
const TAG_INT_ARRAY_END: u8 = 17;
const TAG_LONG_ARRAY_START: u8 = 18;
const TAG_LONG_ARRAY_END: u8 = 19;

/// The hashing ops target: values are 32-bit CRC32C hashes. Write-only (decoding is not
/// supported, like vanilla's).
#[derive(Debug, Clone, Copy, Default)]
pub struct HashOps;

impl HashOps {
    fn tagged(tag: u8, payload: &[u8]) -> u32 {
        let mut hasher = Crc32c::new();
        hasher.byte(tag);
        hasher.update(payload);
        hasher.finish()
    }

    /// The hash of the "empty" value (no value at all).
    pub fn empty() -> u32 {
        crc32c(&[TAG_EMPTY])
    }
}

impl Ops for HashOps {
    type Value = u32;

    fn create_bool(&self, value: bool) -> u32 {
        crc32c(&[TAG_BOOLEAN, u8::from(value)])
    }

    fn create_byte(&self, value: i8) -> u32 {
        Self::tagged(TAG_BYTE, &value.to_le_bytes())
    }

    fn create_short(&self, value: i16) -> u32 {
        Self::tagged(TAG_SHORT, &value.to_le_bytes())
    }

    fn create_int(&self, value: i32) -> u32 {
        Self::tagged(TAG_INT, &value.to_le_bytes())
    }

    fn create_long(&self, value: i64) -> u32 {
        Self::tagged(TAG_LONG, &value.to_le_bytes())
    }

    fn create_float(&self, value: f32) -> u32 {
        Self::tagged(TAG_FLOAT, &value.to_bits().to_le_bytes())
    }

    fn create_double(&self, value: f64) -> u32 {
        Self::tagged(TAG_DOUBLE, &value.to_bits().to_le_bytes())
    }

    fn create_string(&self, value: &str) -> u32 {
        let mut hasher = Crc32c::new();
        hasher.byte(TAG_STRING);
        // Java's `String.length()`: the number of UTF-16 code units.
        let length = i32::try_from(value.encode_utf16().count()).unwrap_or(i32::MAX);
        hasher.update(&length.to_le_bytes());
        for unit in value.encode_utf16() {
            hasher.update(&unit.to_le_bytes());
        }
        hasher.finish()
    }

    fn create_list(&self, items: Vec<u32>) -> u32 {
        let mut hasher = Crc32c::new();
        hasher.byte(TAG_LIST_START);
        for item in items {
            hasher.update(&item.to_le_bytes());
        }
        hasher.byte(TAG_LIST_END);
        hasher.finish()
    }

    fn create_map(&self, entries: Vec<(String, u32)>) -> u32 {
        let mut pairs: Vec<(u32, u32)> = entries
            .into_iter()
            .map(|(key, value)| (self.create_string(&key), value))
            .collect();
        pairs.sort_unstable();
        let mut hasher = Crc32c::new();
        hasher.byte(TAG_MAP_START);
        for (key, value) in pairs {
            hasher.update(&key.to_le_bytes());
            hasher.update(&value.to_le_bytes());
        }
        hasher.byte(TAG_MAP_END);
        hasher.finish()
    }

    fn create_byte_array(&self, values: Vec<i8>) -> u32 {
        let mut hasher = Crc32c::new();
        hasher.byte(TAG_BYTE_ARRAY_START);
        for value in values {
            hasher.update(&value.to_le_bytes());
        }
        hasher.byte(TAG_BYTE_ARRAY_END);
        hasher.finish()
    }

    fn create_int_array(&self, values: Vec<i32>) -> u32 {
        let mut hasher = Crc32c::new();
        hasher.byte(TAG_INT_ARRAY_START);
        for value in values {
            hasher.update(&value.to_le_bytes());
        }
        hasher.byte(TAG_INT_ARRAY_END);
        hasher.finish()
    }

    fn create_long_array(&self, values: Vec<i64>) -> u32 {
        let mut hasher = Crc32c::new();
        hasher.byte(TAG_LONG_ARRAY_START);
        for value in values {
            hasher.update(&value.to_le_bytes());
        }
        hasher.byte(TAG_LONG_ARRAY_END);
        hasher.finish()
    }

    fn view<'a>(&self, _value: &'a u32) -> View<'a, u32> {
        View::Unsupported
    }

    fn requires_typed(&self) -> bool {
        true
    }
}

/// Hashes a numeric value the way `HashOps.createNumeric` does.
pub fn hash_number(number: Number) -> u32 {
    let ops = HashOps;
    match number {
        Number::Byte(v) => ops.create_byte(v),
        Number::Short(v) => ops.create_short(v),
        Number::Int(v) => ops.create_int(v),
        Number::Long(v) => ops.create_long(v),
        Number::Float(v) => ops.create_float(v),
        Number::Double(v) => ops.create_double(v),
    }
}

/// The hash the client computes for one added component of a stack: the value encoded with the
/// component's persistent codec into [`HashOps`], as a Java `int`.
///
/// `None` when Plank cannot hash the value (a transient type, which vanilla cannot hash either,
/// or a value kept raw); the caller then treats the remote slot as different.
pub fn component_hash(ty: ComponentType, value: &ComponentValue) -> Option<i32> {
    if ty.is_transient() {
        return None;
    }
    value.encode(ty, &HashOps).ok().map(u32::cast_signed)
}

/// Every hash an equal component value may report from a client: the canonical form's first,
/// then the forms a client of another version holds it in.
///
/// A hash is calculated over the value's *persistent* codec, so registry references hash as
/// their name string, not their id. Values shared by both versions therefore hash the same;
/// the one exception is the canonical direct silence, which a 26.3 client still knows as the
/// `minecraft:intentionally_empty` registry entry and hashes as that identifier.
pub fn component_hashes(ty: ComponentType, value: &ComponentValue) -> Vec<i32> {
    let mut hashes = Vec::new();
    if let Some(hash) = component_hash(ty, value) {
        hashes.push(hash);
    }
    if let ComponentValue::Sound(holder) = value
        && let Holder::Direct(direct) = &**holder
        && let Some(entry) = direct.legacy_entry()
    {
        hashes.push(HashOps.create_string(entry).cast_signed());
    }
    hashes
}

/// A small per-holder cache of component hashes, like vanilla's per-player 256-entry cache.
/// Keys compare by value, so equal components share an entry.
#[derive(Debug, Default)]
pub struct HashCache {
    entries: Vec<(ComponentType, ComponentValue, Vec<i32>)>,
}

impl HashCache {
    /// Maximum number of cached entries; the oldest entry is evicted first.
    pub const CAPACITY: usize = 256;

    /// A new, empty cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// The hashes of `value` (see [`component_hashes`]), cached: the canonical form's first.
    pub fn hashes(&mut self, ty: ComponentType, value: &ComponentValue) -> &[i32] {
        if let Some(index) = self
            .entries
            .iter()
            .position(|(t, v, _)| *t == ty && v == value)
        {
            return &self.entries[index].2;
        }
        let hashes = component_hashes(ty, value);
        if self.entries.len() == Self::CAPACITY {
            self.entries.remove(0);
        }
        self.entries.push((ty, value.clone(), hashes));
        &self.entries[self.entries.len() - 1].2
    }
}

/// What the client sent for one slot of `container_click` (vanilla `HashedStack`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HashedStackRef<'a> {
    /// Raw item id (`minecraft:item` network id); ignored when `count` is 0.
    pub item: i32,
    /// Stack size; 0 for an empty (absent) stack.
    pub count: i32,
    /// Added components: `(component type id, hash)`.
    pub added: Cow<'a, [(i32, i32)]>,
    /// Removed component type ids.
    pub removed: Cow<'a, [i32]>,
}

/// Whether the client's hashed view of a slot matches the server's stack (vanilla
/// `HashedStack.ActualItem.matches`): same item, count, removed set and number of added
/// entries, and every added component of the server's patch has an entry with an equal hash.
/// A component Plank cannot hash never matches.
pub fn matches_hashed(
    stack: &ItemStack,
    hashed: &HashedStackRef<'_>,
    cache: &mut HashCache,
) -> bool {
    if stack.is_empty() || hashed.count <= 0 {
        return stack.is_empty() && hashed.count <= 0;
    }
    if i32::from(stack.item().raw()) != hashed.item || stack.count() != hashed.count {
        return false;
    }
    let patch = stack.patch();
    let mut removed: Vec<i32> = patch.removed().map(|ty| i32::from(ty.raw())).collect();
    removed.sort_unstable();
    let mut client_removed = hashed.removed.to_vec();
    client_removed.sort_unstable();
    client_removed.dedup();
    if removed != client_removed {
        return false;
    }
    let added: Vec<_> = patch.added().collect();
    if added.len() != hashed.added.len() {
        return false;
    }
    added.into_iter().all(|(ty, value)| {
        let hashes = cache.hashes(ty, value);
        if hashes.is_empty() {
            return false;
        }
        hashed
            .added
            .iter()
            .any(|&(id, h)| id == i32::from(ty.raw()) && hashes.contains(&h))
    })
}

/// The hashed form of a stack, as a client holding it would send it (used by the testkit's
/// scripted client). `None` when a component cannot be hashed.
pub fn hash_stack(stack: &ItemStack) -> Option<HashedStackRef<'static>> {
    if stack.is_empty() {
        return Some(HashedStackRef::default());
    }
    let added = stack
        .patch()
        .added()
        .map(|(ty, value)| component_hash(ty, value).map(|h| (i32::from(ty.raw()), h)))
        .collect::<Option<Vec<_>>>()?;
    Some(HashedStackRef {
        item: i32::from(stack.item().raw()),
        count: stack.count(),
        added: Cow::Owned(added),
        removed: Cow::Owned(
            stack
                .patch()
                .removed()
                .map(|ty| i32::from(ty.raw()))
                .collect(),
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc32c_check_value() {
        assert_eq!(crc32c(b"123456789"), 0xE306_9283);
        assert_eq!(crc32c(b""), 0);
        assert_eq!(crc32c(&[0u8; 32]), 0x8A91_36AA);
        assert_eq!(crc32c(&[0xFFu8; 32]), 0x62A8_AB43);
        // Streaming in pieces gives the same result.
        let mut hasher = Crc32c::new();
        hasher.update(b"1234");
        hasher.update(b"56789");
        assert_eq!(hasher.finish(), 0xE306_9283);
    }

    #[test]
    fn primitive_hash_vectors() {
        let ops = HashOps;
        // Each primitive hashes its tag byte and little-endian payload.
        assert_eq!(ops.create_int(1), crc32c(&[8, 1, 0, 0, 0]));
        assert_eq!(ops.create_int(-1), crc32c(&[8, 0xFF, 0xFF, 0xFF, 0xFF]));
        assert_eq!(ops.create_byte(5), crc32c(&[6, 5]));
        assert_eq!(ops.create_short(0x0102), crc32c(&[7, 2, 1]));
        assert_eq!(
            ops.create_long(0x0102_0304_0506_0708),
            crc32c(&[9, 8, 7, 6, 5, 4, 3, 2, 1])
        );
        assert_eq!(ops.create_float(1.0), crc32c(&[10, 0, 0, 0x80, 0x3F]));
        assert_eq!(
            ops.create_double(1.0),
            crc32c(&[11, 0, 0, 0, 0, 0, 0, 0xF0, 0x3F])
        );
        assert_eq!(ops.create_bool(true), crc32c(&[13, 1]));
        assert_eq!(ops.create_bool(false), crc32c(&[13, 0]));
        // Strings: tag, UTF-16 length (int LE), code units LE.
        assert_eq!(
            ops.create_string("ab"),
            crc32c(&[12, 2, 0, 0, 0, b'a', 0, b'b', 0])
        );
        // A supplementary character is two UTF-16 units.
        assert_eq!(
            ops.create_string("\u{1F600}"),
            crc32c(&[12, 2, 0, 0, 0, 0x3D, 0xD8, 0x00, 0xDE])
        );
        assert_eq!(HashOps::empty(), crc32c(&[1]));
    }

    #[test]
    fn container_hash_vectors() {
        let ops = HashOps;
        // Empty map and list.
        assert_eq!(ops.create_map(Vec::new()), crc32c(&[2, 3]));
        assert_eq!(ops.create_list(Vec::new()), crc32c(&[4, 5]));
        let one = ops.create_int(1);
        let two = ops.create_int(2);
        let mut expected = vec![4];
        expected.extend(one.to_le_bytes());
        expected.extend(two.to_le_bytes());
        expected.push(5);
        assert_eq!(ops.create_list(vec![one, two]), crc32c(&expected));
        // Lists keep their order.
        assert_ne!(
            ops.create_list(vec![one, two]),
            ops.create_list(vec![two, one])
        );
        // Maps sort entries by (key hash, value hash), unsigned.
        let a = ops.create_map(vec![("a".into(), one), ("b".into(), two)]);
        let b = ops.create_map(vec![("b".into(), two), ("a".into(), one)]);
        assert_eq!(a, b);
        let (ka, kb) = (ops.create_string("a"), ops.create_string("b"));
        let mut entries = [(ka, one), (kb, two)];
        entries.sort_unstable();
        let mut expected = vec![2];
        for (k, v) in entries {
            expected.extend(k.to_le_bytes());
            expected.extend(v.to_le_bytes());
        }
        expected.push(3);
        assert_eq!(a, crc32c(&expected));
        // Arrays.
        assert_eq!(
            ops.create_byte_array(vec![1, -1]),
            crc32c(&[14, 1, 0xFF, 15])
        );
        assert_eq!(ops.create_int_array(vec![1]), crc32c(&[16, 1, 0, 0, 0, 17]));
        assert_eq!(
            ops.create_long_array(vec![1]),
            crc32c(&[18, 1, 0, 0, 0, 0, 0, 0, 0, 19])
        );
    }

    #[test]
    fn unit_components_hash_as_empty_maps() {
        assert_eq!(
            component_hash(ComponentType::UNBREAKABLE, &ComponentValue::Unit),
            Some(crc32c(&[2, 3]).cast_signed())
        );
        assert_eq!(
            component_hash(ComponentType::DAMAGE, &ComponentValue::Int(3)),
            Some(crc32c(&[8, 3, 0, 0, 0]).cast_signed())
        );
        assert_eq!(
            component_hash(ComponentType::CREATIVE_SLOT_LOCK, &ComponentValue::Unit),
            None
        );
    }
}
