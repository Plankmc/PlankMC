//! Pending light work of one chunk (design D33): the changed block positions and section
//! emptiness changes that the next light pass hands to
//! [`LightEngine::blocks_changed_in_chunk`](super::LightEngine::blocks_changed_in_chunk).
//!
//! Paper collects a chunk's changed positions in a `java.util.HashSet<BlockPos>` and the
//! engine walks them in that set's iteration order. The order decides which positions the
//! propagation writes first, which decides which nibbles become `Init` and so the masks of
//! light packets (risk R1). [`BlockPosSet`] reproduces that order: the position hash of
//! `Vec3i`, the hash spreading and power-of-two buckets of `java.util.HashMap`, its growth at
//! a load factor of 0.75 (which keeps each bucket's relative order) and bucket-by-bucket
//! iteration in insertion order.
//!
//! Not reproduced: Java turns a bucket into a tree once it holds more than eight entries in a
//! table of at least 64 buckets, which changes the order inside that bucket, and below
//! that it doubles the table instead when a ninth entry falls into one bucket, which can
//! also change the order there (this set grows only by its total size). Positions of one
//! chunk have distinct hashes, so this needs nine positions sharing the low hash bits of a
//! table that is at most three quarters full; it is left out on purpose.

use plank_types::BlockPos;

/// `java.util.HashMap`'s first table size.
const INITIAL_BUCKETS: usize = 16;

/// `Vec3i.hashCode` followed by `HashMap.hash`'s spreading (`h ^ (h >>> 16)`).
pub fn java_hash(pos: BlockPos) -> u32 {
    let h = pos
        .y
        .wrapping_add(pos.z.wrapping_mul(31))
        .wrapping_mul(31)
        .wrapping_add(pos.x)
        .cast_unsigned();
    h ^ (h >> 16)
}

/// A set of block positions iterated in the order of a `java.util.HashSet<BlockPos>` that saw
/// the same insertions (see the module documentation).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BlockPosSet {
    /// The buckets, each in insertion order; empty until the first insertion (Java allocates
    /// the table lazily).
    buckets: Vec<Vec<BlockPos>>,
    len: usize,
}

impl BlockPosSet {
    /// An empty set.
    pub fn new() -> Self {
        Self::default()
    }

    fn bucket(pos: BlockPos, buckets: usize) -> usize {
        // `buckets` is a power of two, so the mask keeps the index in range.
        java_hash(pos) as usize & (buckets - 1)
    }

    /// Adds `pos`; returns whether it was new.
    pub fn insert(&mut self, pos: BlockPos) -> bool {
        if self.buckets.is_empty() {
            self.buckets = vec![Vec::new(); INITIAL_BUCKETS];
        }
        let index = Self::bucket(pos, self.buckets.len());
        if self.buckets[index].contains(&pos) {
            return false;
        }
        self.buckets[index].push(pos);
        self.len += 1;
        // `if (++size > threshold) resize()`, threshold = 0.75 × table size.
        if self.len > self.buckets.len() / 4 * 3 {
            self.grow();
        }
        true
    }

    /// Doubles the table. Java splits each bucket into a low and a high list keeping their
    /// relative order, which equals reinserting every entry in iteration order.
    fn grow(&mut self) {
        let size = self.buckets.len() * 2;
        let mut buckets = vec![Vec::new(); size];
        for pos in self.buckets.iter().flatten() {
            buckets[Self::bucket(*pos, size)].push(*pos);
        }
        self.buckets = buckets;
    }

    /// Number of positions.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether the set is empty.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Whether `pos` is in the set.
    pub fn contains(&self, pos: BlockPos) -> bool {
        !self.buckets.is_empty()
            && self.buckets[Self::bucket(pos, self.buckets.len())].contains(&pos)
    }

    /// The positions in Java's iteration order.
    pub fn iter(&self) -> impl Iterator<Item = BlockPos> + '_ {
        self.buckets.iter().flatten().copied()
    }
}

/// The light work queued for one chunk until the next light pass (Starlight's `ChunkTasks`:
/// `changedPositions` and `changedSectionSet`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PendingLight {
    positions: BlockPosSet,
    /// The latest "only air" value per world section, bottom first; `None` until a section
    /// changes (Java allocates the array on the first change).
    sections: Option<Vec<Option<bool>>>,
}

impl PendingLight {
    /// Nothing queued.
    pub fn new() -> Self {
        Self::default()
    }

    /// Queues a changed block (`checkBlock`).
    pub fn block_changed(&mut self, pos: BlockPos) {
        self.positions.insert(pos);
    }

    /// Queues a section emptiness change of world section `index` (0 = bottom) of a chunk
    /// with `section_count` sections; a later change of the same section replaces the
    /// earlier one. Indices outside the chunk are ignored.
    pub fn section_changed(&mut self, index: usize, section_count: usize, empty: bool) {
        if index >= section_count {
            return;
        }
        let sections = self
            .sections
            .get_or_insert_with(|| vec![None; section_count]);
        if let Some(slot) = sections.get_mut(index) {
            *slot = Some(empty);
        }
    }

