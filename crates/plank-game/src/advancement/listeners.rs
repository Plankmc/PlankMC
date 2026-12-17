//! The order in which a player's advancement listeners fire (`PlayerAdvancements`,
//! `SimpleCriterionTrigger.trigger`).
//!
//! Vanilla keeps, per player and per trigger type, a `HashMap` whose keys are the records
//! `(advancement holder, criterion name)`. A trigger walks that map, collects every match,
//! then awards the matches one by one, so the order of two simultaneous completions is the
//! iteration order of that map. The pieces, as read in `PlayerAdvancements` and the JDK's
//! `HashMap` (26.3 and 26.4 are identical here):
//!
//! * The key's hash is `31 * holderHash + criterionHash`, the holder's hash is its id's
//!   (`31 * namespaceHash + pathHash`), and a string hashes like `String.hashCode`. All of it
//!   wraps at 32 bits.
//! * The bucket is `(h ^ h >>> 16) & (capacity - 1)`; the entries of one bucket keep their
//!   insertion order, which a resize preserves.
//! * The table starts at 16 and doubles when the size passes 3/4 of the capacity; it never
//!   shrinks when keys are removed. A bin that already holds 8 entries when another one lands
//!   in it makes the JDK resize a table smaller than 64 instead of treeifying it.
//! * A trigger's map is dropped when it becomes empty, and a later insert starts a new one at
//!   16. On load every unfinished criterion of every unfinished advancement is inserted in the
//!   manager's order (the registry order: the advancement files sorted by path, then the
//!   criteria in file order, which the data keeps sorted); a revoke inserts again, at the end.
//!
//! Not reproduced: a bin of 9 or more entries in a table of 64 or more is treeified by the JDK
//! and its iteration order then follows the tree's linked order, which this module does not
//! model. [`Table::treeified`] records that it happened; with the 26.3 data no bin goes over 5
//! entries at the natural capacities (checked by the tests below), and the small capacities
//! are covered by the resize rule above.

/// The capacity of a map's first table.
pub const INITIAL_CAPACITY: u32 = 16;
/// A bin that holds this many entries before an insert is treeified (or its table resized).
const TREEIFY_BIN: usize = 8;
/// Tables smaller than this are resized instead of treeified.
const MIN_TREEIFY_CAPACITY: u32 = 64;

/// `String.hashCode`.
pub fn java_string_hash(text: &str) -> i32 {
    text.encode_utf16().fold(0_i32, |hash, unit| {
        hash.wrapping_mul(31).wrapping_add(i32::from(unit))
    })
}

/// `Identifier.hashCode`: `31 * namespaceHash + pathHash` (`minecraft` without a namespace).
pub fn identifier_hash(id: &str) -> i32 {
    let (namespace, path) = id.split_once(':').unwrap_or(("minecraft", id));
    java_string_hash(namespace)
        .wrapping_mul(31)
        .wrapping_add(java_string_hash(path))
}

/// The hash of the record `TriggerInstanceKey(advancement, criterion)`.
pub fn key_hash(advancement_id: &str, criterion: &str) -> i32 {
    identifier_hash(advancement_id)
        .wrapping_mul(31)
        .wrapping_add(java_string_hash(criterion))
}

/// The bucket of `hash` in a table of `capacity` (a power of two).
pub const fn bucket(hash: i32, capacity: u32) -> u32 {
    #[allow(clippy::cast_sign_loss, reason = "the bits of the Java int")]
    let bits = hash as u32;
    (bits ^ (bits >> 16)) & (capacity - 1)
}

/// The capacity and size of one trigger's map for one player.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Table {
    /// The table length.
    pub capacity: u32,
    /// The number of keys.
    pub size: u32,
    /// Whether a bin of 9 or more entries landed in a table of 64 or more, whose order this
    /// model does not follow (see the module documentation).
    pub treeified: bool,
}

impl Default for Table {
    fn default() -> Self {
        Self::new()
    }
}

impl Table {
    /// A map's first table.
    pub const fn new() -> Self {
        Self {
            capacity: INITIAL_CAPACITY,
            size: 0,
            treeified: false,
        }
    }

    /// `HashMap.put` of a new key into a bin that holds `in_bin` entries.
    pub fn insert(&mut self, in_bin: usize) {
        if in_bin >= TREEIFY_BIN {
            if self.capacity < MIN_TREEIFY_CAPACITY {
                self.capacity *= 2;
            } else {
                self.treeified = true;
            }
        }
        self.size += 1;
        if self.size > self.capacity / 4 * 3 {
            self.capacity *= 2;
        }
    }

