//! Gossip (M11e GP): the reputation a villager keeps about players, per subject UUID.
//!
//! Vanilla stores `HashMap<UUID, EntityGossips>` where each `EntityGossips` is an
//! `Object2IntOpenHashMap<GossipType>`: five gossip types with a weight, a maximum, a daily
//! decay and a transfer decay ([`GossipType`]). The map's iteration order is part of the
//! behaviour: weighted gossip transfer walks the entries in it, so the same seed selects
//! different entries when the order changes. Plank reproduces `java.util.HashMap`'s iteration
//! order for the subject map exactly (`UuidMap`: bucket index from the spread UUID hash,
//! insertion order inside a bucket, doubling at a 0.75 load factor, stable bucket splits).
//! The inner type map is a fastutil open hash map keyed by enum constants, so its order is
//! JVM identity-hash order: it changes between Paper runs and cannot be reproduced, so Plank
//! iterates the types in declaration order ([`GossipType::ALL`]). Multi-type-per-subject
//! transfer is therefore deterministic here but is not claimed to match a particular JVM run.
//!
//! The `Gossips` codec is lossless in Plank: a list element the typed model cannot read
//! (unknown type, bad target, non-positive value, missing field) is kept verbatim and written
//! back, and known entries keep nothing but their vanilla fields. Vanilla instead fails the
//! whole `Gossips` read on one bad element, leaving the container empty. Duplicate
//! `(Target, Type)` entries collapse last-wins, as vanilla's codec constructor does with
//! `Map.put`.
//!
//! [`Reputation`] and the `reputation_of`/`assign_reputation`/`reputations` methods expose
//! Paper's villager reputation API (`com.destroystokyo.paper.entity.villager.Reputation`);
//! [`GossipContainer::exchange`], [`GossipContainer::maybe_decay`] and
//! [`GossipContainer::on_reputation_event`] are the container parts of `Villager`'s gossip
//! exchange, decay clock and reputation events.

use plank_nbt::{Compound, Tag};

use crate::util::java_random::JavaRandom;

#[cfg(test)]
mod tests;

/// `Villager.GOSSIP_COOLDOWN`: ticks before two villagers exchange gossip again.
pub const GOSSIP_COOLDOWN: i64 = 1200;
/// `Villager.GOSSIP_DECAY_INTERVAL`: ticks between two daily gossip decays.
pub const GOSSIP_DECAY_INTERVAL: i64 = 24_000;
/// `Villager.MAX_GOSSIP_TOPICS`: weighted gossip samples per exchange.
pub const MAX_GOSSIP_TOPICS: i32 = 10;

/// `GossipType`: the five kinds of gossip, named as the codec stores them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GossipType {
    /// `major_negative`.
    MajorNegative,
    /// `minor_negative`.
    MinorNegative,
    /// `minor_positive`.
    MinorPositive,
    /// `major_positive`.
    MajorPositive,
    /// `trading`.
    Trading,
}

impl GossipType {
    /// Every type, in the enum's declaration order.
    pub const ALL: [Self; 5] = [
        Self::MajorNegative,
        Self::MinorNegative,
        Self::MinorPositive,
        Self::MajorPositive,
        Self::Trading,
    ];

    /// `GossipType.REPUTATION_CHANGE_PER_EVENT`.
    pub const REPUTATION_CHANGE_PER_EVENT: i32 = 25;
    /// `GossipType.REPUTATION_CHANGE_PER_EVERLASTING_MEMORY`.
    pub const REPUTATION_CHANGE_PER_EVERLASTING_MEMORY: i32 = 20;
    /// `GossipType.REPUTATION_CHANGE_PER_TRADE`.
    pub const REPUTATION_CHANGE_PER_TRADE: i32 = 2;

    /// The type's position in declaration order, the index into the per-subject values.
    const fn index(self) -> usize {
        match self {
            Self::MajorNegative => 0,
            Self::MinorNegative => 1,
            Self::MinorPositive => 2,
            Self::MajorPositive => 3,
            Self::Trading => 4,
        }
    }

