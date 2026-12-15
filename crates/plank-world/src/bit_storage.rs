//! Fixed-width values packed into 64-bit words (vanilla's `SimpleBitStorage`).

/// [`BitStorage::from_words`] got a word count that does not match the width and size.
///
/// Vanilla refuses such data too (`SimpleBitStorage.InitializationException`), so a chunk
/// section or heightmap with the wrong number of longs is never guessed at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("expected {expected} words, got {actual}")]
pub struct WrongWordCount {
    /// Words required for the width and size (0 for a width above 32 bits, which no storage
    /// can have).
    pub expected: usize,
    /// Words supplied.
    pub actual: usize,
}

/// `size` values of `bits` bits each, packed into `u64`s from the least significant bit.
///
/// A value never spans two words: each word holds `64 / bits` values and the remaining high
/// bits are padding. `bits == 0` stores nothing (every value is 0).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BitStorage {
    bits: u32,
    /// `log2(64 / bits)` when `64 / bits` is a power of two, [`u8::MAX`] otherwise: the hot
    /// `locate` branches on this instead of calling `is_power_of_two` per access. (One byte:
    /// the struct stays as small as before, and a running server holds hundreds of thousands
    /// of these.)
    slot_shift: u8,
    size: usize,
    words: Vec<u64>,
}

/// A located slot of a [`BitStorage`]: the word and bit shift of one value.
/// [`BitStorage::get_at`]/[`BitStorage::set_at`] read and write through it, so a
/// read-modify-write locates once.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Slot {
    word: usize,
    shift: u32,
}

/// The shift of the magic division: `n / d == (n * magic) >> MAGIC_SHIFT` for every `n`
/// below `2^32` and every `d` in `1..=64`. The rounded reciprocal's error is below `1/64`
/// and the remainder is at most `63/64`, so the floor never moves.
const MAGIC_SHIFT: u32 = 38;

/// How values pack into words at one bit width, with the magic multiply that divides an
/// index by the values per word.
#[derive(Debug, Clone, Copy)]
struct Layout {
    per_word: u32,
    magic: u64,
}

/// The layout of `bits`-wide values (at most 32).
fn layout(bits: u32) -> Layout {
    static LAYOUTS: std::sync::OnceLock<Box<[Layout; 33]>> = std::sync::OnceLock::new();
    let layouts = LAYOUTS.get_or_init(|| {
        let mut layouts = [Layout {
            per_word: 1,
            magic: 1,
        }; 33];
        for (bits, layout) in layouts.iter_mut().enumerate().skip(1) {
            let per_word = (64 / bits as u32).max(1);
            *layout = Layout {
                per_word,
                magic: (1u64 << MAGIC_SHIFT).div_ceil(u64::from(per_word)),
            };
        }
        Box::new(layouts)
    });
    // Every storage is built with at most 32 bits (see `BitStorage::new`).
    layouts[bits as usize]
}

impl BitStorage {
    /// Storage for `size` zeroed values of `bits` bits (`bits <= 32`).
    pub fn new(bits: u32, size: usize) -> Self {
        assert!(bits <= 32, "bit width {bits} too large");
        Self {
            bits,
            slot_shift: Self::slot_shift(bits),
            size,
            words: vec![0; Self::word_count(bits, size)],
        }
    }

    /// `log2` of the values per word when that is a power of two, [`u8::MAX`] otherwise.
    fn slot_shift(bits: u32) -> u8 {
        let per_word = 64u32.checked_div(bits).map_or(1, |n| n.max(1));
        if per_word.is_power_of_two() {
            u8::try_from(per_word.trailing_zeros()).unwrap_or(u8::MAX)
        } else {
            u8::MAX
        }
    }

    /// Storage over existing words, kept verbatim (padding bits included), as read from disk.
    ///
    /// Fails unless `words` has exactly [`BitStorage::word_count`] entries; a width above 32
    /// bits always fails.
    pub fn from_words(bits: u32, size: usize, words: Vec<u64>) -> Result<Self, WrongWordCount> {
        if bits > 32 {
            return Err(WrongWordCount {
                expected: 0,
                actual: words.len(),
            });
        }
        let expected = Self::word_count(bits, size);
        if words.len() != expected {
            return Err(WrongWordCount {
                expected,
                actual: words.len(),
            });
        }
        Ok(Self {
            bits,
            slot_shift: Self::slot_shift(bits),
            size,
            words,
        })
    }

    /// Number of `u64` words needed for `size` values of `bits` bits (`bits <= 64`; wider
    /// values are counted as one word each).
    pub fn word_count(bits: u32, size: usize) -> usize {
        if bits == 0 {
            return 0;
        }
        let per_word = (64 / bits).max(1) as usize;
        size.div_ceil(per_word)
    }

