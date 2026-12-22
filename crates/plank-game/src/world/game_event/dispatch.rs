//! Game event dispatch (M11c2 GE): vanilla's `GameEventDispatcher.post`.
//!
//! [`collect_deliveries`] walks the chunk sections around the event's origin in vanilla's
//! order (chunk X, then chunk Z, then section Y), visits only sections that have listeners,
//! gates each listener by its radius in block positions, and returns them:
//!
//! * [`DeliveryMode::Unspecified`] listeners first, in the walk order;
//! * [`DeliveryMode::ByDistance`] listeners (vibration receivers) afterwards, nearest
//!   first, with ties in registration order (the stable sort of vanilla's
//!   `Collections.sort`).
//!
//! [`post_game_event`] collects and then lets the world hand each delivery to its owner
//! ([`crate::world::BlockWorld::handle_game_event`]): the owner record (the sculk block
//! entity, the warden) keeps the listener and its vibration state. With no registered
//! listener the call returns at once, without allocating: the early exit every emitter
//! relies on.

use plank_types::{BlockPos, SectionPos, Vec3};

use crate::entity::EntityKind;
use crate::entity::mob::species::Species;
use crate::living::damage::item_tagged;
use crate::world::BlockWorld;

use super::events::{GameEvent, GameEventContext};
use super::listener::{DeliveryMode, ListenerKey};
use super::registry::floor_to_i32;

/// One listener to hand an event to, in the order the dispatcher calls them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Delivery {
    /// The owner of the listener.
    pub key: ListenerKey,
    /// The owner's position when the event was posted (the range gate's value).
    pub position: Vec3,
    /// How the listener is called.
    pub delivery_mode: DeliveryMode,
}

/// Hands one game event delivery to its owner in the level (M11c2): a block-entity listener
/// goes to the live block entity record (SC); an entity listener lives in its owner's record
/// (the warden's, WD).
pub fn route_delivery(
    world: &mut dyn BlockWorld,
    delivery: Delivery,
    event: GameEvent,
    context: &GameEventContext,
    origin: Vec3,
) -> bool {
    match delivery.key.owner {
        super::listener::ListenerOwner::BlockEntity(pos) => {
            crate::block_entity::sculk::handle_game_event(world, pos, event, context, origin)
        }
        super::listener::ListenerOwner::Entity(_) => {
            crate::entity::mob::kinds::warden::handle_game_event(
                world, delivery, event, context, origin,
            )
        }
    }
}

/// `Entity.dampensVibrations`: every warden, and an item entity whose stack is in the
/// `dampens_vibrations` item tag.
fn dampens_vibrations(world: &dyn BlockWorld, source: crate::entity::EntityRef) -> bool {
    let crate::entity::EntityRef::Stored(id) = source else {
        return false;
    };
    world
        .context_ref()
        .entities
        .get(id)
        .is_some_and(|entity| match &entity.kind {
            EntityKind::Item(item) => {
                item_tagged(item.stack().item(), "minecraft:dampens_vibrations")
            }
            EntityKind::Mob(mob) => matches!(mob.species, Species::Warden(_)),
            _ => false,
        })
}

/// Posts `event` at `origin` with `context`; returns whether any listener was reached.
///
/// Each matching listener is delivered to its owner through
/// [`crate::world::BlockWorld::handle_game_event`], in vanilla's order. The list is a
/// snapshot: a listener that registers, moves or unregisters during the call affects the
/// next post, not this one (vanilla defers those changes while it processes too).
pub fn post_game_event(
    world: &mut dyn BlockWorld,
    event: GameEvent,
    origin: Vec3,
    context: &GameEventContext,
) -> bool {
    let deliveries = collect_deliveries(world.as_dyn(), event, origin);
    let applicable = !deliveries.is_empty();
    let mut context = *context;
    if applicable
        && let Some(source) = context.source
        && dampens_vibrations(world.as_dyn(), source)
    {
        context.source_flags.dampens_vibrations = true;
    }
    for delivery in deliveries {
        world.handle_game_event(delivery, event, &context, origin);
    }
    applicable
}

/// Posts `event` caused by `entity` at its position (vanilla's `Entity.gameEvent(event)`),
/// with `context`; returns whether any listener was reached.
///
/// Not posted when the world does not know where the entity is (a test entity that was never
/// added).
pub fn post_entity_game_event(
    world: &mut dyn BlockWorld,
    event: GameEvent,
    entity: crate::entity::EntityRef,
    context: GameEventContext,
) -> bool {
    let Some(position) = super::vibration::entity_position(world.as_dyn(), entity) else {
        return false;
    };
    post_game_event(world, event, position, &context)
}

