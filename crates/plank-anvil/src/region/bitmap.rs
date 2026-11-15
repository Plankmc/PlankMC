//! The sector allocator of a region file (vanilla `RegionBitmap`, plus permanent
//! reservations).
//!
//! Two kinds of sectors are taken:
//!
//! * **used** sectors hold the records of ordinary slots. They are freed when their slot is
//!   rewritten or cleared, exactly like vanilla's `BitSet`;
//! * **reserved** sectors are never freed: the header (sectors 0 and 1) and the ranges of
//!   protected slots (a zero sector count, overlapping entries, entries past the end of the
//!   file, records found unreadable). Keeping them apart from the used set means freeing an
//!   ordinary slot can never release a sector that a protected slot also claims (R2, G7).
//!
//! Allocation is vanilla's first fit over both sets: the lowest run of free sectors that is
//! long enough, or the first free sector after the last taken one (appending past the end of
//! the file). Reserved ranges are kept as a short sorted list rather than bits, so a protected
//! entry that claims sectors far past the end of the file costs no memory.

/// Sectors taken in a region file.
#[derive(Debug, Clone)]
pub(crate) struct SectorMap {
    /// One bit per sector of ordinary records; bits past the end are clear.
    used: Vec<u64>,
    /// Permanently reserved `[start, end)` ranges, sorted by start and merged.
    reserved: Vec<(u64, u64)>,
}

impl SectorMap {
    /// A map with only the header sectors (0 and 1) reserved.
    pub(crate) fn new() -> Self {
        Self {
            used: Vec::new(),
            reserved: vec![(0, 2)],
        }
    }

    /// Marks `[start, start + count)` as used by an ordinary record.
    pub(crate) fn mark_used(&mut self, start: u64, count: u64) {
        let end = start.saturating_add(count);
        let words = usize::try_from(end.div_ceil(64)).unwrap_or(usize::MAX);
        if self.used.len() < words {
            self.used.resize(words, 0);
        }
        for sector in start..end {
            let (word, bit) = split(sector);
            if let Some(word) = self.used.get_mut(word) {
                *word |= bit;
            }
        }
    }

    /// Frees `[start, start + count)` of the used set. Reserved ranges are not affected.
    pub(crate) fn free(&mut self, start: u64, count: u64) {
        for sector in start..start.saturating_add(count) {
            let (word, bit) = split(sector);
            if let Some(word) = self.used.get_mut(word) {
                *word &= !bit;
            }
        }
    }

    /// Reserves `[start, start + count)` permanently.
    pub(crate) fn reserve(&mut self, start: u64, count: u64) {
        if count == 0 {
            return;
        }
        let end = start.saturating_add(count);
        self.reserved.push((start, end));
        self.reserved.sort_unstable();
        let mut merged: Vec<(u64, u64)> = Vec::with_capacity(self.reserved.len());
        for &(s, e) in &self.reserved {
            match merged.last_mut() {
                Some(last) if s <= last.1 => last.1 = last.1.max(e),
                _ => merged.push((s, e)),
            }
        }
        self.reserved = merged;
    }

    /// Whether `sector` is neither used nor reserved.
    #[cfg(test)]
    pub(crate) fn is_free(&self, sector: u64) -> bool {
        !self.is_used(sector) && self.reserved_range_at(sector).is_none()
    }

    /// Allocates the first run of `count` free sectors (vanilla's first fit) and marks it used.
    pub(crate) fn allocate(&mut self, count: u64) -> u64 {
        let mut from = 0;
        loop {
            let start = self.next_free(from);
            match self.next_taken(start) {
                Some(end) if end - start < count => from = end,
                _ => {
                    self.mark_used(start, count);
                    return start;
                }
            }
        }
    }

    /// The lowest free sector at or after `from`.
    fn next_free(&self, from: u64) -> u64 {
        let mut sector = from;
        loop {
            let after_used = self.next_clear_bit(sector);
            let after_reserved = self
                .reserved_range_at(after_used)
                .map_or(after_used, |(_, end)| end);
            if after_reserved == sector {
                return sector;
            }
            sector = after_reserved;
        }
    }

