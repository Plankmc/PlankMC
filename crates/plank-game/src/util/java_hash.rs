//! Java `HashSet<BlockPos>` and `HashMap<BlockPos, V>` iteration order (M9 design D24, RS
//! §1.6.4, §1.15): the `Vec3i` hash with `HashMap`'s spreading, buckets in index order,
//! insertion order inside a bucket, removals keeping the relative order, the table doubling at
//! load factor 0.75 (and when a bucket reaches 9 entries in a table under 64). The redstone
//! wire's seven-position set and the piston's vacated-position map iterate in this order.
//!
//! W0 stub (package R2): the types keep insertion order; package R2 reproduces the JDK's and
//! tests it against the S6 fixture.

use plank_types::BlockPos;

/// `Vec3i.hashCode`: `(y + z × 31) × 31 + x`, in Java `int` arithmetic.
pub fn block_pos_hash(pos: BlockPos) -> i32 {
    pos.y
        .wrapping_add(pos.z.wrapping_mul(31))
        .wrapping_mul(31)
        .wrapping_add(pos.x)
}

/// A `HashSet<BlockPos>` that iterates like Java's.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BlockPosSet {
    entries: Vec<BlockPos>,
}

impl BlockPosSet {
    /// An empty set (Java's default capacity).
    pub fn new() -> Self {
        Self::default()
    }

    /// `add`: whether `pos` was not there yet.
    pub fn insert(&mut self, pos: BlockPos) -> bool {
        if self.entries.contains(&pos) {
            return false;
        }
        self.entries.push(pos);
        true
    }

    /// `remove`: whether `pos` was there.
    pub fn remove(&mut self, pos: BlockPos) -> bool {
        let before = self.entries.len();
        self.entries.retain(|p| *p != pos);
        self.entries.len() != before
    }

    /// `contains`.
    pub fn contains(&self, pos: BlockPos) -> bool {
        self.entries.contains(&pos)
    }

    /// The positions in Java's iteration order.
    pub fn iter(&self) -> impl Iterator<Item = BlockPos> + '_ {
        self.entries.iter().copied()
    }

    /// Number of positions.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the set is empty.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// A `HashMap<BlockPos, V>` that iterates like Java's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockPosMap<V> {
    entries: Vec<(BlockPos, V)>,
}

impl<V> Default for BlockPosMap<V> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
        }
    }
}

impl<V> BlockPosMap<V> {
    /// An empty map (Java's default capacity).
    pub fn new() -> Self {
        Self::default()
    }

    /// `put`: the previous value of `pos`.
    pub fn insert(&mut self, pos: BlockPos, value: V) -> Option<V> {
        if let Some((_, old)) = self.entries.iter_mut().find(|(p, _)| *p == pos) {
            return Some(std::mem::replace(old, value));
        }
        self.entries.push((pos, value));
        None
    }

    /// `get`.
    pub fn get(&self, pos: BlockPos) -> Option<&V> {
        self.entries.iter().find(|(p, _)| *p == pos).map(|(_, v)| v)
    }

    /// `remove`.
    pub fn remove(&mut self, pos: BlockPos) -> Option<V> {
        let index = self.entries.iter().position(|(p, _)| *p == pos)?;
        Some(self.entries.remove(index).1)
    }

    /// The entries in Java's iteration order.
    pub fn iter(&self) -> impl Iterator<Item = (BlockPos, &V)> + '_ {
        self.entries.iter().map(|(p, v)| (*p, v))
    }

    /// Number of entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the map is empty.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vec3i_hash() {
        assert_eq!(
            block_pos_hash(BlockPos::new(1, 2, 3)),
            (2 + 3 * 31) * 31 + 1
        );
        // Java int overflow wraps.
        assert_eq!(
            block_pos_hash(BlockPos::new(i32::MAX, 0, 0)),
            i32::MAX,
            "x is added last"
        );
    }
}
