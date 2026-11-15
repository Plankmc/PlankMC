//! Ordered NBT compounds.

use indexmap::IndexMap;

use crate::Tag;

/// An NBT compound: string keys mapped to values, iterated in insertion order.
///
/// Insertion order makes Plank's output deterministic. Note that vanilla stores compounds in a
/// `HashMap`, so byte-for-byte comparisons against vanilla must compare NBT semantically when
/// a compound has more than one key.
///
/// # Typed getters
///
/// Saved data is read through two families of getters that mirror vanilla's `CompoundTag`:
///
/// * **Lenient numeric getters** ([`byte`](Self::byte), [`short`](Self::short),
///   [`int`](Self::int), [`long`](Self::long), [`float`](Self::float),
///   [`double`](Self::double), [`boolean`](Self::boolean)) accept a value of *any* numeric type
///   and convert it with Java's semantics (see [`Tag::to_int`] and friends), like
///   `CompoundTag.getInt` does. Hand-edited or third-party files often store `DataVersion`,
///   positions or flags with an unexpected numeric type, and vanilla reads them anyway.
/// * **Strict getters** ([`string`](Self::string), [`compound`](Self::compound),
///   [`list`](Self::list), the array getters) return a value only when the stored tag has
///   exactly that type, like `CompoundTag.getString`/`getList`/`getLongArray`.
///
/// Every getter returns `None` for a missing key and never panics.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Compound(IndexMap<String, Tag>);

impl Compound {
    /// An empty compound.
    pub fn new() -> Self {
        Self::default()
    }

    /// Inserts a value, replacing (in place) any previous value for the key.
    pub fn insert(&mut self, key: impl Into<String>, value: impl Into<Tag>) -> &mut Self {
        self.0.insert(key.into(), value.into());
        self
    }

    /// Builder-style [`Compound::insert`].
    #[must_use]
    pub fn with(mut self, key: impl Into<String>, value: impl Into<Tag>) -> Self {
        self.insert(key, value);
        self
    }

    /// Looks up a value.
    pub fn get(&self, key: &str) -> Option<&Tag> {
        self.0.get(key)
    }

    /// Looks up a value for in-place modification (its position is unchanged).
    pub fn get_mut(&mut self, key: &str) -> Option<&mut Tag> {
        self.0.get_mut(key)
    }

    /// Whether the key is present, whatever the type of its value.
    pub fn contains_key(&self, key: &str) -> bool {
        self.0.contains_key(key)
    }

    /// Removes a value, keeping the order of the remaining keys.
    pub fn remove(&mut self, key: &str) -> Option<Tag> {
        self.0.shift_remove(key)
    }

    /// Keeps only the entries for which `keep` returns `true`, preserving their order.
    pub fn retain(&mut self, mut keep: impl FnMut(&str, &mut Tag) -> bool) {
        self.0.retain(|key, value| keep(key, value));
    }

    /// The compound stored under `key`, created empty when the key is missing.
    ///
    /// A value of another type is replaced by an empty compound **in place**, so the key keeps
    /// its position: this is for writers that own a nested compound (for example `abilities`
    /// in player data) and must keep every other key of the document where it was.
    pub fn compound_entry(&mut self, key: &str) -> &mut Compound {
        let slot = self
            .0
            .entry(key.to_owned())
            .or_insert_with(|| Tag::Compound(Compound::new()));
        if !matches!(slot, Tag::Compound(_)) {
            *slot = Tag::Compound(Compound::new());
        }
        match slot {
            Tag::Compound(compound) => compound,
            // The slot was made a compound just above; NLL cannot express the early return.
            _ => unreachable!("compound_entry stores a compound before returning it"),
        }
    }

