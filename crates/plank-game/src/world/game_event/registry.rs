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
//! keys of another one, matching the design's `(dimension, kind, id)` key.
//!
//! Listeners are shared through [`ListenerHandle`] (`Arc<Mutex<...>>`): the registry and
//! the block entity or entity that owns the listener can both reach it. Dispatch clones
//! the handle for the duration of the walk and releases the registry borrow first, so a
//! listener may post a nested event, register or unregister.

use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard};

use rustc_hash::FxHashMap;

use plank_types::{SectionPos, Vec3};

use super::listener::{GameEventListener, ListenerKey};

/// The shared owner of one listener.
///
/// A `Mutex` (not a `RefCell`) because a level lives in [`crate::world::WorldContext`],
/// which the server moves to its game thread; `try_lock` plays the part of vanilla's
/// re-entrancy guard during dispatch.
pub type ListenerHandle = Arc<Mutex<Box<dyn GameEventListener>>>;

/// One registered listener: its section and its shared handle.
#[derive(Clone)]
struct Registered {
    section: SectionPos,
    handle: ListenerHandle,
}

/// The listeners of one level, indexed by chunk section.
#[derive(Default)]
pub struct GameEventListenerRegistry {
    /// Listeners by section, in registration order.
    sections: FxHashMap<SectionPos, Vec<ListenerKey>>,
    /// Every registered listener by key, with the section it is indexed under.
    listeners: FxHashMap<ListenerKey, Registered>,
}