    /// The stored name (`getSerializedName`).
    pub const fn name(self) -> &'static str {
        match self {
            Self::MajorNegative => "major_negative",
            Self::MinorNegative => "minor_negative",
            Self::MinorPositive => "minor_positive",
            Self::MajorPositive => "major_positive",
            Self::Trading => "trading",
        }
    }

    /// The type of a stored name, `None` for an unknown one.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name() == name)
    }

    /// Reputation multiplier.
    pub const fn weight(self) -> i32 {
        match self {
            Self::MajorNegative => -5,
            Self::MinorNegative => -1,
            Self::MinorPositive | Self::Trading => 1,
            Self::MajorPositive => 5,
        }
    }

    /// Maximum value when adding gossip.
    pub const fn maximum(self) -> i32 {
        match self {
            Self::MajorNegative => 100,
            Self::MinorNegative => 200,
            Self::MinorPositive | Self::Trading => 25,
            Self::MajorPositive => 20,
        }
    }

    /// Value lost on a daily decay.
    pub const fn daily_decay(self) -> i32 {
        match self {
            Self::MajorNegative => 10,
            Self::MinorNegative => 20,
            Self::MinorPositive => 1,
            Self::MajorPositive => 0,
            Self::Trading => 2,
        }
    }

    /// Value lost on transfer.
    pub const fn transfer_decay(self) -> i32 {
        match self {
            Self::MajorNegative => 10,
            Self::MinorNegative | Self::MajorPositive | Self::Trading => 20,
            Self::MinorPositive => 5,
        }
    }
}

/// One gossip: a subject, a type and its value (`GossipContainer.GossipEntry`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GossipEntry {
    /// The subject's UUID as the 128-bit value (`UUIDUtil.CODEC`'s four ints, big endian).
    pub target: u128,
    /// The gossip type.
    pub kind: GossipType,
    /// The stored value (always at least [`GossipContainer::DISCARD_THRESHOLD`] unless a
    /// plugin assigned it through [`Reputation`]).
    pub value: i32,
}

/// Paper's `com.destroystokyo.paper.entity.villager.Reputation`: values by type, where a type
/// can be absent (`has`) and an assigned zero removes it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reputation {
    /// The assigned value per type; `None` is `ReputationType` not set.
    values: [Option<i32>; 5],
}

impl Reputation {
    /// An empty reputation (`new Reputation()`).
    pub fn new() -> Self {
        Self::default()
    }

    /// `getReputation`: the value of a type, zero when not set.
    pub fn get(&self, kind: GossipType) -> i32 {
        self.values[kind.index()].unwrap_or(0)
    }

    /// `setReputation`: assigns a value, marking the type as set.
    pub fn set(&mut self, kind: GossipType, value: i32) {
        self.values[kind.index()] = Some(value);
    }

    /// `hasReputationSet`: whether a value is set for the type.
    pub fn has(&self, kind: GossipType) -> bool {
        self.values[kind.index()].is_some()
    }

    /// The types with a value set (`getReputationsSet`), in declaration order.
    pub fn types(&self) -> impl Iterator<Item = GossipType> + '_ {
        GossipType::ALL.into_iter().filter(|kind| self.has(*kind))
    }
}

/// `GossipContainer.EntityGossips`: the values one subject accumulated, by type.
///
/// Vanilla backs this with an `Object2IntOpenHashMap<GossipType>` whose iteration order is
/// the JVM's identity-hash order of the enum constants: it changes between Paper runs (two
/// runs gave `trading` before and after `minor_positive`), so Plank iterates in
/// [`GossipType::ALL`] declaration order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct EntityGossips {
    values: [Option<i32>; 5],
}

impl EntityGossips {
    fn get(&self, kind: GossipType) -> Option<i32> {
        self.values[kind.index()]
    }

    fn get_or_zero(&self, kind: GossipType) -> i32 {
        self.get(kind).unwrap_or(0)
    }

    fn put(&mut self, kind: GossipType, value: i32) {
        self.values[kind.index()] = Some(value);
    }

    /// Drops one kind from the record; true when the record holds nothing afterwards.
    fn remove(&mut self, kind: GossipType) -> bool {
        self.values[kind.index()] = None;
        self.is_empty()
    }