/// Collects the listeners that hear `event` at `origin`, in vanilla's order.
///
/// See the module documentation for the order rules.
pub fn collect_deliveries(world: &dyn BlockWorld, event: GameEvent, origin: Vec3) -> Vec<Delivery> {
    if world.context_ref().game_events.is_empty() {
        return Vec::new();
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
    let registry = &world.context_ref().game_events;
    let mut immediate: Vec<Delivery> = Vec::new();
    let mut by_distance: Vec<(f64, Delivery)> = Vec::new();
    // Vanilla walks chunk X, then chunk Z, then section Y.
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
                    let Some(entry) = registry.get(key) else {
                        continue;
                    };
                    if block_distance_squared(entry.position, origin)
                        > f64::from(entry.range) * f64::from(entry.range)
                    {
                        continue;
                    }
                    let delivery = Delivery {
                        key,
                        position: entry.position,
                        delivery_mode: entry.delivery_mode,
                    };
                    match entry.delivery_mode {
                        DeliveryMode::Unspecified => immediate.push(delivery),
                        DeliveryMode::ByDistance => {
                            by_distance.push((origin.distance_squared(entry.position), delivery));
                        }
                    }
                }
            }
        }
    }
    // `sort_by` is stable and the distances are never NaN; equal distances keep the
    // registration order, like vanilla's stable TimSort.
    by_distance.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    immediate.extend(by_distance.into_iter().map(|(_, delivery)| delivery));
    immediate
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
    use super::*;
    use crate::entity::EntityRef;
    use crate::world::game_event::registry::ListenerEntry;
    use crate::world::memory::MemoryWorld;

    const DIMENSION: &str = "minecraft:overworld";

    fn register(world: &mut MemoryWorld, id: i32, position: Vec3, range: i32, mode: DeliveryMode) {
        world.context().game_events.register(ListenerEntry::entity(
            DIMENSION,
            EntityRef::Stored(id),
            position,
            range,
            mode,
        ));
    }

    fn posted(deliveries: &[Delivery]) -> Vec<i32> {
        deliveries
            .iter()
            .map(|delivery| delivery.key.entity_id().unwrap().id())
            .collect()
    }

    /// `Entity.dampensVibrations` of the source, on every post: a warden always, an item
    /// entity when its stack is in the tag.
    #[test]
    fn posts_carry_the_source_dampening() {
        use crate::entity::item::ItemEntity;
        use crate::entity::{Entity, EntityBase, EntityKind, add_fresh_entity};
        use plank_items::{ItemId, ItemStack};

        let mut world = MemoryWorld::new();
        world.listen(BlockPos::new(0, 68, 0), 16);
        let at = Vec3::new(0.5, 64.0, 0.5);
        let item = |world: &mut MemoryWorld, name: &str| {
            let type_id = crate::entity::types::type_id("minecraft:item").unwrap();
            let id = world.context().entity_ids.next();
            let base = EntityBase::new(id, 0, type_id, at, 0.25, 0.25);
            let stack = ItemStack::of(ItemId::from_name(name).unwrap(), 1);
            let kind = EntityKind::Item(Box::new(ItemEntity::new(stack)));
            add_fresh_entity(world, Entity { base, kind })
        };
        let cases = [
            (item(&mut world, "minecraft:stick"), false),
            (item(&mut world, "minecraft:white_wool"), true),
            (world.add_mob("minecraft:warden", at), true),
            (world.add_mob("minecraft:cow", at), false),
        ];
        for (id, dampens) in cases {
            world.take_game_events();
            let context = GameEventContext::of(EntityRef::Stored(id));
            post_game_event(&mut world, GameEvent::HIT_GROUND, at, &context);
            let posts = world.take_game_events();
            assert_eq!(
                posts[0].context.source_flags.dampens_vibrations, dampens,
                "{id}"
            );
        }
    }

    #[test]
    fn empty_registry_is_a_cheap_no_op() {
        let mut world = MemoryWorld::new();
        assert!(collect_deliveries(&world, GameEvent::STEP, Vec3::new(0.5, 0.5, 0.5)).is_empty());
        assert!(!post_game_event(
            &mut world,
            GameEvent::STEP,
            Vec3::new(0.5, 0.5, 0.5),
            &GameEventContext::default()
        ));
    }

    #[test]
    fn visits_only_the_sections_within_the_radius() {
        let mut world = MemoryWorld::new();
        // Within the radius.
        register(
            &mut world,
            1,
            Vec3::new(0.5, 0.5, 0.5),
            16,
            DeliveryMode::Unspecified,
        );
        // 17 blocks away: its section is inside the radius but its own range does not reach.
        register(
            &mut world,
            2,
            Vec3::new(17.5, 0.5, 0.5),
            16,
            DeliveryMode::Unspecified,
        );
        // In a section inside the radius, but its own range does not reach.
        register(
            &mut world,
            3,
            Vec3::new(15.5, 0.5, 0.5),
            2,
            DeliveryMode::Unspecified,
        );

        let deliveries = collect_deliveries(&world, GameEvent::STEP, Vec3::new(0.5, 0.5, 0.5));
        assert_eq!(posted(&deliveries), [1]);
    }

    #[test]
    fn the_radius_gate_uses_block_positions() {
        let mut world = MemoryWorld::new();
        // 16.9 blocks away: block distance 16, heard.
        register(
            &mut world,
            1,
            Vec3::new(16.9, 0.5, 0.5),
            16,
            DeliveryMode::Unspecified,
        );
        // 17.0: one block further.
        register(
            &mut world,
            2,
            Vec3::new(17.0, 0.5, 0.5),
            16,
            DeliveryMode::Unspecified,
        );
        let deliveries = collect_deliveries(&world, GameEvent::STEP, Vec3::new(0.1, 0.5, 0.5));
        assert_eq!(posted(&deliveries), [1]);
    }

    #[test]
    fn another_dimension_is_ignored() {
        let mut world = MemoryWorld::new();
        world.context().game_events.register(ListenerEntry::entity(
            "minecraft:the_nether",
            EntityRef::Stored(1),
            Vec3::new(0.5, 0.5, 0.5),
            16,
            DeliveryMode::Unspecified,
        ));
        assert!(collect_deliveries(&world, GameEvent::STEP, Vec3::new(0.5, 0.5, 0.5)).is_empty());
    }

    #[test]
    fn sections_walk_x_then_z_then_y() {
        let mut world = MemoryWorld::new();
        // One listener per section, registered in reverse walk order.
        let sections = [
            (4, [1, 0, 0]),
            (3, [0, 0, 1]),
            (2, [0, 1, 0]),
            (1, [0, 0, 0]),
        ];
        for (id, [x, y, z]) in sections {
            #[allow(clippy::cast_precision_loss, reason = "small coordinates")]
            let position = Vec3::new(
                f64::from(x * 16) + 0.5,
                f64::from(y * 16) + 0.5,
                f64::from(z * 16) + 0.5,
            );
            register(&mut world, id, position, 64, DeliveryMode::Unspecified);
        }
        let deliveries = collect_deliveries(&world, GameEvent::STEP, Vec3::new(0.5, 0.5, 0.5));
        assert_eq!(posted(&deliveries), [1, 2, 3, 4]);
    }

    #[test]
    fn by_distance_listeners_are_handled_nearest_first_after_unspecified() {
        let mut world = MemoryWorld::new();
        register(
            &mut world,
            1,
            Vec3::new(9.5, 0.5, 0.5),
            16,
            DeliveryMode::ByDistance,
        );
        register(
            &mut world,
            2,
            Vec3::new(3.5, 0.5, 0.5),
            16,
            DeliveryMode::Unspecified,
        );
        register(
            &mut world,
            3,
            Vec3::new(1.5, 0.5, 0.5),
            16,
            DeliveryMode::ByDistance,
        );
        register(
            &mut world,
            4,
            Vec3::new(5.5, 0.5, 0.5),
            16,
            DeliveryMode::ByDistance,
        );

        let deliveries = collect_deliveries(&world, GameEvent::STEP, Vec3::new(0.5, 0.5, 0.5));
        // Unspecified first (walk order), then by distance: 3 (1), 4 (5), 1 (9).
        assert_eq!(posted(&deliveries), [2, 3, 4, 1]);
    }

    #[test]
    fn equal_distances_keep_registration_order() {
        let mut world = MemoryWorld::new();
        register(
            &mut world,
            1,
            Vec3::new(-1.5, 0.5, 0.5),
            16,
            DeliveryMode::ByDistance,
        );
        register(
            &mut world,
            2,
            Vec3::new(2.5, 0.5, 0.5),
            16,
            DeliveryMode::ByDistance,
        );
        register(
            &mut world,
            3,
            Vec3::new(0.5, 0.5, 2.5),
            16,
            DeliveryMode::ByDistance,
        );
        let deliveries = collect_deliveries(&world, GameEvent::STEP, Vec3::new(0.5, 0.5, 0.5));
        assert_eq!(posted(&deliveries), [1, 2, 3]);
    }

    #[test]
    fn a_move_re_indexes_the_listener() {
        let mut world = MemoryWorld::new();
        register(
            &mut world,
            1,
            Vec3::new(0.5, 0.5, 0.5),
            16,
            DeliveryMode::Unspecified,
        );
        let key = ListenerKey::entity(DIMENSION, EntityRef::Stored(1));
        assert!(
            world
                .context()
                .game_events
                .move_listener(key, Vec3::new(17.5, 0.5, 0.5))
        );
        assert!(collect_deliveries(&world, GameEvent::STEP, Vec3::new(0.5, 0.5, 0.5)).is_empty());
    }

    #[test]
    fn post_routes_the_deliveries_to_the_world() {
        let mut world = MemoryWorld::new();
        register(
            &mut world,
            1,
            Vec3::new(9.5, 0.5, 0.5),
            16,
            DeliveryMode::ByDistance,
        );
        register(
            &mut world,
            2,
            Vec3::new(3.5, 0.5, 0.5),
            16,
            DeliveryMode::Unspecified,
        );
        assert!(post_game_event(
            &mut world,
            GameEvent::STEP,
            Vec3::new(0.5, 0.5, 0.5),
            &GameEventContext::default()
        ));
        let deliveries = world.game_event_deliveries();
        let ids: Vec<i32> = deliveries
            .iter()
            .map(|delivery| delivery.key.entity_id().unwrap().id())
            .collect();
        assert_eq!(ids, [2, 1]);
        assert_eq!(world.game_event_deliveries().len(), 2);
    }
}
