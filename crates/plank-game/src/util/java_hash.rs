//! Java `HashSet<BlockPos>` and `HashMap<BlockPos, V>` iteration order (M9 design D24, RS
//! §1.6.4, §1.15), where vanilla's update order depends on it: the redstone wire's
//! seven-position set and the piston's vacated-position map.
//!
//! The rules of `java.util.HashMap` that decide the order, all reproduced here:
//!
//! * the key's hash is `Vec3i.hashCode` ([`block_pos_hash`]) spread by `h ^ (h >>> 16)`
//!   ([`spread`]); its bucket is the spread hash masked by the table length;
//! * the table is allocated at the first put with 16 buckets and doubles when the size passes
//!   three quarters of the length (load factor 0.75), and also when a put makes one bucket
//!   hold 9 entries while the table is shorter than 64 (instead of turning the bucket into a
//!   tree);
//! * iteration visits buckets in index order and, inside a bucket, entries in insertion order;
//!   a doubling splits every bucket into a low half (same index) and a high half (index plus
//!   the old length), each keeping the entries' relative order; a removal keeps the relative
//!   order of the rest; putting a key that is already there replaces its value in place.
//!
//! Together these mean that the entries of a bucket are always in the order their keys were
//! (last) inserted, so the maps here keep their entries in one list already sorted by
//! (bucket, insertion), and a doubling is a stable re-sort by the new bucket index.
//!
//! **Not reproduced: treeified buckets.** A put that makes a bucket hold 9 entries in a table
//! of 64 or more turns the bucket into a red-black tree, whose iteration order differs. That
//! takes 9 keys whose spread hashes share their low 6 bits after two forced doublings: out of
//! reach of the wire's 7 positions and, in practice, of a piston's 12 moved blocks. The maps
//! detect it ([`BlockPosMap::is_treeified`]) and keep their list order from then on; the JDK
//! fixture's single `tree` case is the documented exception of its test (S6).

use plank_types::BlockPos;

/// `Vec3i.hashCode`: `(y + z × 31) × 31 + x`, in Java `int` arithmetic.
pub fn block_pos_hash(pos: BlockPos) -> i32 {
    pos.y
        .wrapping_add(pos.z.wrapping_mul(31))
        .wrapping_mul(31)
        .wrapping_add(pos.x)
}

/// `HashMap.hash`: the key's hash with its high half folded into the low half
/// (`h ^ (h >>> 16)`).
pub fn spread(pos: BlockPos) -> u32 {
    let h = block_pos_hash(pos).cast_unsigned();
    h ^ (h >> 16)
}

/// The table length of the first put (`DEFAULT_INITIAL_CAPACITY`).
const INITIAL_CAPACITY: usize = 16;
/// A put that makes a bucket hold this many entries asks for a tree (`TREEIFY_THRESHOLD` + 1).
const TREEIFY_BUCKET_SIZE: usize = 9;
/// Shorter tables double instead of building a tree (`MIN_TREEIFY_CAPACITY`).
const MIN_TREEIFY_CAPACITY: usize = 64;

/// One entry with its spread hash.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry<V> {
    pos: BlockPos,
    hash: u32,
    value: V,
}

/// A `HashMap<BlockPos, V>` that iterates like Java's; see the module documentation.
///
/// Meant for the small maps vanilla builds per update: every operation scans the entries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockPosMap<V> {
    /// The entries in Java's iteration order: by bucket, then by insertion.
    entries: Vec<Entry<V>>,
    /// The table length: 0 before the first put, then a power of two from 16.
    capacity: usize,
    /// A bucket was turned into a tree: the order is no longer Java's.
    treeified: bool,
}

impl<V> Default for BlockPosMap<V> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            capacity: 0,
            treeified: false,
        }
    }
}

impl<V> BlockPosMap<V> {
    /// An empty map (`new HashMap<>()`: no table until the first put).
    pub fn new() -> Self {
        Self::default()
    }

    /// The bucket of a spread hash in the current table.
    fn bucket(&self, hash: u32) -> usize {
        hash as usize & (self.capacity - 1)
    }

    fn index_of(&self, pos: BlockPos) -> Option<usize> {
        self.entries.iter().position(|e| e.pos == pos)
    }