    /// Number of entries.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether the compound has no entries.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Iterates over entries in insertion order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &Tag)> {
        self.0.iter().map(|(k, v)| (k.as_str(), v))
    }

    // --- lenient numeric getters (vanilla `CompoundTag.getXxx` over `NumericTag`) -------------

    /// Any numeric value as a byte (Java narrowing); see [`Tag::to_byte`].
    pub fn byte(&self, key: &str) -> Option<i8> {
        self.get(key).and_then(Tag::to_byte)
    }

    /// Any numeric value as a short (Java narrowing); see [`Tag::to_short`].
    pub fn short(&self, key: &str) -> Option<i16> {
        self.get(key).and_then(Tag::to_short)
    }

    /// Any numeric value as an int (Java narrowing, floats floored); see [`Tag::to_int`].
    pub fn int(&self, key: &str) -> Option<i32> {
        self.get(key).and_then(Tag::to_int)
    }

    /// Any numeric value as a long; see [`Tag::to_long`].
    pub fn long(&self, key: &str) -> Option<i64> {
        self.get(key).and_then(Tag::to_long)
    }

    /// Any numeric value as a float; see [`Tag::to_float`].
    pub fn float(&self, key: &str) -> Option<f32> {
        self.get(key).and_then(Tag::to_float)
    }

    /// Any numeric value as a double; see [`Tag::to_double`].
    pub fn double(&self, key: &str) -> Option<f64> {
        self.get(key).and_then(Tag::to_double)
    }

    /// Any numeric value as a boolean (`byte != 0`); see [`Tag::to_bool`].
    pub fn boolean(&self, key: &str) -> Option<bool> {
        self.get(key).and_then(Tag::to_bool)
    }

    // --- strict getters ------------------------------------------------------------------------

    /// The value if it is a `String`.
    pub fn string(&self, key: &str) -> Option<&str> {
        self.get(key).and_then(Tag::as_str)
    }

    /// The value if it is a `Compound`.
    pub fn compound(&self, key: &str) -> Option<&Compound> {
        self.get(key).and_then(Tag::as_compound)
    }

    /// The value if it is a `Compound`, for in-place modification.
    pub fn compound_mut(&mut self, key: &str) -> Option<&mut Compound> {
        match self.0.get_mut(key) {
            Some(Tag::Compound(compound)) => Some(compound),
            _ => None,
        }
    }

    /// The elements if the value is a `List`.
    pub fn list(&self, key: &str) -> Option<&[Tag]> {
        match self.get(key) {
            Some(Tag::List(items)) => Some(items),
            _ => None,
        }
    }

    /// The values if the value is a `LongArray`.
    pub fn long_array(&self, key: &str) -> Option<&[i64]> {
        match self.get(key) {
            Some(Tag::LongArray(values)) => Some(values),
            _ => None,
        }
    }

    /// The values if the value is an `IntArray`.
    pub fn int_array(&self, key: &str) -> Option<&[i32]> {
        match self.get(key) {
            Some(Tag::IntArray(values)) => Some(values),
            _ => None,
        }
    }

    /// The values if the value is a `ByteArray`.
    pub fn byte_array(&self, key: &str) -> Option<&[i8]> {
        match self.get(key) {
            Some(Tag::ByteArray(values)) => Some(values),
            _ => None,
        }
    }

    /// The value as numbers, if it is a numeric collection: a `List` whose elements are all
    /// numeric (any numeric type, even mixed), or a `ByteArray`, `IntArray` or `LongArray`.
    ///
    /// This is how vanilla's codecs read vectors such as a player's `Pos`, `Rotation` and
    /// `Motion` (`Vec3.CODEC` over `NbtOps`, which streams any collection tag), so a `Pos`
    /// stored as a list of floats or as an int array still loads. Each element converts with
    /// [`Tag::to_double`]. A list with any non-numeric element gives `None`; callers check the
    /// element count themselves.
    pub fn numbers(&self, key: &str) -> Option<Vec<f64>> {
        match self.get(key)? {
            Tag::List(items) => items.iter().map(Tag::to_double).collect(),
            Tag::ByteArray(values) => Some(values.iter().map(|&v| f64::from(v)).collect()),
            Tag::IntArray(values) => Some(values.iter().map(|&v| f64::from(v)).collect()),
            #[allow(clippy::cast_precision_loss)] // Java's `(double) long`
            Tag::LongArray(values) => Some(values.iter().map(|&v| v as f64).collect()),
            _ => None,
        }
    }
}