    fn is_empty(&self) -> bool {
        self.values.iter().all(Option::is_none)
    }

    fn len(&self) -> usize {
        self.values.iter().filter(|value| value.is_some()).count()
    }

    /// The entries in Plank's deterministic order (declaration order).
    fn iter(&self) -> impl Iterator<Item = (GossipType, i32)> + '_ {
        GossipType::ALL
            .into_iter()
            .filter_map(|kind| self.get(kind).map(|value| (kind, value)))
    }

    /// `EntityGossips.weightedValue`: the weighted sum, in Java `int` arithmetic.
    fn weighted_value(&self, filter: impl Fn(GossipType) -> bool) -> i32 {
        self.iter()
            .filter(|(kind, _)| filter(*kind))
            .fold(0_i32, |sum, (kind, value)| {
                sum.wrapping_add(value.wrapping_mul(kind.weight()))
            })
    }

    /// `EntityGossips.decay`: every value loses its type's daily decay, and entries that fall
    /// below [`GossipContainer::DISCARD_THRESHOLD`] are removed.
    fn decay(&mut self) {
        for kind in GossipType::ALL {
            if let Some(value) = self.get(kind) {
                let value = value.wrapping_sub(kind.daily_decay());
                if value < GossipContainer::DISCARD_THRESHOLD {
                    self.remove(kind);
                } else {
                    self.put(kind, value);
                }
            }
        }
    }

    /// `Map.merge` with `GossipContainer.mergeValuesForAddition` followed by
    /// `makeSureValueIsntTooLowOrTooHigh`. True when the record holds nothing
    /// afterwards: the merged value fell below the discard threshold and no other
    /// kind is stored.
    fn merge_add(&mut self, topic: GossipType, delta: i32) -> bool {
        let merged = match self.get(topic) {
            Some(held) => {
                let joined = held.wrapping_add(delta);
                if joined > topic.maximum() {
                    topic.maximum().max(held)
                } else {
                    joined
                }
            }
            None => delta,
        };
        self.put(topic, merged);
        // The cap is applied before the discard test below, in that order.
        if self.get_or_zero(topic) > topic.maximum() {
            self.put(topic, topic.maximum());
        }
        if self.get_or_zero(topic) < GossipContainer::DISCARD_THRESHOLD {
            self.remove(topic)
        } else {
            false
        }
    }

    /// `Map.merge` with `GossipContainer.mergeValuesForTransfer` (`Math.max`).
    fn merge_max(&mut self, kind: GossipType, value: i32) {
        let merged = self.get(kind).map_or(value, |old| old.max(value));
        self.put(kind, merged);
    }

    /// Paper's `asReputation`.
    fn as_reputation(&self) -> Reputation {
        let mut reputation = Reputation::new();
        for (kind, value) in self.iter() {
            reputation.set(kind, value);
        }
        reputation
    }

    /// Paper's `assignFromReputation`: every set type is assigned, a zero removes it.
    fn assign_from_reputation(&mut self, reputation: &Reputation) {
        for kind in GossipType::ALL {
            if reputation.has(kind) {
                let value = reputation.get(kind);
                if value == 0 {
                    self.remove(kind);
                } else {
                    self.put(kind, value);
                }
            }
        }
    }
}

/// `UUID.hashCode` of the four 32-bit halves, in Java `int` arithmetic.
#[allow(clippy::cast_possible_truncation)] // each 32-bit half is reinterpreted as a Java int
fn uuid_hash(target: u128) -> i32 {
    let high = (target >> 64) as u64;
    let low = target as u64;
    ((high >> 32) ^ high ^ (low >> 32) ^ low) as i32
}

/// `HashMap.hash`: the key hash with its high half folded into the low half.
fn spread(target: u128) -> u32 {
    let hash = uuid_hash(target).cast_unsigned();
    hash ^ (hash >> 16)
}