    /// `put`: the previous value of `pos`. A new key goes to the end of its bucket and may
    /// double the table; a key already there keeps its place.
    pub fn insert(&mut self, pos: BlockPos, value: V) -> Option<V> {
        if let Some(index) = self.index_of(pos) {
            return Some(std::mem::replace(&mut self.entries[index].value, value));
        }
        if self.capacity == 0 {
            self.capacity = INITIAL_CAPACITY;
        }
        let hash = spread(pos);
        let bucket = self.bucket(hash);
        // After the last entry of a bucket at or before ours.
        let at = self
            .entries
            .iter()
            .position(|e| self.bucket(e.hash) > bucket)
            .unwrap_or(self.entries.len());
        self.entries.insert(at, Entry { pos, hash, value });
        let in_bucket = self
            .entries
            .iter()
            .filter(|e| self.bucket(e.hash) == bucket)
            .count();
        if in_bucket >= TREEIFY_BUCKET_SIZE {
            if self.capacity < MIN_TREEIFY_CAPACITY {
                self.double();
            } else {
                self.treeified = true;
            }
        }
        // Load factor 0.75: the threshold is three quarters of the length.
        if self.entries.len() > self.capacity / 4 * 3 {
            self.double();
        }
        None
    }

    /// `resize`: doubles the table, splitting each bucket into its low and high halves with
    /// the entries' relative order kept (a stable sort by the new bucket index).
    fn double(&mut self) {
        self.capacity *= 2;
        let mask = self.capacity - 1;
        self.entries.sort_by_key(|e| e.hash as usize & mask);
    }

    /// `get`.
    pub fn get(&self, pos: BlockPos) -> Option<&V> {
        self.index_of(pos).map(|index| &self.entries[index].value)
    }

    /// `get`, mutable.
    pub fn get_mut(&mut self, pos: BlockPos) -> Option<&mut V> {
        let index = self.index_of(pos)?;
        Some(&mut self.entries[index].value)
    }

    /// `containsKey`.
    pub fn contains_key(&self, pos: BlockPos) -> bool {
        self.index_of(pos).is_some()
    }

    /// `remove`: the value of `pos`, if it was there; the other entries keep their order.
    pub fn remove(&mut self, pos: BlockPos) -> Option<V> {
        let index = self.index_of(pos)?;
        Some(self.entries.remove(index).value)
    }

    /// The entries in Java's iteration order.
    pub fn iter(&self) -> impl Iterator<Item = (BlockPos, &V)> + '_ {
        self.entries.iter().map(|e| (e.pos, &e.value))
    }

    /// The keys in Java's iteration order (`keySet()`).
    pub fn keys(&self) -> impl Iterator<Item = BlockPos> + '_ {
        self.entries.iter().map(|e| e.pos)
    }

    /// Number of entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the map is empty.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The table length Java would have (0 before the first put).
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Whether Java would have turned a bucket into a tree, after which the iteration order
    /// here is no longer Java's (see the module documentation).
    pub fn is_treeified(&self) -> bool {
        self.treeified
    }
}

impl<V> FromIterator<(BlockPos, V)> for BlockPosMap<V> {
    fn from_iter<I: IntoIterator<Item = (BlockPos, V)>>(iter: I) -> Self {
        let mut map = Self::new();
        for (pos, value) in iter {
            map.insert(pos, value);
        }
        map
    }
}

/// A `HashSet<BlockPos>` that iterates like Java's (a `HashMap` whose values are all present).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BlockPosSet {
    map: BlockPosMap<()>,
}

impl BlockPosSet {
    /// An empty set (`new HashSet<>()`, `Sets.newHashSet()`).
    pub fn new() -> Self {
        Self::default()
    }

    /// `add`: whether `pos` was not there yet.
    pub fn insert(&mut self, pos: BlockPos) -> bool {
        self.map.insert(pos, ()).is_none()
    }

    /// `remove`: whether `pos` was there.
    pub fn remove(&mut self, pos: BlockPos) -> bool {
        self.map.remove(pos).is_some()
    }

    /// `contains`.
    pub fn contains(&self, pos: BlockPos) -> bool {
        self.map.contains_key(pos)
    }

