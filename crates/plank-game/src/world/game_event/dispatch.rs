//! Game event dispatch (M11c2 GE): vanilla's `GameEventDispatcher.post`.
//!
//! [`post_game_event`] walks the chunk sections around the event's origin in vanilla's
//! order (chunk X, then chunk Z, then section Y), visits only sections that have listeners,
//! gates each listener by its radius in block positions, and calls them:
//!
//! * [`DeliveryMode::Unspecified`] listeners immediately, in the walk order;
//! * [`DeliveryMode::ByDistance`] listeners (vibration receivers) afterwards, nearest
//!   first, with ties in registration order (the stable sort of vanilla's
//!   `Collections.sort`).
//!
//! With no registered listener at all the call returns at once, without allocating: this
//! is the early exit every emitter relies on.

use plank_types::{BlockPos, SectionPos, Vec3};

use crate::world::BlockWorld;

use super::events::{GameEvent, GameEventContext};
use super::listener::DeliveryMode;
use super::registry::{ListenerHandle, floor_to_i32};

/// Posts `event` at `origin` with `context`; returns whether any listener was visited
/// (vanilla's `applicable`).
///
/// See the module documentation for the walk order and the delivery modes.
pub fn post_game_event(
    world: &mut dyn BlockWorld,
    event: GameEvent,
    origin: Vec3,
    context: &GameEventContext,
) -> bool {
    if world.context_ref().game_events.is_empty() {
        return false;
    }
    let radius = event.radius();
    let center = BlockPos::new(
        floor_to_i32(origin.x),
        floor_to_i32(origin.y),
        floor_to_i32(origin.z),
    );
    let min = SectionPos::new(
        (center.x - radius) >> 4,
        (center.y - radius) >> 4,
        (center.z - radius) >> 4,
    );
    let max = SectionPos::new(
        (center.x + radius) >> 4,
        (center.y + radius) >> 4,
        (center.z + radius) >> 4,
    );
    let dimension = world.context_ref().environment.dimension;
    let mut immediate: Vec<ListenerHandle> = Vec::new();
    let mut by_distance: Vec<(f64, ListenerHandle)> = Vec::new();
    {
        let registry = &world.context_ref().game_events;
        for x in min.x..=max.x {
            for z in min.z..=max.z {
                for y in min.y..=max.y {
                    let Some(keys) = registry.section(SectionPos::new(x, y, z)) else {
                        continue;
                    };
                    for &key in keys {
                        if key.dimension != dimension {
                            continue;
                        }
                        let Some(handle) = registry.handle(key) else {
                            continue;
                        };
                        let Ok(listener) = handle.try_lock() else {
                            continue;
                        };
                        let position = listener.position();
                        let listener_range = listener.range();
                        if block_distance_squared(position, origin)
                            > f64::from(listener_range) * f64::from(listener_range)
                        {
                            continue;
                        }
                        let mode = listener.delivery_mode();
                        drop(listener);
                        match mode {
                            DeliveryMode::Unspecified => immediate.push(handle),
                            DeliveryMode::ByDistance => {
                                by_distance.push((origin.distance_squared(position), handle));
                            }
                        }
                    }
                }
            }
        }
    }
    let applicable = !immediate.is_empty() || !by_distance.is_empty();
    for handle in immediate {
        deliver(world, &handle, event, context, origin);
    }
    // `sort_by` is stable and `f64` distances are never NaN here; equal distances keep
    // the registration order of the walk, like vanilla's stable TimSort.
    by_distance.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    for (_, handle) in by_distance {
        deliver(world, &handle, event, context, origin);
    }
    applicable
}

/// Calls one listener unless it is already handling an event (its own nested post).
fn deliver(
    world: &mut dyn BlockWorld,
    handle: &ListenerHandle,
    event: GameEvent,
    context: &GameEventContext,
    origin: Vec3,
) -> bool {
    let Ok(mut listener) = handle.try_lock() else {
        return false;
    };
    listener.handle(world, event, context, origin)
}