    /// Bits per value.
    pub fn bits(&self) -> u32 {
        self.bits
    }

    /// Number of values.
    pub fn size(&self) -> usize {
        self.size
    }

    /// The packed words, as sent on the wire and stored on disk.
    pub fn words(&self) -> &[u64] {
        &self.words
    }

    /// The packed words, by value (no copy).
    pub fn into_words(self) -> Vec<u64> {
        self.words
    }

    #[inline]
    fn locate(&self, index: usize) -> (usize, u32) {
        // `slot_shift` is fixed at construction, so an access is one branch and shifts, not a
        // table load and an `is_power_of_two` call.
        if self.slot_shift != u8::MAX {
            let per_word = 1usize << self.slot_shift;
            let word = index >> self.slot_shift;
            // The remainder is below `per_word`, so the shift is below 64.
            #[allow(clippy::cast_possible_truncation)]
            let shift = ((index & (per_word - 1)) as u32) * self.bits;
            return (word, shift);
        }
        // The width is not a power of two, so values per word are not either: divide by the
        // magic multiply instead of the hardware divider (the layout table is one load).
        let layout = layout(self.bits);
        let word = ((index as u64 * layout.magic) >> MAGIC_SHIFT) as usize;
        let remainder = index - word * layout.per_word as usize;
        // The remainder is below `per_word`, so the shift is below 64.
        #[allow(clippy::cast_possible_truncation)]
        let shift = (remainder as u32) * self.bits;
        (word, shift)
    }

    #[inline]
    fn mask(&self) -> u64 {
        (1u64 << self.bits) - 1
    }

    /// The slot of value `index`.
    #[inline]
    pub(crate) fn slot(&self, index: usize) -> Slot {
        assert!(index < self.size, "index {index} out of bounds");
        let (word, shift) = self.locate(index);
        Slot { word, shift }
    }

    /// The value in `slot`.
    #[inline]
    pub(crate) fn get_at(&self, slot: Slot) -> u32 {
        if self.bits == 0 {
            return 0;
        }
        // Masked to at most 32 bits.
        #[allow(clippy::cast_possible_truncation)]
        let value = ((self.words[slot.word] >> slot.shift) & self.mask()) as u32;
        value
    }

    /// Writes `value` into `slot` (which must fit in `bits` bits).
    #[inline]
    pub(crate) fn set_at(&mut self, slot: Slot, value: u32) {
        if self.bits == 0 {
            debug_assert_eq!(value, 0);
            return;
        }
        debug_assert!(
            u64::from(value) <= self.mask(),
            "value {value} does not fit in {} bits",
            self.bits
        );
        let mask = self.mask();
        self.words[slot.word] = (self.words[slot.word] & !(mask << slot.shift))
            | ((u64::from(value) & mask) << slot.shift);
    }

    /// Reads value `index`.
    #[inline]
    pub fn get(&self, index: usize) -> u32 {
        assert!(index < self.size, "index {index} out of bounds");
        if self.bits == 0 {
            return 0;
        }
        let (word, shift) = self.locate(index);
        // Masked to at most 32 bits.
        #[allow(clippy::cast_possible_truncation)]
        let value = ((self.words[word] >> shift) & self.mask()) as u32;
        value
    }

    /// Writes value `index` (which must fit in `bits` bits).
    pub fn set(&mut self, index: usize, value: u32) {
        assert!(index < self.size, "index {index} out of bounds");
        if self.bits == 0 {
            debug_assert_eq!(value, 0);
            return;
        }
        debug_assert!(
            u64::from(value) <= self.mask(),
            "value {value} does not fit in {} bits",
            self.bits
        );
        let (word, shift) = self.locate(index);
        let mask = self.mask();
        self.words[word] =
            (self.words[word] & !(mask << shift)) | ((u64::from(value) & mask) << shift);
    }

