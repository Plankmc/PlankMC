//! The per-level game event listener registry (M11c2 GE).
//!
//! This is the Rust counterpart of vanilla's section listener registries
//! (`EuclideanGameEventListenerRegistry` held by every chunk section): listeners are
//! indexed by the chunk section of their position, so a dispatch only visits the sections
//! inside the event's notification radius instead of scanning the level. Registration,
//! movement and removal are constant time in the number of listeners of a section.
//!
//! One registry lives in a level ([`crate::world::WorldContext::game_events`]), so it is
//! per dimension; a [`ListenerKey`] still names its dimension and the dispatcher ignores
//! keys of another one.
//!
//! The registry stores no listener object: only the key and the metadata the section index
//! needs ([`ListenerEntry`]: position, range, delivery mode). The listener's state lives
//! in its owner's record (the sculk block entity, the warden's mob record), so it saves
//! and loads with the owner and the domain keeps no shared mutable object graph.

use rustc_hash::FxHashMap;

use plank_types::{SectionPos, Vec3};

use super::listener::{DeliveryMode, ListenerKey};

/// What the registry caches about one listener.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ListenerEntry {
    /// The listener's identity.
    pub key: ListenerKey,
    /// Where the owner is (the cache of the section index and of the range gate).
    pub position: Vec3,
    /// The listener radius in blocks.
    pub range: i32,
    /// How the dispatcher calls it.
    pub delivery_mode: DeliveryMode,
}

impl ListenerEntry {
    /// An entry at `position`.
    pub fn new(key: ListenerKey, position: Vec3, range: i32, delivery_mode: DeliveryMode) -> Self {
        Self {
            key,
            position,
            range,
            delivery_mode,
        }
    }

    /// An entry for the block entity at `pos`, at the block's centre.
    pub fn block_entity(
        dimension: &'static str,
        pos: plank_types::BlockPos,
        range: i32,
        delivery_mode: DeliveryMode,
    ) -> Self {
        Self::new(
            ListenerKey::block_entity(dimension, pos),
            Vec3::new(
                f64::from(pos.x) + 0.5,
                f64::from(pos.y) + 0.5,
                f64::from(pos.z) + 0.5,
            ),
            range,
            delivery_mode,
        )
    }

    /// An entry for `entity` at `position`.
    pub fn entity(
        dimension: &'static str,
        entity: crate::entity::EntityRef,
        position: Vec3,
        range: i32,
        delivery_mode: DeliveryMode,
    ) -> Self {
        Self::new(
            ListenerKey::entity(dimension, entity),
            position,
            range,
            delivery_mode,
        )
    }
}

/// The listeners of one level, indexed by chunk section.
#[derive(Debug, Default)]
pub struct GameEventListenerRegistry {
    /// Listener keys by section, in registration order.
    sections: FxHashMap<SectionPos, Vec<ListenerKey>>,
    /// Every registered listener's cached metadata by key.
    listeners: FxHashMap<ListenerKey, ListenerEntry>,
}

impl GameEventListenerRegistry {
    /// An empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether no listener is registered (the dispatcher's hot-path check).
    pub fn is_empty(&self) -> bool {
        self.listeners.is_empty()
    }

    /// The number of registered listeners.
    pub fn len(&self) -> usize {
        self.listeners.len()
    }

    /// The number of occupied sections.
    pub fn section_count(&self) -> usize {
        self.sections.len()
    }

    /// The keys of `section`, in registration order.
    pub fn section(&self, section: SectionPos) -> Option<&[ListenerKey]> {
        self.sections.get(&section).map(Vec::as_slice)
    }

    /// The cached metadata of `key`, if registered.
    pub fn get(&self, key: ListenerKey) -> Option<&ListenerEntry> {
        self.listeners.get(&key)
    }

    /// Whether `key` is registered.
    pub fn contains(&self, key: ListenerKey) -> bool {
        self.listeners.contains_key(&key)
    }