/// A `HashMap<UUID, V>` that iterates like Java's.
///
/// The rules of `java.util.HashMap` that decide the order: the table starts empty and is
/// allocated with 16 buckets on the first put, doubles when the size passes three quarters
/// of its length, and a doubling splits every bucket into a low half (same index) and a high
/// half (index plus the old length), each keeping the entries' relative order. Iteration
/// visits buckets in index order and entries in insertion order inside a bucket; removing an
/// entry keeps the order of the rest, and putting a key already there replaces its value in
/// place.
///
/// Not reproduced: treeified buckets (9 entries whose spread hashes share their low six bits
/// in a table of 64 or more). A gossip container holds a handful of subjects, so the case is
/// out of reach in practice; the entries then keep insertion order.
#[derive(Debug, Clone, Default)]
struct UuidMap<V> {
    /// Buckets in index order, each entry list in Java's node order.
    table: Vec<Vec<(u128, V)>>,
    /// Number of entries (`HashMap.size`).
    len: usize,
}

impl<V> UuidMap<V> {
    /// The first table length (`DEFAULT_INITIAL_CAPACITY`).
    const INITIAL_CAPACITY: usize = 16;

    /// The bucket of a spread hash in the current table.
    fn bucket(&self, hash: u32) -> usize {
        hash as usize & (self.table.len() - 1)
    }

    /// Where `target` is: bucket index and position inside it.
    fn locate(&self, target: u128) -> Option<(usize, usize)> {
        if self.table.is_empty() {
            return None;
        }
        let bucket = self.bucket(spread(target));
        self.table[bucket]
            .iter()
            .position(|(key, _)| *key == target)
            .map(|index| (bucket, index))
    }

    /// `get`.
    fn get(&self, target: &u128) -> Option<&V> {
        let (bucket, index) = self.locate(*target)?;
        Some(&self.table[bucket][index].1)
    }

    /// `get`, mutable.
    fn get_mut(&mut self, target: &u128) -> Option<&mut V> {
        let (bucket, index) = self.locate(*target)?;
        Some(&mut self.table[bucket][index].1)
    }

    /// `computeIfAbsent`: the value of `target`, created (and inserted) when absent.
    fn get_or_insert_with(&mut self, target: u128, create: impl FnOnce() -> V) -> &mut V {
        if let Some((bucket, index)) = self.locate(target) {
            return &mut self.table[bucket][index].1;
        }
        if self.table.is_empty() {
            self.table = (0..Self::INITIAL_CAPACITY).map(|_| Vec::new()).collect();
        }
        let bucket = self.bucket(spread(target));
        self.table[bucket].push((target, create()));
        self.len += 1;
        if self.len > self.table.len() / 4 * 3 {
            self.resize();
        }
        // A resize redistributes the entry; find it again (it is there).
        for bucket in &mut self.table {
            for (key, value) in bucket {
                if *key == target {
                    return value;
                }
            }
        }
        unreachable!("the entry was inserted into the table")
    }

    /// `put`: the previous value of `target`, if any. A new key is appended to its bucket.
    fn insert(&mut self, target: u128, value: V) -> Option<V> {
        if let Some((bucket, index)) = self.locate(target) {
            return Some(std::mem::replace(&mut self.table[bucket][index].1, value));
        }
        if self.table.is_empty() {
            self.table = (0..Self::INITIAL_CAPACITY).map(|_| Vec::new()).collect();
        }
        let bucket = self.bucket(spread(target));
        self.table[bucket].push((target, value));
        self.len += 1;
        if self.len > self.table.len() / 4 * 3 {
            self.resize();
        }
        None
    }

    /// `remove`: the value of `target`, if it was there.
    fn remove(&mut self, target: &u128) -> Option<V> {
        let (bucket, index) = self.locate(*target)?;
        self.len -= 1;
        Some(self.table[bucket].remove(index).1)
    }

    /// `resize`: doubles the table and splits every bucket into its low and high halves,
    /// each keeping the entries' relative order.
    fn resize(&mut self) {
        let old = std::mem::take(&mut self.table);
        let capacity = old.len() * 2;
        self.table = (0..capacity).map(|_| Vec::new()).collect();
        for bucket in old {
            for (key, value) in bucket {
                let index = self.bucket(spread(key));
                self.table[index].push((key, value));
            }
        }
    }