    /// The lowest taken (used or reserved) sector at or after `from`, if any.
    fn next_taken(&self, from: u64) -> Option<u64> {
        let used = self.next_set_bit(from);
        let reserved = self
            .reserved
            .iter()
            .find(|&&(_, end)| end > from)
            .map(|&(start, _)| start.max(from));
        match (used, reserved) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// The reserved range containing `sector`, if any.
    fn reserved_range_at(&self, sector: u64) -> Option<(u64, u64)> {
        self.reserved
            .iter()
            .copied()
            .find(|&(start, end)| start <= sector && sector < end)
    }

    #[cfg(test)]
    fn is_used(&self, sector: u64) -> bool {
        let (word, bit) = split(sector);
        self.used.get(word).is_some_and(|w| w & bit != 0)
    }

    /// The lowest sector at or after `from` that is not used (reservations ignored).
    fn next_clear_bit(&self, from: u64) -> u64 {
        let (mut index, bit) = split(from);
        let Some(&first) = self.used.get(index) else {
            return from;
        };
        // Bits below `from` in the first word count as set.
        let mut word = first | (bit - 1);
        loop {
            if word != u64::MAX {
                return index as u64 * 64 + u64::from(word.trailing_ones());
            }
            index += 1;
            match self.used.get(index) {
                Some(&next) => word = next,
                None => return index as u64 * 64,
            }
        }
    }

    /// The lowest used sector at or after `from` (reservations ignored).
    fn next_set_bit(&self, from: u64) -> Option<u64> {
        let (mut index, bit) = split(from);
        // Bits below `from` in the first word count as clear.
        let mut word = self.used.get(index)? & !(bit - 1);
        loop {
            if word != 0 {
                return Some(index as u64 * 64 + u64::from(word.trailing_zeros()));
            }
            index += 1;
            word = *self.used.get(index)?;
        }
    }
}

/// The word index and bit mask of a sector.
fn split(sector: u64) -> (usize, u64) {
    let word = usize::try_from(sector / 64).unwrap_or(usize::MAX);
    (word, 1u64 << (sector % 64))
}

#[cfg(test)]
#[allow(clippy::cast_possible_truncation)] // sector numbers in tests are small
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn allocation_is_first_fit_after_the_header() {
        let mut map = SectorMap::new();
        assert_eq!(map.allocate(1), 2);
        assert_eq!(map.allocate(3), 3);
        assert_eq!(map.allocate(1), 6);
        map.free(3, 3);
        // A 2-sector run fits in the hole; a 4-sector run does not.
        assert_eq!(map.allocate(4), 7);
        assert_eq!(map.allocate(2), 3);
        assert_eq!(map.allocate(1), 5);
        assert_eq!(map.allocate(1), 11);
    }

    #[test]
    fn reservations_are_skipped_and_never_freed() {
        let mut map = SectorMap::new();
        map.mark_used(2, 2);
        map.reserve(5, 3);
        map.reserve(6, 4); // merged with the previous range: [5, 10)
        assert_eq!(map.reserved, vec![(0, 2), (5, 10)]);
        assert_eq!(map.allocate(1), 4);
        assert_eq!(map.allocate(1), 10);
        // Freeing used sectors inside a reserved range leaves the reservation.
        map.mark_used(6, 1);
        map.free(5, 5);
        assert!(!map.is_free(6));
        assert!(!map.is_free(0));
        assert!(!map.is_free(1));
        assert_eq!(map.allocate(1), 11);
        map.free(2, 2);
        assert_eq!(map.allocate(2), 2);
    }

    #[test]
    fn reservations_far_past_the_end_cost_no_bits() {
        let mut map = SectorMap::new();
        map.reserve(3, 1 << 20);
        assert!(map.used.is_empty());
        assert_eq!(map.allocate(1), 2);
        assert_eq!(map.allocate(1), 3 + (1 << 20));
    }

    #[test]
    fn bit_scans_cross_words() {
        let mut map = SectorMap::new();
        map.mark_used(2, 200);
        assert_eq!(map.next_clear_bit(2), 202);
        assert_eq!(map.next_set_bit(0), Some(2));
        assert_eq!(map.next_set_bit(150), Some(150));
        assert_eq!(map.next_set_bit(202), None);
        map.free(64, 64);
        assert_eq!(map.next_clear_bit(10), 64);
        assert_eq!(map.next_set_bit(64), Some(128));
        assert_eq!(map.allocate(65), 202);
        assert_eq!(map.allocate(64), 64);
    }

    proptest! {
        /// Allocations never overlap anything taken, and are first fit.
        #[test]
        fn allocations_are_first_fit_and_disjoint(
            ops in proptest::collection::vec((0u8..3, 1u64..20, 0u64..80), 1..60),
        ) {
            let mut map = SectorMap::new();
            // A naive model: one flag per sector.
            let mut taken = vec![true, true];
            let mut live: Vec<(u64, u64)> = Vec::new();
            for (kind, count, at) in ops {
                match kind {
                    0 => {
                        let start = map.allocate(count);
                        let first_fit = (0u64..10_000)
                            .find(|&s| (s..s + count).all(|x| !taken.get(x as usize).copied().unwrap_or(false)))
                            .unwrap();
                        prop_assert_eq!(start, first_fit);
                        for x in start..start + count {
                            if taken.len() <= x as usize { taken.resize(x as usize + 1, false); }
                            taken[x as usize] = true;
                        }
                        live.push((start, count));
                    }
                    1 if !live.is_empty() => {
                        let (start, count) = live.remove(at as usize % live.len());
                        map.free(start, count);
                        for x in start..start + count { taken[x as usize] = false; }
                    }
                    _ => {
                        // Reserve a free run (as a protected slot would be).
                        if (at..at + count).all(|x| !taken.get(x as usize).copied().unwrap_or(false)) {
                            map.reserve(at, count);
                            for x in at..at + count {
                                if taken.len() <= x as usize { taken.resize(x as usize + 1, false); }
                                taken[x as usize] = true;
                            }
                        }
                    }
                }
                for (x, &t) in taken.iter().enumerate() {
                    prop_assert_eq!(map.is_free(x as u64), !t);
                }
            }
        }
    }
}