impl fmt::Debug for GameEventListenerRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GameEventListenerRegistry")
            .field("sections", &self.sections.len())
            .field("listeners", &self.listeners.len())
            .finish()
    }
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

    /// The handle of `key`, if registered.
    pub fn handle(&self, key: ListenerKey) -> Option<ListenerHandle> {
        self.listeners.get(&key).map(|entry| entry.handle.clone())
    }

    /// Whether `key` is registered.
    pub fn contains(&self, key: ListenerKey) -> bool {
        self.listeners.contains_key(&key)
    }

    /// Registers a new listener (a fresh handle) at `position`, returning the replaced one.
    pub fn register(
        &mut self,
        key: ListenerKey,
        position: Vec3,
        listener: Box<dyn GameEventListener>,
    ) -> Option<ListenerHandle> {
        self.register_shared(key, position, Arc::new(Mutex::new(listener)))
    }

    /// Registers a listener shared with its owner (a block entity or entity keeps a clone
    /// of the handle) at `position`, returning the replaced one.
    ///
    /// A key already registered is unregistered first; the index uses `position`, which is
    /// also written into the listener.
    pub fn register_shared(
        &mut self,
        key: ListenerKey,
        position: Vec3,
        handle: ListenerHandle,
    ) -> Option<ListenerHandle> {
        if let Ok(mut listener) = handle.try_lock() {
            listener.set_position(position);
        }
        let section = section_of(position);
        let replaced = self.unregister(key);
        self.sections.entry(section).or_default().push(key);
        self.listeners.insert(key, Registered { section, handle });
        replaced
    }

    /// Removes `key`, returning its handle.
    pub fn unregister(&mut self, key: ListenerKey) -> Option<ListenerHandle> {
        let entry = self.listeners.remove(&key)?;
        if let Some(keys) = self.sections.get_mut(&entry.section) {
            keys.retain(|other| *other != key);
            if keys.is_empty() {
                self.sections.remove(&entry.section);
            }
        }
        Some(entry.handle)
    }

    /// Moves `key` to `position`: the listener's own position and its section entry.
    ///
    /// Returns whether the section changed (the caller's chunk index updated). A key that
    /// is not registered, or is being handled right now, is left alone.
    pub fn move_listener(&mut self, key: ListenerKey, position: Vec3) -> bool {
        let Some(entry) = self.listeners.get_mut(&key) else {
            return false;
        };
        let Ok(mut listener) = entry.handle.try_lock() else {
            return false;
        };
        listener.set_position(position);
        drop(listener);
        let new_section = section_of(position);
        if entry.section == new_section {
            return false;
        }
        let old_section = entry.section;
        entry.section = new_section;
        if let Some(keys) = self.sections.get_mut(&old_section) {
            keys.retain(|other| *other != key);
            if keys.is_empty() {
                self.sections.remove(&old_section);
            }
        }
        self.sections.entry(new_section).or_default().push(key);
        true
    }

    /// The handle of `key`, locked, if registered and not already locked.
    pub fn handle_mut(
        &self,
        key: ListenerKey,
    ) -> Option<MutexGuard<'_, Box<dyn GameEventListener>>> {
        self.listeners.get(&key)?.handle.try_lock().ok()
    }

    /// Calls `visit` with every key of `section`, in registration order.
    pub fn for_each_in_section(&self, section: SectionPos, mut visit: impl FnMut(ListenerKey)) {
        if let Some(keys) = self.sections.get(&section) {
            for &key in keys {
                visit(key);
            }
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
    use crate::world::game_event::events::{GameEvent, GameEventContext};
    use crate::world::game_event::listener::DeliveryMode;
    use crate::world::{BlockWorld, memory::MemoryWorld};

    struct Fixed {
        position: Vec3,
        range: i32,
        mode: DeliveryMode,
        calls: Arc<Mutex<Vec<GameEvent>>>,
    }

    impl Fixed {
        fn new(position: Vec3, calls: Arc<Mutex<Vec<GameEvent>>>) -> Self {
            Self {
                position,
                range: 16,
                mode: DeliveryMode::Unspecified,
                calls,
            }
        }
    }

    impl GameEventListener for Fixed {
        fn position(&self) -> Vec3 {
            self.position
        }

        fn set_position(&mut self, position: Vec3) {
            self.position = position;
        }

        fn range(&self) -> i32 {
            self.range
        }

        fn delivery_mode(&self) -> DeliveryMode {
            self.mode
        }

        fn handle(
            &mut self,
            _world: &mut dyn BlockWorld,
            event: GameEvent,
            _context: &GameEventContext,
            _source_position: Vec3,
        ) -> bool {
            self.calls.lock().unwrap().push(event);
            true
        }
    }

    fn key(pos: [i32; 3]) -> ListenerKey {
        ListenerKey::block_entity(
            "minecraft:overworld",
            plank_types::BlockPos::new(pos[0], pos[1], pos[2]),
        )
    }

    #[test]
    fn registers_indexes_moves_and_unregisters() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let mut registry = GameEventListenerRegistry::new();
        assert!(registry.is_empty());

        let a = key([0, 0, 0]);
        let b = key([20, 0, 0]);
        registry.register(
            a,
            Vec3::new(0.5, 0.5, 0.5),
            Box::new(Fixed::new(Vec3::new(0.5, 0.5, 0.5), calls.clone())),
        );
        registry.register(
            b,
            Vec3::new(20.5, 0.5, 0.5),
            Box::new(Fixed::new(Vec3::new(20.5, 0.5, 0.5), calls.clone())),
        );
        assert_eq!(registry.len(), 2);
        assert_eq!(registry.section_count(), 2);
        assert!(registry.section(SectionPos::new(0, 0, 0)).is_some());
        assert!(registry.section(SectionPos::new(1, 0, 0)).is_some());

        // A move within the section changes nothing.
        assert!(!registry.move_listener(a, Vec3::new(1.5, 2.5, 3.5)));
        assert_eq!(registry.section_count(), 2);
        // A move to another section re-indexes.
        assert!(registry.move_listener(a, Vec3::new(-1.5, 0.5, 0.5)));
        assert_eq!(registry.section_count(), 2);
        assert_eq!(registry.section(SectionPos::new(-1, 0, 0)).unwrap(), &[a]);
        assert_eq!(
            registry.handle(a).unwrap().lock().unwrap().position().x,
            -1.5
        );

        // Registering the same key again replaces it in place.
        let old = registry.register(
            a,
            Vec3::new(0.5, 0.5, 0.5),
            Box::new(Fixed::new(Vec3::new(0.5, 0.5, 0.5), calls)),
        );
        assert!(old.is_some());
        assert_eq!(registry.len(), 2);
        assert_eq!(registry.section(SectionPos::new(-1, 0, 0)), None);

        // Unregistering an unknown key is a no-op.
        assert!(registry.unregister(key([99, 99, 99])).is_none());
        assert!(registry.unregister(a).is_some());
        assert_eq!(registry.len(), 1);
        assert!(!registry.contains(a));
    }

    #[test]
    fn sections_keep_registration_order() {
        let mut registry = GameEventListenerRegistry::new();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let keys: Vec<ListenerKey> = (0..3).map(|x| key([x, 0, 0])).collect();
        for (index, &k) in keys.iter().enumerate() {
            #[allow(clippy::cast_precision_loss, reason = "small coordinates")]
            let x = index as f64 + 0.5;
            let position = Vec3::new(x, 0.5, 0.5);
            registry.register(k, position, Box::new(Fixed::new(position, calls.clone())));
        }
        let mut seen = Vec::new();
        registry.for_each_in_section(SectionPos::new(0, 0, 0), |key| seen.push(key));
        assert_eq!(seen, keys);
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