    /// Keeps the entries `keep` accepts, updating the size.
    fn retain_mut(&mut self, mut keep: impl FnMut(&u128, &mut V) -> bool) {
        let mut len = 0;
        for bucket in &mut self.table {
            bucket.retain_mut(|(key, value)| keep(key, value));
            len += bucket.len();
        }
        self.len = len;
    }

    /// The entries in Java's iteration order.
    fn iter(&self) -> impl Iterator<Item = (u128, &V)> + '_ {
        self.table
            .iter()
            .flat_map(|bucket| bucket.iter().map(|(key, value)| (*key, value)))
    }

    /// Number of entries.
    fn len(&self) -> usize {
        self.len
    }

    /// Whether the map is empty.
    fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// `clear`: empties the map but keeps the table length, as Java's does.
    fn clear(&mut self) {
        for bucket in &mut self.table {
            bucket.clear();
        }
        self.len = 0;
    }
}

/// `GossipContainer`: the gossip a mob keeps about subjects, plus the codec entries the typed
/// model does not understand.
#[derive(Debug, Clone, Default)]
pub struct GossipContainer {
    /// `gossips`: subject to values, iterated in Java `HashMap` order.
    subjects: UuidMap<EntityGossips>,
    /// Codec list elements the typed model cannot read, kept verbatim for a lossless round
    /// trip. They are written after the known entries.
    unknown: Vec<Tag>,
}

impl GossipContainer {
    /// `GossipContainer.DISCARD_THRESHOLD`: values below it are discarded.
    pub const DISCARD_THRESHOLD: i32 = 2;

    /// An empty container.
    pub fn new() -> Self {
        Self::default()
    }

    /// `GossipContainer.add`: adds `change` under the type's cap, then discards a result
    /// below the threshold. The subject's record is fetched or created before the merge,
    /// even when the merged result is discarded.
    pub fn add(&mut self, about: u128, topic: GossipType, delta: i32) {
        // The subject's record is fetched or created before the merge runs, even when
        // the merged result is then discarded.
        let emptied = {
            let record = self
                .subjects
                .get_or_insert_with(about, EntityGossips::default);
            record.merge_add(topic, delta)
        };
        if emptied {
            self.subjects.remove(&about);
        }
    }

    /// `remove(target, type, amount)`: `add` of the negated amount.
    pub fn remove(&mut self, target: u128, kind: GossipType, amount: i32) {
        self.add(target, kind, amount.wrapping_neg());
    }

    /// `GossipContainer.remove(target, type)`: drops one entry from the subject's
    /// record, and the subject itself when that was its last entry.
    pub fn remove_type(&mut self, subject: u128, kind: GossipType) {
        let emptied = match self.subjects.get_mut(&subject) {
            Some(record) => record.remove(kind),
            None => false,
        };
        if emptied {
            self.subjects.remove(&subject);
        }
    }

    /// `remove(type)`: drops that type from every subject.
    pub fn remove_all(&mut self, kind: GossipType) {
        self.subjects.retain_mut(|_, gossips| !gossips.remove(kind));
    }

    /// `clear`: drops every subject's gossip, keeping the table length as Java's `clear`
    /// does. The verbatim codec entries are kept: they are not gossip the container owns.
    pub fn clear(&mut self) {
        self.subjects.clear();
    }

    /// `putAll`: merges every entry of `other`, overwriting existing values; the verbatim
    /// codec entries are appended.
    pub fn put_all(&mut self, other: &Self) {
        for (target, gossips) in other.subjects.iter() {
            if let Some(mine) = self.subjects.get_mut(&target) {
                for (kind, value) in gossips.iter() {
                    mine.put(kind, value);
                }
            } else {
                self.subjects.insert(target, gossips.clone());
            }
        }
        self.unknown.extend_from_slice(&other.unknown);
    }

    /// `GossipContainer.copy`: a fresh container with every entry merged by `putAll`.
    ///
    /// [`Clone`] keeps the subject table exactly; this rebuilds it as vanilla does, so a
    /// container that once grew and shrank iterates in the fresh capacity's order. The
    /// zombie infection path uses vanilla's copy.
    #[must_use]
    pub fn copy(&self) -> Self {
        let mut container = Self::default();
        container.put_all(self);
        container
    }

