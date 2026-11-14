//! Fixed-width values packed into 64-bit words (vanilla's `SimpleBitStorage`).

/// `size` values of `bits` bits each, packed into `u64`s from the least significant bit.
///
/// A value never spans two words: each word holds `64 / bits` values and the remaining high
/// bits are padding. `bits == 0` stores nothing (every value is 0).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BitStorage {
    bits: u32,
    size: usize,
    words: Vec<u64>,
}

impl BitStorage {
    /// Storage for `size` zeroed values of `bits` bits (`bits <= 32`).
    pub fn new(bits: u32, size: usize) -> Self {
        assert!(bits <= 32, "bit width {bits} too large");
        Self {
            bits,
            size,
            words: vec![0; Self::word_count(bits, size)],
        }
    }

    /// Number of `u64` words needed for `size` values of `bits` bits.
    pub fn word_count(bits: u32, size: usize) -> usize {
        if bits == 0 {
            return 0;
        }
        let per_word = (64 / bits) as usize;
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

    fn locate(&self, index: usize) -> (usize, u32) {
        let per_word = (64 / self.bits) as usize;
        let word = index / per_word;
        // `index % per_word < 64 / bits`, so the shift is below 64.
        #[allow(clippy::cast_possible_truncation)]
        let shift = ((index % per_word) as u32) * self.bits;
        (word, shift)
    }

    fn mask(&self) -> u64 {
        (1u64 << self.bits) - 1
    }

    /// Reads value `index`.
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn word_counts_match_vanilla() {
        // 4096 block entries at 4 bits: 16 per word → 256 words.
        assert_eq!(BitStorage::word_count(4, 4096), 256);
        // 5 bits: 12 per word → 342 words (padding, no spanning).
        assert_eq!(BitStorage::word_count(5, 4096), 342);
        // Heightmap of a 384-high world: 9 bits, 7 per word → 37 words.
        assert_eq!(BitStorage::word_count(9, 256), 37);
        assert_eq!(BitStorage::word_count(0, 4096), 0);
    }

    #[test]
    fn values_do_not_span_words() {
        let mut storage = BitStorage::new(5, 13);
        storage.set(12, 0b11111);
        // 12 values per word: index 12 is the first value of the second word.
        assert_eq!(storage.words(), &[0, 0b11111]);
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
        }
    }
}