/// `BlockPos.containing(a).distSqr(BlockPos.containing(b))` as an `f64`.
fn block_distance_squared(a: Vec3, b: Vec3) -> f64 {
    let (ax, ay, az) = (floor_to_i32(a.x), floor_to_i32(a.y), floor_to_i32(a.z));
    let (bx, by, bz) = (floor_to_i32(b.x), floor_to_i32(b.y), floor_to_i32(b.z));
    let dx = f64::from(ax - bx);
    let dy = f64::from(ay - by);
    let dz = f64::from(az - bz);
    dx * dx + dy * dy + dz * dz
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::world::game_event::listener::{GameEventListener, ListenerKey};
    use crate::world::memory::MemoryWorld;

    #[derive(Clone, Default)]
    struct Log(Arc<Mutex<Vec<(u8, Vec3)>>>);

    struct Recorder {
        id: u8,
        position: Vec3,
        range: i32,
        mode: DeliveryMode,
        log: Log,
    }

    impl GameEventListener for Recorder {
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
            _event: GameEvent,
            _context: &GameEventContext,
            source_position: Vec3,
        ) -> bool {
            self.log.0.lock().unwrap().push((self.id, source_position));
            true
        }
    }

    fn register(
        world: &mut MemoryWorld,
        id: u8,
        position: Vec3,
        range: i32,
        mode: DeliveryMode,
        log: &Log,
    ) {
        let key = ListenerKey::block_entity("minecraft:overworld", BlockPos::new(0, 0, 0));
        // Distinct keys per id: shift the block entity position.
        let key = ListenerKey {
            id: key.id.wrapping_add(u64::from(id)),
            ..key
        };
        world.context().game_events.register(
            key,
            position,
            Box::new(Recorder {
                id,
                position,
                range,
                mode,
                log: log.clone(),
            }),
        );
    }

    fn posted(log: &Log) -> Vec<u8> {
        log.0.lock().unwrap().iter().map(|(id, _)| *id).collect()
    }

    #[test]
    fn empty_registry_is_a_cheap_no_op() {
        let mut world = MemoryWorld::new();
        let before = world.changed().len();
        assert!(!post_game_event(
            &mut world,
            GameEvent::STEP,
            Vec3::new(0.5, 0.5, 0.5),
            &GameEventContext::default()
        ));
        assert_eq!(world.changed().len(), before);
    }

    #[test]
    fn visits_only_the_sections_within_the_radius() {
        let mut world = MemoryWorld::new();
        let log = Log::default();
        // Within 16 blocks of the origin.
        register(
            &mut world,
            1,
            Vec3::new(0.5, 0.5, 0.5),
            16,
            DeliveryMode::Unspecified,
            &log,
        );
        // 17 blocks away: its section is outside radius 16.
        register(
            &mut world,
            2,
            Vec3::new(17.5, 0.5, 0.5),
            16,
            DeliveryMode::Unspecified,
            &log,
        );
        // In a section inside the radius, but its own range does not reach.
        register(
            &mut world,
            3,
            Vec3::new(15.5, 0.5, 0.5),
            2,
            DeliveryMode::Unspecified,
            &log,
        );

        assert!(post_game_event(
            &mut world,
            GameEvent::STEP,
            Vec3::new(0.5, 0.5, 0.5),
            &GameEventContext::default()
        ));
        assert_eq!(posted(&log), [1]);
    }

    #[test]
    fn the_radius_gate_uses_block_positions() {
        let mut world = MemoryWorld::new();
        let log = Log::default();
        // 16.9 blocks from the origin: same block distance as 16 in x, so it is heard.
        register(
            &mut world,
            1,
            Vec3::new(16.9, 0.5, 0.5),
            16,
            DeliveryMode::Unspecified,
            &log,
        );
        // 17.0: one block further.
        register(
            &mut world,
            2,
            Vec3::new(17.0, 0.5, 0.5),
            16,
            DeliveryMode::Unspecified,
            &log,
        );
        post_game_event(
            &mut world,
            GameEvent::STEP,
            Vec3::new(0.1, 0.5, 0.5),
            &GameEventContext::default(),
        );
        assert_eq!(posted(&log), [1]);
    }

    #[test]
    fn another_dimension_is_ignored() {
        let mut world = MemoryWorld::new();
        let log = Log::default();
        world.context().game_events.register(
            ListenerKey::entity("minecraft:the_nether", 1),
            Vec3::new(0.5, 0.5, 0.5),
            Box::new(Recorder {
                id: 1,
                position: Vec3::new(0.5, 0.5, 0.5),
                range: 16,
                mode: DeliveryMode::Unspecified,
                log: log.clone(),
            }),
        );
        assert!(!post_game_event(
            &mut world,
            GameEvent::STEP,
            Vec3::new(0.5, 0.5, 0.5),
            &GameEventContext::default()
        ));
        assert!(posted(&log).is_empty());
    }

    #[test]
    fn by_distance_listeners_are_handled_nearest_first_after_unspecified() {
        let mut world = MemoryWorld::new();
        let log = Log::default();
        register(
            &mut world,
            1,
            Vec3::new(9.5, 0.5, 0.5),
            16,
            DeliveryMode::ByDistance,
            &log,
        );
        register(
            &mut world,
            2,
            Vec3::new(3.5, 0.5, 0.5),
            16,
            DeliveryMode::Unspecified,
            &log,
        );
        register(
            &mut world,
            3,
            Vec3::new(1.5, 0.5, 0.5),
            16,
            DeliveryMode::ByDistance,
            &log,
        );
        register(
            &mut world,
            4,
            Vec3::new(5.5, 0.5, 0.5),
            16,
            DeliveryMode::ByDistance,
            &log,
        );

        post_game_event(
            &mut world,
            GameEvent::STEP,
            Vec3::new(0.5, 0.5, 0.5),
            &GameEventContext::default(),
        );
        // Unspecified first (walk order), then by distance: 3 (1), 4 (5), 1 (9).
        assert_eq!(posted(&log), [2, 3, 4, 1]);
    }

    #[test]
    fn equal_distances_keep_registration_order() {
        let mut world = MemoryWorld::new();
        let log = Log::default();
        register(
            &mut world,
            1,
            Vec3::new(-1.5, 0.5, 0.5),
            16,
            DeliveryMode::ByDistance,
            &log,
        );
        register(
            &mut world,
            2,
            Vec3::new(2.5, 0.5, 0.5),
            16,
            DeliveryMode::ByDistance,
            &log,
        );
        register(
            &mut world,
            3,
            Vec3::new(0.5, 0.5, 2.5),
            16,
            DeliveryMode::ByDistance,
            &log,
        );
        post_game_event(
            &mut world,
            GameEvent::STEP,
            Vec3::new(0.5, 0.5, 0.5),
            &GameEventContext::default(),
        );
        assert_eq!(posted(&log), [1, 2, 3]);
    }

    #[test]
    fn a_listener_that_posts_again_is_not_reentered() {
        struct Nested {
            posted: Arc<Mutex<Vec<u8>>>,
        }

        impl GameEventListener for Nested {
            fn position(&self) -> Vec3 {
                Vec3::new(0.5, 0.5, 0.5)
            }

            fn set_position(&mut self, _position: Vec3) {}

            fn range(&self) -> i32 {
                16
            }

            fn handle(
                &mut self,
                world: &mut dyn BlockWorld,
                _event: GameEvent,
                context: &GameEventContext,
                origin: Vec3,
            ) -> bool {
                let depth = self.posted.lock().unwrap().len();
                self.posted.lock().unwrap().push(1);
                if depth == 0 {
                    post_game_event(world, GameEvent::SWIM, origin, context);
                }
                true
            }
        }

        let mut world = MemoryWorld::new();
        let posted_log = Arc::new(Mutex::new(Vec::new()));
        world.context().game_events.register(
            ListenerKey::entity("minecraft:overworld", 1),
            Vec3::new(0.5, 0.5, 0.5),
            Box::new(Nested {
                posted: posted_log.clone(),
            }),
        );
        post_game_event(
            &mut world,
            GameEvent::STEP,
            Vec3::new(0.5, 0.5, 0.5),
            &GameEventContext::default(),
        );
        // The outer call handled it once; the nested post skipped it while borrowed.
        assert_eq!(*posted_log.lock().unwrap(), [1]);
    }

    #[test]
    fn a_listener_can_unregister_itself_while_handled() {
        struct Remover {
            key: ListenerKey,
            calls: Arc<Mutex<u32>>,
        }

        impl GameEventListener for Remover {
            fn position(&self) -> Vec3 {
                Vec3::new(0.5, 0.5, 0.5)
            }

            fn set_position(&mut self, _position: Vec3) {}

            fn range(&self) -> i32 {
                16
            }

            fn handle(
                &mut self,
                world: &mut dyn BlockWorld,
                _event: GameEvent,
                _context: &GameEventContext,
                _origin: Vec3,
            ) -> bool {
                *self.calls.lock().unwrap() += 1;
                world.context().game_events.unregister(self.key);
                true
            }
        }

        let mut world = MemoryWorld::new();
        let calls = Arc::new(Mutex::new(0));
        let key = ListenerKey::entity("minecraft:overworld", 1);
        world.context().game_events.register(
            key,
            Vec3::new(0.5, 0.5, 0.5),
            Box::new(Remover {
                key,
                calls: calls.clone(),
            }),
        );
        assert!(post_game_event(
            &mut world,
            GameEvent::STEP,
            Vec3::new(0.5, 0.5, 0.5),
            &GameEventContext::default()
        ));
        assert_eq!(*calls.lock().unwrap(), 1);
        assert!(world.context_ref().game_events.is_empty());
        // The next post finds nothing.
        assert!(!post_game_event(
            &mut world,
            GameEvent::STEP,
            Vec3::new(0.5, 0.5, 0.5),
            &GameEventContext::default()
        ));
    }

    #[test]
    fn the_block_world_posts_events() {
        let mut world = MemoryWorld::new();
        let log = Log::default();
        register(
            &mut world,
            1,
            Vec3::new(0.5, 0.5, 0.5),
            16,
            DeliveryMode::Unspecified,
            &log,
        );
        assert!(world.post_game_event(
            GameEvent::EXPLODE,
            Vec3::new(0.5, 0.5, 0.5),
            &GameEventContext::default()
        ));
        assert_eq!(posted(&log), [1]);
    }
}