    /// `decay`: one daily decay for every entry, dropping emptied subjects.
    pub fn decay(&mut self) {
        self.subjects.retain_mut(|_, gossips| {
            gossips.decay();
            !gossips.is_empty()
        });
    }

    /// `getReputation(entity, types)`: the weighted sum, in Java `int` arithmetic.
    pub fn reputation(&self, target: u128) -> i32 {
        self.reputation_filtered(target, |_| true)
    }

    /// `getReputation` with a type filter.
    pub fn reputation_filtered(&self, target: u128, filter: impl Fn(GossipType) -> bool) -> i32 {
        self.subjects
            .get(&target)
            .map_or(0, |gossips| gossips.weighted_value(filter))
    }

    /// The stored value of one subject and type (`getGossipEntries` for one entry).
    pub fn value(&self, target: u128, kind: GossipType) -> Option<i32> {
        self.subjects
            .get(&target)
            .and_then(|gossips| gossips.get(kind))
    }

    /// `getCountForType`: how many subjects pass `test` on the type's weighted value (a
    /// missing type counts as zero).
    pub fn count_for_type(&self, kind: GossipType, test: impl Fn(i32) -> bool) -> usize {
        self.subjects
            .iter()
            .filter(|(_, gossips)| test(gossips.get_or_zero(kind).wrapping_mul(kind.weight())))
            .count()
    }

    /// The stored entries, subjects in Java `HashMap` order and types in declaration order.
    pub fn unpack(&self) -> Vec<GossipEntry> {
        let mut entries = Vec::new();
        for (target, gossips) in self.subjects.iter() {
            for (kind, value) in gossips.iter() {
                entries.push(GossipEntry {
                    target,
                    kind,
                    value,
                });
            }
        }
        entries
    }

    /// `selectGossipsForTransfer`: `max_count` weighted samples with replacement, kept once
    /// each (vanilla collects them in an identity set).
    fn select_gossips_for_transfer(
        &self,
        random: &mut JavaRandom,
        max_count: i32,
    ) -> Vec<GossipEntry> {
        let entries = self.unpack();
        if entries.is_empty() {
            return Vec::new();
        }
        let mut ranges = Vec::with_capacity(entries.len());
        let mut ranges_end = 0_i32;
        for entry in &entries {
            ranges_end = ranges_end
                .wrapping_add(entry.value.wrapping_mul(entry.kind.weight()).wrapping_abs());
            ranges.push(ranges_end.wrapping_sub(1));
        }
        // Vanilla would throw on a non-positive bound; only overflowing plugin-assigned
        // values can reach that, and then nothing is selected.
        if ranges_end <= 0 {
            return Vec::new();
        }
        let mut results: Vec<GossipEntry> = Vec::new();
        for _ in 0..max_count {
            let choice = random.next_int(ranges_end);
            let index = ranges.partition_point(|&end| end < choice);
            let Some(entry) = entries.get(index) else {
                continue;
            };
            if results.contains(entry) {
                continue;
            }
            results.push(*entry);
        }
        results
    }

    /// `GossipContainer.transferFrom`: samples from `source`, reduces each selected value
    /// by its transfer decay and merges it by maximum. Returns the number of selected
    /// entries, including the ones whose decayed value is discarded.
    pub fn transfer_from(
        &mut self,
        giver: &Self,
        random: &mut JavaRandom,
        max_topics: i32,
    ) -> usize {
        // Selection, with all of its draws, finishes before anything is merged, and
        // entries are then merged in selection order.
        let picked = giver.select_gossips_for_transfer(random, max_topics);
        let selected_count = picked.len();
        for entry in &picked {
            let after_decay = entry.value.wrapping_sub(entry.kind.transfer_decay());
            if after_decay < Self::DISCARD_THRESHOLD {
                continue;
            }
            let record = self
                .subjects
                .get_or_insert_with(entry.target, EntityGossips::default);
            record.merge_max(entry.kind, after_decay);
        }
        selected_count
    }