    /// Repacks `values` (one per entry) into this storage's own word buffer at `bits` bits
    /// per value.
    ///
    /// With `keep_padding`, the padding bits of this storage's words are kept: a write only
    /// ever replaces the bits of one value, so repacking the same values must preserve what
    /// a storage loaded from disk carried. Without it (a resize happened), padding is zero.
    pub(crate) fn repack_reusing(&mut self, bits: u32, values: &[u32], keep_padding: bool) {
        assert_eq!(values.len(), self.size);
        assert!(bits <= 32, "bit width {bits} too large");
        let mask = if bits == 0 { 0 } else { (1u64 << bits) - 1 };
        let slots =
            usize::try_from(64u32.checked_div(bits).map_or(1, |n| n.max(1))).unwrap_or_default();
        let keep = keep_padding && bits == self.bits;
        let slot_bits = u32::try_from(slots).unwrap_or_default() * bits;
        let slots_mask = if slot_bits >= 64 {
            u64::MAX
        } else {
            (1u64 << slot_bits) - 1
        };
        self.words.resize(Self::word_count(bits, values.len()), 0);
        for (word, chunk) in self.words.iter_mut().zip(values.chunks(slots)) {
            let mut packed = 0u64;
            for (slot, &value) in chunk.iter().enumerate() {
                let shift = u32::try_from(slot).unwrap_or_default() * bits;
                packed |= (u64::from(value) & mask) << shift;
            }
            // A word's padding bits are above every value slot, which no write touches.
            let padding = if keep { *word & !slots_mask } else { 0 };
            *word = packed | padding;
        }
        self.bits = bits;
        self.slot_shift = Self::slot_shift(bits);
    }