    /// `HashMap.remove` of a present key; the capacity stays. True when the map is now empty
    /// (the trigger drops it).
    pub fn remove(&mut self) -> bool {
        self.size = self.size.saturating_sub(1);
        self.size == 0
    }
}

/// The table of a fresh map after inserting `hashes` in order.
pub fn simulate(hashes: impl IntoIterator<Item = i32>) -> Table {
    let mut table = Table::new();
    let mut seen: Vec<i32> = Vec::new();
    let mut counts = vec![0_usize; INITIAL_CAPACITY as usize];
    for hash in hashes {
        let in_bin = counts[bucket(hash, table.capacity) as usize];
        let before = table.capacity;
        table.insert(in_bin);
        seen.push(hash);
        if table.capacity == before {
            counts[bucket(hash, table.capacity) as usize] += 1;
        } else {
            counts = vec![0; table.capacity as usize];
            for &old in &seen {
                counts[bucket(old, table.capacity) as usize] += 1;
            }
        }
    }
    table
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advancement::AdvancementManager;

    /// The three advancements a ghast kill completes at once, with their criterion names.
    const GHAST: [(&str, &str); 3] = [
        ("minecraft:adventure/kill_all_mobs", "minecraft:ghast"),
        ("minecraft:adventure/kill_a_mob", "minecraft:ghast"),
        ("minecraft:nether/return_to_sender", "killed_ghast"),
    ];

    /// The buckets of the ghast keys and the order they fire in, per capacity.
    fn ghast_order(capacity: u32) -> Vec<(&'static str, u32)> {
        let mut keys: Vec<(&str, u32)> = GHAST
            .iter()
            .map(|&(id, criterion)| (id, bucket(key_hash(id, criterion), capacity)))
            .collect();
        keys.sort_by_key(|&(_, bucket)| bucket);
        keys
    }

    fn names(order: &[(&'static str, u32)]) -> Vec<&'static str> {
        order
            .iter()
            .map(|&(id, _)| id.rsplit('/').next().unwrap())
            .collect()
    }

    #[test]
    fn java_hashes_wrap_like_the_jdk() {
        assert_eq!(java_string_hash(""), 0);
        assert_eq!(java_string_hash("a"), 97);
        assert_eq!(java_string_hash("hello world"), 1_794_106_052);
        // Overflow wraps to a negative int, as in Java.
        assert_eq!(java_string_hash("polygenelubricants"), i32::MIN);
        assert_eq!(
            identifier_hash("minecraft:x"),
            java_string_hash("minecraft")
                .wrapping_mul(31)
                .wrapping_add(120)
        );
        assert_eq!(identifier_hash("x"), identifier_hash("minecraft:x"));
    }

    #[test]
    fn a_ghast_kill_fires_in_the_buckets_the_reference_computed() {
        let rows: [(u32, [(&str, u32); 3]); 5] = [
            (
                128,
                [
                    ("kill_all_mobs", 8),
                    ("kill_a_mob", 61),
                    ("return_to_sender", 79),
                ],
            ),
            (
                64,
                [
                    ("kill_all_mobs", 8),
                    ("return_to_sender", 15),
                    ("kill_a_mob", 61),
                ],
            ),
            (
                32,
                [
                    ("kill_all_mobs", 8),
                    ("return_to_sender", 15),
                    ("kill_a_mob", 29),
                ],
            ),
            (
                16,
                [
                    ("kill_all_mobs", 8),
                    ("kill_a_mob", 13),
                    ("return_to_sender", 15),
                ],
            ),
            (
                256,
                [
                    ("kill_a_mob", 61),
                    ("return_to_sender", 79),
                    ("kill_all_mobs", 136),
                ],
            ),
        ];
        for (capacity, expected) in rows {
            let order = ghast_order(capacity);
            let got: Vec<(&str, u32)> = names(&order)
                .into_iter()
                .zip(order.iter().map(|&(_, bucket)| bucket))
                .collect();
            assert_eq!(got, expected, "capacity {capacity}");
        }
    }

    #[test]
    fn the_table_grows_past_three_quarters_and_never_shrinks() {
        let mut table = Table::new();
        // Hashes that never share a bin below the treeify rule: distinct low bits.
        for size in 1..=12_u32 {
            table.insert(0);
            assert_eq!((table.size, table.capacity), (size, 16), "size {size}");
        }
        table.insert(0);
        assert_eq!((table.size, table.capacity), (13, 32));
        for _ in 14..=24 {
            table.insert(0);
        }
        assert_eq!((table.size, table.capacity), (24, 32));
        table.insert(0);
        assert_eq!((table.size, table.capacity), (25, 64));
        // Removing never shrinks it.
        for _ in 0..20 {
            assert!(!table.remove());
        }
        assert_eq!((table.size, table.capacity), (5, 64));
        // The emptied map is dropped by the caller; a new one starts at 16.
        for _ in 0..4 {
            assert!(!table.remove());
        }
        assert!(table.remove());
        assert_eq!(Table::new().capacity, 16);
    }

    #[test]
    fn a_full_bin_resizes_a_small_table_and_treeifies_a_big_one() {
        let mut table = Table::new();
        table.insert(8);
        assert_eq!(table.capacity, 32, "a small table resizes instead");
        assert!(!table.treeified);
        let mut table = Table {
            capacity: 64,
            size: 3,
            treeified: false,
        };
        table.insert(8);
        assert_eq!(table.capacity, 64);
        assert!(table.treeified);
        // Seven entries in the bin are fine.
        let mut table = Table::new();
        table.insert(7);
        assert_eq!(table.capacity, 16);
    }

    #[test]
    fn simulate_counts_bins_across_resizes() {
        // Eight keys in one bucket of 16, then the ninth makes the table grow once.
        let same_bucket: Vec<i32> = (0..9).map(|i| i * 16).collect();
        let table = simulate(same_bucket);
        assert_eq!((table.size, table.capacity), (9, 32));
        assert_eq!(simulate([]).size, 0);
    }

    /// Every trigger of the 26.3 data, a new player's map: its capacity, and that no bin is
    /// treeified or goes over 5 entries at the natural capacity.
    #[test]
    fn the_vanilla_data_never_treeifies_and_keeps_bins_small() {
        let manager = AdvancementManager::vanilla();
        let mut ghast = None;
        for trigger in manager.triggers() {
            let hashes: Vec<i32> = manager
                .trigger_criteria(trigger)
                .iter()
                .map(|&(a, c)| manager.key_hash(a, c))
                .collect();
            let table = simulate(hashes.iter().copied());
            assert!(!table.treeified, "{trigger} treeified");
            assert_eq!(table.size as usize, hashes.len());
            assert!(table.capacity / 4 * 3 >= table.size, "{trigger}");
            let mut bins = vec![0_usize; table.capacity as usize];
            for &hash in &hashes {
                bins[bucket(hash, table.capacity) as usize] += 1;
            }
            let longest = bins.iter().copied().max().unwrap_or(0);
            assert!(longest <= 5, "{trigger}: a bin of {longest}");
            if trigger == "minecraft:player_killed_entity" {
                ghast = Some((hashes.len(), table.capacity));
            }
        }
        // 89 listeners, a table of 128 for a new player (the reference's own count).
        assert_eq!(ghast, Some((89, 128)));
    }

    /// The small capacities a revoked trigger starts with: a whole trigger's keys inserted into
    /// tables that stay small never meet a full bin below the treeify rule's reach.
    #[test]
    fn small_tables_of_the_vanilla_data_stay_below_a_full_bin() {
        let manager = AdvancementManager::vanilla();
        for trigger in manager.triggers() {
            let hashes: Vec<i32> = manager
                .trigger_criteria(trigger)
                .iter()
                .map(|&(a, c)| manager.key_hash(a, c))
                .collect();
            // Any run of keys in manager order that fits the first three tables.
            for size in [1_usize, 6, 12, 13, 24, 25, 48] {
                let take = size.min(hashes.len());
                let table = simulate(hashes[..take].iter().copied());
                let natural = {
                    let mut capacity = 16;
                    while table.size > capacity / 4 * 3 {
                        capacity *= 2;
                    }
                    capacity
                };
                assert_eq!(table.capacity, natural, "{trigger} first {take}");
            }
        }
    }

    #[test]
    fn the_manager_order_is_the_registry_order() {
        // Registered sorted by the resource path (`<path>.json`): the ids in file-path order
        // equal the manager's indexes, and each advancement's criteria are sorted.
        let manager = AdvancementManager::vanilla();
        let mut previous: Option<String> = None;
        for a in 0..manager.len() {
            let advancement = manager.get(a).unwrap();
            let path = advancement.id.strip_prefix("minecraft:").unwrap();
            let key = format!("{path}.json");
            if let Some(previous) = &previous {
                assert!(previous.as_str() < key.as_str(), "{}", advancement.id);
            }
            previous = Some(key);
            let names: Vec<&str> = advancement
                .criteria
                .iter()
                .map(|c| c.name.as_str())
                .collect();
            let mut sorted = names.clone();
            sorted.sort_unstable();
            assert_eq!(names, sorted, "{}", advancement.id);
        }
    }
}