    /// `Villager#gossip`'s container part: exchanges gossip with `target` when both parties
    /// are past the cooldown, then updates both clocks. Returns the number of selected
    /// gossips, `None` when the cooldown blocked the exchange.
    ///
    /// The golem spawn and the special-price update that follow in vanilla are the mob's
    /// (BR) and the offers' (TR) business.
    pub fn exchange(
        &mut self,
        target: &mut Self,
        last_time: &mut i64,
        target_last_time: &mut i64,
        random: &mut JavaRandom,
        timestamp: i64,
    ) -> Option<usize> {
        let ready = |last: i64| timestamp < last || timestamp >= last.wrapping_add(GOSSIP_COOLDOWN);
        if !(ready(*last_time) && ready(*target_last_time)) {
            return None;
        }
        let moved = self.transfer_from(target, random, MAX_GOSSIP_TOPICS);
        *last_time = timestamp;
        *target_last_time = timestamp;
        Some(moved)
    }

    /// `Villager#maybeDecayGossip`: a zero clock is initialized to the current time, then one
    /// decay happens each time the game time reaches the clock plus the interval.
    pub fn maybe_decay(&mut self, last_decay: &mut i64, game_time: i64) {
        if *last_decay == 0 {
            *last_decay = game_time;
        } else if game_time >= last_decay.wrapping_add(GOSSIP_DECAY_INTERVAL) {
            self.decay();
            *last_decay = game_time;
        }
    }

    /// `Villager#onReputationEventFrom`: the gossip an event adds for its source.
    pub fn on_reputation_event(&mut self, event: ReputationEvent, source: u128) {
        match event {
            ReputationEvent::ZombieVillagerCured => {
                self.add(
                    source,
                    GossipType::MajorPositive,
                    GossipType::REPUTATION_CHANGE_PER_EVERLASTING_MEMORY,
                );
                self.add(
                    source,
                    GossipType::MinorPositive,
                    GossipType::REPUTATION_CHANGE_PER_EVENT,
                );
            }
            ReputationEvent::VillagerHurt => self.add(
                source,
                GossipType::MinorNegative,
                GossipType::REPUTATION_CHANGE_PER_EVENT,
            ),
            ReputationEvent::VillagerKilled => self.add(
                source,
                GossipType::MajorNegative,
                GossipType::REPUTATION_CHANGE_PER_EVENT,
            ),
            ReputationEvent::Trade => self.add(
                source,
                GossipType::Trading,
                GossipType::REPUTATION_CHANGE_PER_TRADE,
            ),
            ReputationEvent::GolemKilled => {}
        }
    }

    /// Paper's `getReputation(UUID)`: a copy of the subject's values, empty when absent.
    pub fn reputation_of(&self, target: u128) -> Reputation {
        self.subjects
            .get(&target)
            .map_or_else(Reputation::new, EntityGossips::as_reputation)
    }

    /// Paper's `setReputation(UUID, Reputation)`: assigns the set types. The subject is
    /// created even when the reputation is empty and is never removed here, as in Paper.
    pub fn assign_reputation(&mut self, target: u128, reputation: &Reputation) {
        let gossips = self
            .subjects
            .get_or_insert_with(target, EntityGossips::default);
        gossips.assign_from_reputation(reputation);
    }

    /// Paper's `getReputations`: every subject's reputation, in Java `HashMap` order.
    pub fn reputations(&self) -> Vec<(u128, Reputation)> {
        self.subjects
            .iter()
            .map(|(target, gossips)| (target, gossips.as_reputation()))
            .collect()
    }

    /// The verbatim codec entries the typed model cannot read.
    pub fn unknown_entries(&self) -> &[Tag] {
        &self.unknown
    }

    /// The number of stored gossip entries (known types plus verbatim entries).
    pub fn len(&self) -> usize {
        self.subjects
            .iter()
            .map(|(_, gossips)| gossips.len())
            .sum::<usize>()
            + self.unknown.len()
    }