impl FromIterator<(String, Tag)> for Compound {
    fn from_iter<I: IntoIterator<Item = (String, Tag)>>(iter: I) -> Self {
        Self(iter.into_iter().collect())
    }
}

impl<'a> IntoIterator for &'a Compound {
    type Item = (&'a String, &'a Tag);
    type IntoIter = indexmap::map::Iter<'a, String, Tag>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn numbers_doc() -> Compound {
        Compound::new()
            .with("b", 1i8)
            .with("s", -1i16)
            .with("i300", 300i32)
            .with("i256", 256i32)
            .with("l", 0x1_0000_0001i64)
            .with("lneg", -0x1_0000_0001i64)
            .with("f", -1.5f32)
            .with("fbig", 3.0e10f32)
            .with("fnan", f32::NAN)
            .with("f300", 300.7f32)
            .with("d", -1.5f64)
            .with("dbig", 1.0e300f64)
            .with("dnan", f64::NAN)
            .with("dninf", f64::NEG_INFINITY)
            .with("dprec", 0.1f64)
            .with("str", "5")
            .with("list", Tag::List(vec![]))
    }

    #[test]
    fn integer_narrowing_keeps_low_bits_like_java() {
        let c = numbers_doc();
        assert_eq!(c.int("l"), Some(1)); // (int) 0x1_0000_0001L
        assert_eq!(c.int("lneg"), Some(-1));
        assert_eq!(c.byte("i300"), Some(44)); // (byte) (300 & 0xFF)
        assert_eq!(c.short("l"), Some(1));
        assert_eq!(c.int("s"), Some(-1)); // sign extension
        assert_eq!(c.long("s"), Some(-1));
        assert_eq!(c.long("b"), Some(1));
        assert_eq!(c.short("b"), Some(1));
        assert_eq!(c.byte("b"), Some(1));
    }

    #[test]
    fn floats_floor_then_saturate_and_nan_is_zero() {
        let c = numbers_doc();
        assert_eq!(c.int("f"), Some(-2)); // Mth.floor(-1.5f)
        assert_eq!(c.int("d"), Some(-2));
        assert_eq!(c.long("d"), Some(-2)); // (long) Math.floor(-1.5)
        assert_eq!(c.long("f"), Some(-1)); // FloatTag.longValue is (long) v: truncation
        assert_eq!(c.int("fbig"), Some(i32::MAX));
        assert_eq!(c.long("dbig"), Some(i64::MAX));
        assert_eq!(c.int("dninf"), Some(i32::MIN));
        assert_eq!(c.int("fnan"), Some(0));
        assert_eq!(c.long("fnan"), Some(0));
        assert_eq!(c.int("dnan"), Some(0));
        assert_eq!(c.long("dnan"), Some(0));
        assert_eq!(c.byte("f300"), Some(44)); // floor 300, then & 0xFF
        assert_eq!(c.short("fbig"), Some(-1)); // (short) (Integer.MAX_VALUE & 0xFFFF)
    }

    #[test]
    fn conversions_to_floating_point_round_like_java() {
        let c = numbers_doc();
        assert_eq!(c.float("dprec"), Some(0.1f32));
        assert_eq!(c.double("f"), Some(-1.5));
        assert_eq!(c.double("i300"), Some(300.0));
        assert_eq!(c.float("l"), Some(4_294_967_296.0));
        assert!(c.double("fnan").is_some_and(f64::is_nan));
    }

    #[test]
    fn boolean_is_byte_value_not_zero() {
        let c = numbers_doc();
        assert_eq!(c.boolean("b"), Some(true));
        assert_eq!(c.boolean("i256"), Some(false)); // (byte) 256 == 0
        assert_eq!(c.boolean("i300"), Some(true));
        assert_eq!(c.boolean("dnan"), Some(false));
    }

    #[test]
    fn lenient_getters_reject_non_numeric_and_missing() {
        let c = numbers_doc();
        for key in ["str", "list", "missing"] {
            assert_eq!(c.byte(key), None);
            assert_eq!(c.short(key), None);
            assert_eq!(c.int(key), None);
            assert_eq!(c.long(key), None);
            assert_eq!(c.float(key), None);
            assert_eq!(c.double(key), None);
            assert_eq!(c.boolean(key), None);
        }
    }

    #[test]
    fn strict_getters_need_the_exact_type() {
        let c = Compound::new()
            .with("s", "text")
            .with("c", Compound::new().with("a", 1i32))
            .with("l", Tag::List(vec![Tag::Int(1)]))
            .with("la", vec![1i64, 2])
            .with("ia", vec![1i32, 2])
            .with("ba", Tag::ByteArray(vec![1, 2]))
            .with("i", 1i32);
        assert_eq!(c.string("s"), Some("text"));
        assert_eq!(c.compound("c").and_then(|c| c.int("a")), Some(1));
        assert_eq!(c.list("l"), Some(&[Tag::Int(1)][..]));
        assert_eq!(c.long_array("la"), Some(&[1i64, 2][..]));
        assert_eq!(c.int_array("ia"), Some(&[1i32, 2][..]));
        assert_eq!(c.byte_array("ba"), Some(&[1i8, 2][..]));

        assert_eq!(c.string("i"), None);
        assert_eq!(c.compound("s"), None);
        assert_eq!(c.list("ia"), None);
        assert_eq!(c.long_array("ia"), None);
        assert_eq!(c.int_array("la"), None);
        assert_eq!(c.byte_array("l"), None);
        assert_eq!(c.string("missing"), None);
    }

    #[test]
    fn compound_mut_edits_in_place() {
        let mut c = Compound::new().with("a", Compound::new()).with("b", 1i32);
        c.compound_mut("a").map(|a| a.insert("x", 2i32));
        assert_eq!(c.compound("a").and_then(|a| a.int("x")), Some(2));
        assert!(c.compound_mut("b").is_none());
    }

    #[test]
    fn numbers_reads_every_numeric_collection() {
        let c = Compound::new()
            .with("floats", Tag::List(vec![Tag::Float(1.5), Tag::Float(-2.0)]))
            .with("doubles", Tag::List(vec![Tag::Double(0.25)]))
            .with(
                "mixed",
                Tag::List(vec![Tag::Byte(1), Tag::Long(2), Tag::Short(3)]),
            )
            .with("bytes", Tag::ByteArray(vec![-1, 2]))
            .with("ints", vec![7i32, 8, 9])
            .with("longs", vec![i64::MAX])
            .with("empty", Tag::List(vec![]))
            .with("strings", Tag::List(vec![Tag::from("1")]))
            .with("half", Tag::List(vec![Tag::Int(1), Tag::from("x")]))
            .with("scalar", 1.0f64);
        assert_eq!(c.numbers("floats"), Some(vec![1.5, -2.0]));
        assert_eq!(c.numbers("doubles"), Some(vec![0.25]));
        assert_eq!(c.numbers("mixed"), Some(vec![1.0, 2.0, 3.0]));
        assert_eq!(c.numbers("bytes"), Some(vec![-1.0, 2.0]));
        assert_eq!(c.numbers("ints"), Some(vec![7.0, 8.0, 9.0]));
        #[allow(clippy::cast_precision_loss)]
        let max = i64::MAX as f64;
        assert_eq!(c.numbers("longs"), Some(vec![max]));
        assert_eq!(c.numbers("empty"), Some(vec![]));
        assert_eq!(c.numbers("strings"), None);
        assert_eq!(c.numbers("half"), None);
        assert_eq!(c.numbers("scalar"), None);
        assert_eq!(c.numbers("missing"), None);
    }

    #[test]
    fn compound_entry_creates_or_replaces_in_place() {
        let mut c = Compound::new()
            .with("first", 1i32)
            .with("abilities", 5i32)
            .with("last", 2i32);
        c.compound_entry("abilities").insert("flying", true);
        let keys: Vec<&str> = c.iter().map(|(k, _)| k).collect();
        assert_eq!(keys, ["first", "abilities", "last"]);
        assert_eq!(
            c.compound("abilities").and_then(|a| a.boolean("flying")),
            Some(true)
        );

        // An existing compound is kept, not cleared.
        c.compound_entry("abilities").insert("mayfly", false);
        assert_eq!(c.compound("abilities").map(Compound::len), Some(2));

        // A missing key is appended.
        c.compound_entry("new").insert("x", 1i8);
        assert_eq!(c.iter().last().map(|(k, _)| k), Some("new"));
    }

    #[test]
    fn retain_get_mut_and_contains_key_keep_order() {
        let mut c = Compound::new()
            .with("a", 1i32)
            .with("b", 2i32)
            .with("c", 3i32)
            .with("d", 4i32);
        assert!(c.contains_key("b"));
        assert!(!c.contains_key("z"));
        if let Some(Tag::Int(v)) = c.get_mut("c") {
            *v = 30;
        }
        c.retain(|key, _| key != "b");
        let entries: Vec<(&str, &Tag)> = c.iter().collect();
        assert_eq!(
            entries,
            [
                ("a", &Tag::Int(1)),
                ("c", &Tag::Int(30)),
                ("d", &Tag::Int(4))
            ]
        );
    }

    fn any_tag() -> impl Strategy<Value = Tag> {
        let leaf = prop_oneof![
            any::<i8>().prop_map(Tag::Byte),
            any::<i16>().prop_map(Tag::Short),
            any::<i32>().prop_map(Tag::Int),
            any::<i64>().prop_map(Tag::Long),
            any::<f32>().prop_map(Tag::Float),
            any::<f64>().prop_map(Tag::Double),
            proptest::collection::vec(any::<i8>(), 0..4).prop_map(Tag::ByteArray),
            ".{0,4}".prop_map(Tag::String),
            proptest::collection::vec(any::<i32>(), 0..4).prop_map(Tag::IntArray),
            proptest::collection::vec(any::<i64>(), 0..4).prop_map(Tag::LongArray),
        ];
        leaf.prop_recursive(3, 16, 4, |inner| {
            prop_oneof![
                proptest::collection::vec(inner.clone(), 0..4).prop_map(Tag::List),
                proptest::collection::vec(inner, 0..4).prop_map(|items| {
                    Tag::Compound(
                        items
                            .into_iter()
                            .enumerate()
                            .map(|(i, t)| (format!("k{i}"), t))
                            .collect(),
                    )
                }),
            ]
        })
    }

    proptest! {
        #[test]
        fn getters_never_panic_and_agree_with_tag_conversions(tag in any_tag()) {
            let mut c = Compound::new().with("k", tag.clone());
            prop_assert_eq!(c.int("k"), tag.to_int());
            prop_assert_eq!(c.long("k"), tag.to_long());
            prop_assert_eq!(c.byte("k"), tag.to_byte());
            prop_assert_eq!(c.short("k"), tag.to_short());
            prop_assert_eq!(c.boolean("k"), tag.to_bool());
            prop_assert_eq!(c.float("k").map(f32::to_bits), tag.to_float().map(f32::to_bits));
            prop_assert_eq!(c.double("k").map(f64::to_bits), tag.to_double().map(f64::to_bits));
            prop_assert_eq!(c.int("k").is_some(), tag.is_numeric());
            let _ = c.string("k");
            let _ = c.compound("k");
            let _ = c.list("k");
            let _ = c.long_array("k");
            let _ = c.int_array("k");
            let _ = c.byte_array("k");
            let _ = c.numbers("k");
            let _ = c.compound_mut("k");
            c.compound_entry("k").insert("x", 1i8);
            prop_assert!(c.compound("k").is_some());
        }
    }
}