    /// Whether nothing is queued.
    pub fn is_empty(&self) -> bool {
        self.positions.is_empty() && self.sections.is_none()
    }

    /// The changed positions, in Paper's order.
    pub fn positions(&self) -> Vec<BlockPos> {
        self.positions.iter().collect()
    }

    /// The section changes, if any section changed (the engine's `changed_sections`).
    pub fn sections_mut(&mut self) -> Option<&mut [Option<bool>]> {
        self.sections.as_deref_mut()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A reference model of `java.util.HashSet<BlockPos>` written independently of
    /// [`BlockPosSet`]: an explicit table with Java's resize split into low and high lists.
    struct JavaModel {
        table: Vec<Vec<BlockPos>>,
        size: usize,
    }

    impl JavaModel {
        fn new() -> Self {
            Self {
                table: Vec::new(),
                size: 0,
            }
        }

        fn add(&mut self, pos: BlockPos) {
            if self.table.is_empty() {
                self.table = vec![Vec::new(); 16];
            }
            let n = self.table.len();
            let hash = java_hash(pos);
            let bin = &mut self.table[hash as usize & (n - 1)];
            if bin.contains(&pos) {
                return;
            }
            bin.push(pos);
            self.size += 1;
            if self.size > n * 3 / 4 {
                let mut next = vec![Vec::new(); n * 2];
                for (j, bin) in self.table.iter().enumerate() {
                    for pos in bin {
                        let hi = java_hash(*pos) as usize & n != 0;
                        next[if hi { j + n } else { j }].push(*pos);
                    }
                }
                self.table = next;
            }
        }

        fn order(&self) -> Vec<BlockPos> {
            self.table.iter().flatten().copied().collect()
        }
    }

    #[test]
    fn hash_is_vec3i_hash_code_spread() {
        // (y + z * 31) * 31 + x = (64 + 3 * 31) * 31 + 2 = 4869, below 2^16: unchanged.
        assert_eq!(java_hash(BlockPos::new(2, 64, 3)), 4869);
        // Negative coordinates wrap like Java ints; the high half folds into the low half.
        let h = (-60i32 + -100 * 31) * 31 + -5;
        let h = h.cast_unsigned();
        assert_eq!(java_hash(BlockPos::new(-5, -60, -100)), h ^ (h >> 16));
    }

    #[test]
    fn iteration_follows_buckets_then_insertion() {
        let mut set = BlockPosSet::new();
        // Hashes 1, 17 and 2: buckets 1, 1 and 2 of the first 16-bucket table.
        let a = BlockPos::new(1, 0, 0);
        let b = BlockPos::new(17, 0, 0);
        let c = BlockPos::new(2, 0, 0);
        for pos in [b, c, a] {
            assert!(set.insert(pos));
        }
        assert!(!set.insert(a));
        assert_eq!(set.iter().collect::<Vec<_>>(), [b, a, c]);
        assert_eq!(set.len(), 3);
        assert!(set.contains(c) && !set.contains(BlockPos::new(3, 0, 0)));
    }

    #[test]
    fn matches_the_java_model_through_several_resizes() {
        let mut set = BlockPosSet::new();
        let mut model = JavaModel::new();
        // A torch-like scatter over a chunk and a vertical run, with repeats.
        let mut seed: u32 = 0x1234_5678;
        for i in 0..400 {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let x = 32 + (seed % 16).cast_signed();
            let z = -48 + ((seed >> 4) % 16).cast_signed();
            let y = -64 + ((seed >> 8) % 120).cast_signed();
            let pos = if i % 7 == 0 {
                BlockPos::new(40, i - 64, -40)
            } else {
                BlockPos::new(x, y, z)
            };
            set.insert(pos);
            model.add(pos);
            assert_eq!(set.iter().collect::<Vec<_>>(), model.order(), "after {i}");
        }
        assert_eq!(set.len(), model.size);
    }

    #[test]
    fn pending_keeps_the_latest_section_value() {
        let mut pending = PendingLight::new();
        assert!(pending.is_empty());
        assert!(pending.sections_mut().is_none());
        pending.section_changed(2, 4, false);
        pending.section_changed(2, 4, true);
        pending.section_changed(9, 4, true);
        assert_eq!(
            pending.sections_mut().map(|s| s.to_vec()),
            Some(vec![None, None, Some(true), None])
        );
        pending.block_changed(BlockPos::new(1, 2, 3));
        pending.block_changed(BlockPos::new(1, 2, 3));
        assert_eq!(pending.positions(), [BlockPos::new(1, 2, 3)]);
        assert!(!pending.is_empty());
    }
}