    /// Every value in index order, decoded word by word.
    pub fn iter(&self) -> impl Iterator<Item = u32> + '_ {
        let bits = self.bits;
        let per_word = 64u32.checked_div(bits).map_or(1, |n| n as usize);
        let mask = if bits == 0 { 0 } else { self.mask() };
        // A zero-width storage has no words: every value is 0.
        let zeros = if bits == 0 { self.size } else { 0 };
        self.words
            .iter()
            .flat_map(move |&word| {
                (0..per_word).map(move |slot| {
                    // `slot < 64 / bits`, so the shift is below 64; the mask keeps <= 32 bits.
                    #[allow(clippy::cast_possible_truncation)]
                    let value = ((word >> (slot as u32 * bits)) & mask) as u32;
                    value
                })
            })
            .chain(std::iter::repeat_n(0, zeros))
            .take(self.size)
    }

    /// Fills `out` with every value in index order ([`BitStorage::iter`] collected): one
    /// tight pass over the words instead of an iterator chain, for the batched palette
    /// writes.
    pub(crate) fn decode_into(&self, out: &mut Vec<u32>) {
        out.clear();
        out.reserve(self.size);
        if self.bits == 0 {
            out.resize(self.size, 0);
            return;
        }
        let bits = self.bits;
        let mask = self.mask();
        let per_word = (64 / bits) as usize;
        for &word in &self.words {
            for slot in 0..per_word {
                // `slot < 64 / bits`, so the shift is below 64; the mask keeps <= 32 bits.
                #[allow(clippy::cast_possible_truncation)]
                let value = ((word >> (slot as u32 * bits)) & mask) as u32;
                out.push(value);
            }
        }
        out.truncate(self.size);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// The magic multiply divides exactly like the hardware divider, for every width a
    /// storage can have.
    #[test]
    fn magic_division_matches_the_divider() {
        for bits in 1..=32u32 {
            let layout = layout(bits);
            let per_word = (64 / bits).max(1) as usize;
            assert_eq!(layout.per_word as usize, per_word, "bits {bits}");
            for index in (0..4096).chain([1 << 16, (1 << 20) - 1, (1 << 20) + 1]) {
                let word = ((index as u64 * layout.magic) >> MAGIC_SHIFT) as usize;
                assert_eq!(word, index / per_word, "bits {bits} index {index}");
            }
        }
    }

    #[test]
    fn word_counts_match_vanilla() {
        // 4096 block entries at 4 bits: 16 per word → 256 words.
        assert_eq!(BitStorage::word_count(4, 4096), 256);
        // 5 bits: 12 per word → 342 words (padding, no spanning).
        assert_eq!(BitStorage::word_count(5, 4096), 342);
        // 6, 7 and 8 bits: 10, 9 and 8 per word.
        assert_eq!(BitStorage::word_count(6, 4096), 410);
        assert_eq!(BitStorage::word_count(7, 4096), 456);
        assert_eq!(BitStorage::word_count(8, 4096), 512);
        // Biomes (64 entries) at 1, 2 and 3 bits.
        assert_eq!(BitStorage::word_count(1, 64), 1);
        assert_eq!(BitStorage::word_count(2, 64), 2);
        assert_eq!(BitStorage::word_count(3, 64), 4);
        // Heightmap of a 384-high world: 9 bits, 7 per word → 37 words.
        assert_eq!(BitStorage::word_count(9, 256), 37);
        assert_eq!(BitStorage::word_count(0, 4096), 0);
        // Wider than 32 bits never panics.
        assert_eq!(BitStorage::word_count(40, 3), 3);
        assert_eq!(BitStorage::word_count(200, 3), 3);
    }

    #[test]
    fn values_do_not_span_words() {
        let mut storage = BitStorage::new(5, 13);
        storage.set(12, 0b11111);
        // 12 values per word: index 12 is the first value of the second word.
        assert_eq!(storage.words(), &[0, 0b11111]);
    }

    #[test]
    fn from_words_checks_the_count_and_keeps_padding() {
        // 5 bits: 12 values use 60 bits; the top 4 bits of each word are padding.
        let padded = 0xF000_0000_0000_0001_u64;
        let storage = BitStorage::from_words(5, 13, vec![padded, 2]).unwrap();
        assert_eq!(storage.get(0), 1);
        assert_eq!(storage.get(12), 2);
        assert_eq!(storage.words(), &[padded, 2]);
        assert_eq!(storage.clone().into_words(), vec![padded, 2]);

        assert_eq!(
            BitStorage::from_words(5, 13, vec![0]),
            Err(WrongWordCount {
                expected: 2,
                actual: 1
            })
        );
        assert_eq!(
            BitStorage::from_words(4, 4096, vec![0; 257]),
            Err(WrongWordCount {
                expected: 256,
                actual: 257
            })
        );
        assert_eq!(
            BitStorage::from_words(0, 4096, Vec::new()).map(|s| s.size()),
            Ok(4096)
        );
        assert!(BitStorage::from_words(33, 1, vec![0]).is_err());
        assert!(BitStorage::from_words(33, 0, Vec::new()).is_err());
        assert_eq!(
            WrongWordCount {
                expected: 2,
                actual: 1
            }
            .to_string(),
            "expected 2 words, got 1"
        );
    }

    #[test]
    fn iter_matches_get() {
        let mut storage = BitStorage::new(5, 13);
        for i in 0..13 {
            storage.set(i, u32::try_from(i).unwrap() * 2);
        }
        let values: Vec<u32> = storage.iter().collect();
        assert_eq!(values, (0..13).map(|i| i * 2).collect::<Vec<u32>>());
        assert_eq!(BitStorage::new(0, 7).iter().collect::<Vec<_>>(), vec![0; 7]);
        assert_eq!(BitStorage::new(4, 0).iter().count(), 0);
    }

    #[test]
    fn decode_into_matches_iter() {
        for bits in [0u32, 1, 4, 5, 9, 12, 32] {
            for size in [0usize, 1, 7, 64, 4096] {
                let words: Vec<u64> = (0..BitStorage::word_count(bits, size))
                    .map(|i| {
                        u64::try_from(i)
                            .unwrap()
                            .wrapping_mul(0x9E37_79B9_7F4A_7C15)
                            .rotate_left(u32::try_from(i % 64).unwrap())
                    })
                    .collect();
                let storage = BitStorage::from_words(bits, size, words).unwrap();
                let mut out = vec![7; 3];
                storage.decode_into(&mut out);
                assert_eq!(
                    out,
                    storage.iter().collect::<Vec<_>>(),
                    "bits {bits} size {size}"
                );
            }
        }
    }

    proptest! {
        #[test]
        fn set_get_roundtrip(bits in 1u32..=16, values in proptest::collection::vec(any::<u32>(), 1..300)) {
            let mut storage = BitStorage::new(bits, values.len());
            let mask = (1u32 << bits) - 1;
            for (i, v) in values.iter().enumerate() {
                storage.set(i, v & mask);
            }
            for (i, v) in values.iter().enumerate() {
                prop_assert_eq!(storage.get(i), v & mask);
            }
            let decoded: Vec<u32> = storage.iter().collect();
            let expected: Vec<u32> = values.iter().map(|v| v & mask).collect();
            prop_assert_eq!(decoded, expected);
        }

        #[test]
        fn words_roundtrip(bits in 0u32..=32, size in 0usize..600, seed in any::<u64>()) {
            let count = BitStorage::word_count(bits, size);
            let words: Vec<u64> = (0..count)
                .map(|i| seed.rotate_left(u32::try_from(i % 64).unwrap()) ^ (i as u64))
                .collect();
            let storage = BitStorage::from_words(bits, size, words.clone()).unwrap();
            prop_assert_eq!(storage.iter().count(), size);
            for (i, v) in storage.iter().enumerate() {
                prop_assert_eq!(storage.get(i), v);
            }
            prop_assert_eq!(storage.into_words(), words.clone());
            if count > 0 {
                let mut short = words;
                short.pop();
                prop_assert!(BitStorage::from_words(bits, size, short).is_err());
            }
        }
    }
}