    /// Whether no subject and no verbatim entry is stored. A subject with no values can stay
    /// after Paper's `setReputation` with an empty reputation, so this can be false while
    /// [`len`](Self::len) is zero.
    pub fn is_empty(&self) -> bool {
        self.subjects.is_empty() && self.unknown.is_empty()
    }

    /// `readAdditionalSaveData`'s `Gossips` key.
    ///
    /// Known entries are read into the subject map (a duplicate `(Target, Type)` keeps the
    /// last value) and everything else is kept verbatim. A missing or non-list key leaves the
    /// container empty, like a failed codec read in vanilla.
    pub fn load(&mut self, nbt: &Compound) {
        let mut decoded = UuidMap::default();
        let mut unknown = Vec::new();
        if let Some(entries) = nbt.list("Gossips") {
            for entry in entries {
                if let Some((target, kind, value)) = parse_entry(entry) {
                    decoded
                        .get_or_insert_with(target, EntityGossips::default)
                        .put(kind, value);
                } else {
                    unknown.push(entry.clone());
                }
            }
        }
        // `readAdditionalSaveData` clears the villager's map (which keeps its table length)
        // and merges the decoded container into it.
        self.subjects.clear();
        for (target, gossips) in decoded.iter() {
            let mine = self
                .subjects
                .get_or_insert_with(target, EntityGossips::default);
            for (kind, value) in gossips.iter() {
                mine.put(kind, value);
            }
        }
        self.unknown = unknown;
    }

    /// `addAdditionalSaveData`'s `Gossips` key: the codec writes the list even when empty.
    pub fn save(&self, out: &mut Compound) {
        let mut entries = Vec::with_capacity(self.len());
        for (target, gossips) in self.subjects.iter() {
            for (kind, value) in gossips.iter() {
                entries.push(new_entry(target, kind, value));
            }
        }
        entries.extend_from_slice(&self.unknown);
        out.insert("Gossips", Tag::List(entries));
    }
}

impl PartialEq for GossipContainer {
    /// Logical equality: the same subjects with the same values and the same verbatim
    /// entries, whatever the map's internal order.
    fn eq(&self, other: &Self) -> bool {
        self.unknown == other.unknown
            && self.subjects.len() == other.subjects.len()
            && self
                .subjects
                .iter()
                .all(|(target, gossips)| other.subjects.get(&target) == Some(gossips))
    }
}

impl Eq for GossipContainer {}

/// `ReputationEventType`: the events that change a villager's reputation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReputationEvent {
    /// `ZOMBIE_VILLAGER_CURED`: major positive 20 and minor positive 25.
    ZombieVillagerCured,
    /// `GOLEM_KILLED`: no gossip in `Villager` (the event exists but has no handler).
    GolemKilled,
    /// `VILLAGER_HURT`: minor negative 25.
    VillagerHurt,
    /// `VILLAGER_KILLED`: major negative 25.
    VillagerKilled,
    /// `TRADE`: trading 2.
    Trade,
}

/// Parses one codec list element, `None` when it is not a positive known gossip.
fn parse_entry(tag: &Tag) -> Option<(u128, GossipType, i32)> {
    let Tag::Compound(entry) = tag else {
        return None;
    };
    let target = target_uuid(entry.int_array("Target")?)?;
    let kind = GossipType::from_name(entry.string("Type")?)?;
    let value = entry.int("Value")?;
    (value > 0).then_some((target, kind, value))
}

/// `UUIDUtil.CODEC`'s four ints as the 128-bit value; `None` unless there are exactly four.
fn target_uuid(parts: &[i32]) -> Option<u128> {
    if parts.len() != 4 {
        return None;
    }
    Some(parts.iter().fold(0_u128, |acc, part| {
        (acc << 32) | u128::from(part.cast_unsigned())
    }))
}

/// `UUIDUtil.CODEC`: four ints, most significant first.
fn new_entry(target: u128, kind: GossipType, value: i32) -> Tag {
    let mut entry = Compound::new();
    entry.insert("Target", crate::entity::item::uuid_tag(target));
    entry.insert("Type", Tag::String(kind.name().to_owned()));
    entry.insert("Value", Tag::Int(value));
    Tag::Compound(entry)
}