    /// Registers `entry`, returning the replaced entry of the same key.
    ///
    /// The section index follows `entry.position`.
    pub fn register(&mut self, entry: ListenerEntry) -> Option<ListenerEntry> {
        let section = section_of(entry.position);
        let replaced = self.unregister(entry.key);
        self.sections.entry(section).or_default().push(entry.key);
        self.listeners.insert(entry.key, entry);
        replaced
    }

    /// Removes `key`, returning its cached metadata.
    pub fn unregister(&mut self, key: ListenerKey) -> Option<ListenerEntry> {
        let entry = self.listeners.remove(&key)?;
        let section = section_of(entry.position);
        if let Some(keys) = self.sections.get_mut(&section) {
            keys.retain(|other| *other != key);
            if keys.is_empty() {
                self.sections.remove(&section);
            }
        }
        Some(entry)
    }

    /// Moves `key` to `position` (the listener's own position and its section entry).
    ///
    /// Returns whether the section changed. A key that is not registered is ignored.
    pub fn move_listener(&mut self, key: ListenerKey, position: Vec3) -> bool {
        let Some(entry) = self.listeners.get_mut(&key) else {
            return false;
        };
        let old_section = section_of(entry.position);
        let new_section = section_of(position);
        entry.position = position;
        if old_section == new_section {
            return false;
        }
        if let Some(keys) = self.sections.get_mut(&old_section) {
            keys.retain(|other| *other != key);
            if keys.is_empty() {
                self.sections.remove(&old_section);
            }
        }
        self.sections.entry(new_section).or_default().push(key);
        true
    }

    /// Calls `visit` with every key of `section`, in registration order.
    pub fn for_each_in_section(&self, section: SectionPos, mut visit: impl FnMut(ListenerKey)) {
        if let Some(keys) = self.sections.get(&section) {
            for &key in keys {
                visit(key);
            }
        }
    }

    /// Removes every block-entity listener whose owner lies in `chunk` (its chunk unloads).
    pub fn unregister_block_entities_in(&mut self, chunk: plank_types::ChunkPos) {
        let stale: Vec<ListenerKey> = self
            .listeners
            .keys()
            .copied()
            .filter(|key| {
                key.owner
                    .block_pos()
                    .is_some_and(|pos| pos.chunk() == chunk)
            })
            .collect();
        for key in stale {
            self.unregister(key);
        }
    }

    /// Removes the block-entity listener at `pos` (its block entity was removed), whatever
    /// dimension the key names.
    pub fn unregister_block_entities_at(&mut self, pos: plank_types::BlockPos) {
        let stale: Vec<ListenerKey> = self
            .listeners
            .keys()
            .copied()
            .filter(|key| key.owner.block_pos() == Some(pos))
            .collect();
        for key in stale {
            self.unregister(key);
        }
    }
}

/// The section of a position (floor division by 16 through an arithmetic shift).
pub fn section_of(position: Vec3) -> SectionPos {
    SectionPos::new(
        floor_to_i32(position.x) >> 4,
        floor_to_i32(position.y) >> 4,
        floor_to_i32(position.z) >> 4,
    )
}