    /// The positions in Java's iteration order.
    pub fn iter(&self) -> impl Iterator<Item = BlockPos> + '_ {
        self.map.keys()
    }

    /// Number of positions.
    pub fn len(&self) -> usize {
        self.map.len()
    }

    /// Whether the set is empty.
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// The table length Java would have (0 before the first add).
    pub fn capacity(&self) -> usize {
        self.map.capacity()
    }

    /// Whether Java would have turned a bucket into a tree ([`BlockPosMap::is_treeified`]).
    pub fn is_treeified(&self) -> bool {
        self.map.is_treeified()
    }
}

impl FromIterator<BlockPos> for BlockPosSet {
    fn from_iter<I: IntoIterator<Item = BlockPos>>(iter: I) -> Self {
        let mut set = Self::new();
        set.extend(iter);
        set
    }
}

impl Extend<BlockPos> for BlockPosSet {
    fn extend<I: IntoIterator<Item = BlockPos>>(&mut self, iter: I) {
        for pos in iter {
            self.insert(pos);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::{Direction, relative};

    /// The S6 capture: `xtask/probe/JavaHashCases.java` on JDK 25 (format in its header).
    const FIXTURE: &str = include_str!("../../../../tests/fixtures/26.3/m9/java_hash_cases.txt");

    /// The wire's insertion order (RS §1.6.3): the position, then its neighbours D U N S W E.
    fn wire_positions(pos: BlockPos) -> Vec<BlockPos> {
        std::iter::once(pos)
            .chain(Direction::ALL.map(|d| relative(pos, d)))
            .collect()
    }

    fn wire_set(pos: BlockPos) -> BlockPosSet {
        wire_positions(pos).into_iter().collect()
    }

    /// The wire set's iteration order as indices into the insertion order (the fixture's
    /// `ORDER`).
    fn wire_order(pos: BlockPos) -> String {
        let inserted = wire_positions(pos);
        wire_set(pos)
            .iter()
            .map(|p| {
                let index = inserted.iter().position(|q| *q == p).unwrap();
                char::from(b'0' + u8::try_from(index).unwrap())
            })
            .collect()
    }

    fn coords(text: &str) -> BlockPos {
        let v: Vec<i32> = text
            .split_whitespace()
            .map(|n| n.parse().unwrap())
            .collect();
        assert_eq!(v.len(), 3, "{text}");
        BlockPos::new(v[0], v[1], v[2])
    }

    /// Runs one fixture map case: the iteration order (key numbers, `-` when empty), the
    /// capacity and whether a bucket was treeified.
    fn run_map_case(origin: BlockPos, ops: &str) -> (String, usize, bool) {
        let mut map = BlockPosMap::new();
        let mut keys: Vec<BlockPos> = Vec::new();
        for (step, op) in ops.split_whitespace().enumerate() {
            if let Some(offset) = op.strip_prefix('+') {
                let d: Vec<i32> = offset.split(',').map(|n| n.parse().unwrap()).collect();
                let pos = BlockPos::new(origin.x + d[0], origin.y + d[1], origin.z + d[2]);
                keys.push(pos);
                assert!(map.insert(pos, step).is_none(), "{op} is a new key");
            } else if let Some(k) = op.strip_prefix('-') {
                map.remove(keys[k.parse::<usize>().unwrap()]);
            } else if let Some(k) = op.strip_prefix('=') {
                map.insert(keys[k.parse::<usize>().unwrap()], step);
            } else {
                panic!("unknown op {op}");
            }
        }
        let order: Vec<String> = map
            .keys()
            .map(|p| keys.iter().position(|q| *q == p).unwrap().to_string())
            .collect();
        let order = if order.is_empty() {
            "-".to_owned()
        } else {
            order.join(" ")
        };
        (order, map.capacity(), map.is_treeified())
    }

    #[test]
    fn vec3i_hash_and_spread() {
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
        assert_eq!(
            block_pos_hash(BlockPos::new(0, 0, 30_000_000)),
            30_000_000_i32.wrapping_mul(31 * 31)
        );
        // RS §1.6.4's worked example: the centre and its north neighbour at (0, 64, 0).
        assert_eq!(block_pos_hash(BlockPos::new(0, 64, 0)), 1984);
        assert_eq!(block_pos_hash(BlockPos::new(0, 64, -1)), 1023);
        // The spread folds the high half in: -1 hashes to all ones; the spread keeps the high
        // half and clears the low one.
        let minus_one = BlockPos::new(-1, 0, 0);
        assert_eq!(block_pos_hash(minus_one), -1);
        assert_eq!(spread(minus_one), 0xFFFF_0000);
    }

    #[test]
    fn wire_set_order_at_origin_and_minus_one() {
        // RS §1.6.4: centre, down, south, east, up, north, west at (0, 64, 0) ...
        let at = BlockPos::new(0, 64, 0);
        let [down, up, north, south, west, east] = Direction::ALL.map(|d| relative(at, d));
        let order: Vec<BlockPos> = wire_set(at).iter().collect();
        assert_eq!(order, [at, down, south, east, up, north, west]);
        assert_eq!(wire_order(at), "0146235");
        // ... and up, north, west, centre, down, south, east at (-1, 64, -1).
        let at = BlockPos::new(-1, 64, -1);
        let [down, up, north, south, west, east] = Direction::ALL.map(|d| relative(at, d));
        let order: Vec<BlockPos> = wire_set(at).iter().collect();
        assert_eq!(order, [up, north, west, at, down, south, east]);
        assert_eq!(wire_order(at), "2350146");
    }

    #[test]
    fn wire_set_order_matches_the_s1_paper_trace() {
        // S1: Paper's wire at (3, -60, -3) sent its seven updates from D, S, E, the centre,
        // U, N, W: the fixture's line `set 3 -60 -3 1460235`.
        let at = BlockPos::new(3, -60, -3);
        let [down, up, north, south, west, east] = Direction::ALL.map(|d| relative(at, d));
        let order: Vec<BlockPos> = wire_set(at).iter().collect();
        assert_eq!(order, [down, south, east, at, up, north, west]);
        assert_eq!(wire_order(at), "1460235");
        assert!(FIXTURE.lines().any(|l| l == "set 3 -60 -3 1460235"));
    }

    #[test]
    fn java_hash_matches_jdk_fixture() {
        let (mut sets, mut maps, mut trees) = (0, 0, 0);
        for line in FIXTURE.lines() {
            if let Some(rest) = line.strip_prefix("set ") {
                let (position, expected) = rest.rsplit_once(' ').unwrap();
                let pos = coords(position);
                assert_eq!(wire_order(pos), expected, "{line}");
                assert_eq!(wire_set(pos).capacity(), 16, "{line}");
                sets += 1;
            } else if let Some(rest) = line.strip_prefix("map ") {
                let parts: Vec<&str> = rest.split(" | ").map(str::trim).collect();
                assert_eq!(parts.len(), 4, "{line}");
                let (order, capacity, treeified) = run_map_case(coords(parts[0]), parts[1]);
                let mut tail = parts[3].split_whitespace();
                assert_eq!(tail.next(), Some("cap"), "{line}");
                let expected_capacity: usize = tail.next().unwrap().parse().unwrap();
                let expected_tree = tail.next() == Some("tree");
                assert_eq!(capacity, expected_capacity, "capacity: {line}");
                assert_eq!(treeified, expected_tree, "tree: {line}");
                if expected_tree {
                    // The documented exception (S6 answer 5): a tree bin iterates root first,
                    // which the emulation does not reproduce; it only detects the case.
                    trees += 1;
                } else {
                    assert_eq!(order, parts[2], "order: {line}");
                }
                maps += 1;
            }
        }
        assert_eq!((sets, maps, trees), (656, 154, 1));
    }

    #[test]
    fn map_removal_and_small_table_resize() {
        // Nine keys in bucket 5 of 16, alternating between buckets 5 and 21 of 32 (the S6
        // designed sequence).
        let keys: Vec<BlockPos> = [
            (15, -15, -4),
            (9, -15, -14),
            (13, -15, -2),
            (7, -15, -12),
            (11, -15, 0),
            (5, -15, -10),
            (14, -15, 8),
            (3, -15, -8),
            (12, -15, 10),
        ]
        .iter()
        .map(|&(x, y, z)| BlockPos::new(x, y, z))
        .collect();
        for (i, key) in keys.iter().enumerate() {
            assert_eq!(spread(*key) & 15, 5);
            assert_eq!(spread(*key) & 31, if i % 2 == 0 { 5 } else { 21 });
        }
        let order = |map: &BlockPosMap<usize>| map.iter().map(|(_, v)| *v).collect::<Vec<_>>();
        let mut map = BlockPosMap::new();
        assert_eq!(map.capacity(), 0, "no table before the first put");
        // Eight in one bucket of 16 keep insertion order ...
        for (i, key) in keys.iter().take(8).enumerate() {
            map.insert(*key, i);
        }
        assert_eq!(order(&map), [0, 1, 2, 3, 4, 5, 6, 7]);
        assert_eq!(map.capacity(), 16);
        // ... the ninth doubles the table (16 < 64) instead of a tree: the low half, then the
        // high half, each in insertion order.
        map.insert(keys[8], 8);
        assert_eq!(map.capacity(), 32);
        assert_eq!(order(&map), [0, 2, 4, 6, 8, 1, 3, 5, 7]);
        assert!(!map.is_treeified());
        // Removals keep the relative order of the rest.
        assert_eq!(map.remove(keys[2]), Some(2));
        assert_eq!(map.remove(keys[2]), None);
        assert_eq!(order(&map), [0, 4, 6, 8, 1, 3, 5, 7]);
        map.remove(keys[3]);
        assert_eq!(order(&map), [0, 4, 6, 8, 1, 5, 7]);
        // A new key lands at the end of its bucket; a repeated put keeps the key's place.
        let new_key = BlockPos::new(9, -13, 15);
        assert_eq!(spread(new_key) & 31, 5);
        map.insert(new_key, 9);
        assert_eq!(order(&map), [0, 4, 6, 8, 9, 1, 5, 7]);
        assert_eq!(map.insert(keys[0], 10), Some(0));
        assert_eq!(order(&map), [10, 4, 6, 8, 9, 1, 5, 7]);
        assert_eq!(map.get(keys[0]), Some(&10));
        *map.get_mut(keys[0]).unwrap() = 12;
        assert_eq!(map.get(keys[0]), Some(&12));
        assert_eq!(map.len(), 8);
        // A key removed and put again goes to the end of its bucket.
        map.remove(keys[0]);
        map.insert(keys[0], 11);
        assert_eq!(order(&map), [4, 6, 8, 9, 11, 1, 5, 7]);
        // Removals never shrink the table.
        for key in keys.iter().chain([&new_key]) {
            map.remove(*key);
        }
        assert!(map.is_empty());
        assert_eq!(map.capacity(), 32);
    }

    #[test]
    fn load_factor_doubles_at_the_thirteenth_key() {
        // (0, 0, z) hashes to 961·z: bucket z of 16 and of 32 for small z. Twelve keys fit a
        // table of 16 (threshold 12), the thirteenth doubles it.
        let mut set = BlockPosSet::new();
        for z in 0..12 {
            set.insert(BlockPos::new(0, 0, z));
            assert_eq!(set.capacity(), 16);
        }
        set.insert(BlockPos::new(0, 0, 12));
        assert_eq!(set.capacity(), 32);
        let buckets: Vec<u32> = set.iter().map(|p| spread(p) & 31).collect();
        assert!(buckets.windows(2).all(|w| w[0] <= w[1]), "{buckets:?}");
    }

    #[test]
    fn set_and_map_semantics() {
        let a = BlockPos::new(1, 2, 3);
        let b = BlockPos::new(-4, 5, -6);
        let mut set = BlockPosSet::new();
        assert!(set.is_empty());
        assert!(set.insert(a));
        assert!(!set.insert(a));
        assert!(set.insert(b));
        assert!(set.contains(a) && set.contains(b));
        assert_eq!(set.len(), 2);
        assert!(set.remove(a));
        assert!(!set.remove(a));
        assert_eq!(set.iter().collect::<Vec<_>>(), [b]);
        let mut extended = BlockPosSet::new();
        extended.extend([b, b]);
        assert_eq!(extended.iter().collect::<Vec<_>>(), [b]);
        let map: BlockPosMap<i32> = [(a, 1), (b, 2), (a, 3)].into_iter().collect();
        assert_eq!(map.len(), 2);
        assert_eq!(map.get(a), Some(&3));
        assert!(map.contains_key(b));
    }
}