/// `Mth.floor` of a coordinate as an `i32` (saturating outside the range).
#[allow(
    clippy::cast_possible_truncation,
    reason = "floored and clamped into i32 before the cast"
)]
pub fn floor_to_i32(value: f64) -> i32 {
    let floored = value.floor();
    if floored.is_nan() {
        0
    } else if floored <= f64::from(i32::MIN) {
        i32::MIN
    } else if floored >= f64::from(i32::MAX) {
        i32::MAX
    } else {
        floored as i32
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::EntityRef;
    use crate::world::BlockWorld;
    use crate::world::memory::MemoryWorld;

    fn key(pos: [i32; 3]) -> ListenerKey {
        ListenerKey::block_entity(
            "minecraft:overworld",
            plank_types::BlockPos::new(pos[0], pos[1], pos[2]),
        )
    }

    fn entry(pos: [i32; 3], range: i32) -> ListenerEntry {
        ListenerEntry::block_entity(
            "minecraft:overworld",
            plank_types::BlockPos::new(pos[0], pos[1], pos[2]),
            range,
            DeliveryMode::Unspecified,
        )
    }

    #[test]
    fn registers_indexes_moves_and_unregisters() {
        let mut registry = GameEventListenerRegistry::new();
        assert!(registry.is_empty());

        let a = key([0, 0, 0]);
        let b = key([20, 0, 0]);
        registry.register(entry([0, 0, 0], 16));
        registry.register(entry([20, 0, 0], 8));
        assert_eq!(registry.len(), 2);
        assert_eq!(registry.section_count(), 2);
        assert!(registry.section(SectionPos::new(0, 0, 0)).is_some());
        assert!(registry.section(SectionPos::new(1, 0, 0)).is_some());
        assert_eq!(registry.get(b).unwrap().range, 8);

        // A move within the section only updates the cached position.
        assert!(!registry.move_listener(a, Vec3::new(1.5, 2.5, 3.5)));
        assert_eq!(registry.section_count(), 2);
        assert_eq!(registry.get(a).unwrap().position, Vec3::new(1.5, 2.5, 3.5));
        // A move to another section re-indexes.
        assert!(registry.move_listener(a, Vec3::new(-1.5, 0.5, 0.5)));
        assert_eq!(registry.section_count(), 2);
        assert_eq!(registry.section(SectionPos::new(-1, 0, 0)).unwrap(), &[a]);
        assert_eq!(registry.get(a).unwrap().position.x, -1.5);

        // Registering the same key again replaces it in place.
        let old = registry.register(ListenerEntry {
            key: a,
            position: Vec3::new(1.5, 1.5, 1.5),
            range: 4,
            delivery_mode: DeliveryMode::ByDistance,
        });
        assert!(old.is_some());
        assert_eq!(registry.len(), 2);
        assert_eq!(registry.section(SectionPos::new(-1, 0, 0)), None);
        assert_eq!(registry.get(a).unwrap().position, Vec3::new(1.5, 1.5, 1.5));

        // Unregistering an unknown key is a no-op.
        assert!(registry.unregister(key([99, 99, 99])).is_none());
        assert!(registry.unregister(a).is_some());
        assert_eq!(registry.len(), 1);
        assert!(!registry.contains(a));
    }

    #[test]
    fn sections_keep_registration_order() {
        let mut registry = GameEventListenerRegistry::new();
        let keys: Vec<ListenerKey> = (0..3).map(|x| key([x, 0, 0])).collect();
        for &k in &keys {
            registry.register(ListenerEntry {
                key: k,
                position: Vec3::new(0.5, 0.5, 0.5),
                range: 16,
                delivery_mode: DeliveryMode::Unspecified,
            });
        }
        let mut seen = Vec::new();
        registry.for_each_in_section(SectionPos::new(0, 0, 0), |key| seen.push(key));
        assert_eq!(seen, keys);
    }

    #[test]
    fn entity_entries_use_the_entity_reference() {
        let mut registry = GameEventListenerRegistry::new();
        let entry = ListenerEntry::entity(
            "minecraft:overworld",
            EntityRef::Player(3),
            Vec3::new(1.5, 2.5, 3.5),
            16,
            DeliveryMode::ByDistance,
        );
        registry.register(entry);
        assert_eq!(registry.get(entry.key).unwrap(), &entry);
        assert_eq!(registry.section_count(), 1);
    }

    #[test]
    fn floor_and_section_match_vanilla_division() {
        assert_eq!(floor_to_i32(-0.1), -1);
        assert_eq!(floor_to_i32(15.9), 15);
        assert_eq!(
            section_of(Vec3::new(15.9, -0.1, 16.0)),
            SectionPos::new(0, -1, 1)
        );
        assert_eq!(
            section_of(Vec3::new(-16.0, 0.0, -1.0)),
            SectionPos::new(-1, 0, -1)
        );
    }

    #[test]
    fn the_registry_lives_in_the_level_context() {
        let world = MemoryWorld::new();
        assert!(world.context_ref().game_events.is_empty());
    }
}
