//! `BoatItem.use` (M11d BT): the boat item places a boat where the player's ray hits,
//! unless an entity is in the way of the pick ray or the boat does not fit.
//!
//! Vanilla's order:
//!
//! 1. the ray trace with `ClipContext.Fluid.ANY` over the block interaction range; a miss
//!    passes;
//! 2. the pick ray: the entities within the player's box stretched five blocks along the
//!    view and inflated by one; if one's box (inflated by its pick radius) holds the eye,
//!    the use passes;
//! 3. a block hit spawns the boat at the hit location, facing the player; it must fit
//!    there (`noCollision`: no block, no boat, minecart or pushable living entity, the
//!    user included), else the use fails;
//! 4. the boat is added with the stack's custom name, `entity_place` is posted where the
//!    ray hit, the item is consumed (not in creative), its use is counted and the use
//!    succeeds with the client's swing.

use plank_data::shapes::Aabb;
use plank_items::ItemStack;
use plank_types::Vec3;

use super::clip::{self, ClipFluid};
use super::place_context::Placer;
use super::use_on::{InteractionResult, SwingSource, UseContext, UseOutcome, player_event_context};
use crate::entity::collider::collidable;
use crate::entity::index::IndexEntry;
use crate::entity::mob::push::record_pushable;
use crate::entity::physics::shapes::CollisionContext;
use crate::entity::projectile::ProjectileKind;
use crate::entity::static_entity::{StaticKind, armor_stand};
use crate::entity::vehicle::record::VehicleKind;
use crate::entity::{Entity, EntityKind};
use crate::living::travel::on_climbable;
use crate::world::BlockWorld;
use crate::world::game_event::GameEvent;

/// The margin the server takes off the new boat's box before the entity test.
const COLLISION_EPSILON: f64 = 1.0e-7;

/// Whether `stack` is a boat item (`BoatItem` overrides `Item.use`).
pub fn has_use(stack: &ItemStack) -> bool {
    matches!(
        VehicleKind::of_name(stack.item().name()),
        Some(VehicleKind::Boat { .. })
    )
}

/// `BoatItem.use` of the boat in `stack` (see the module documentation), over the use
/// `range`. `None` when the stack is not a boat.
pub fn use_item(
    world: &mut dyn BlockWorld,
    context: &UseContext<'_, '_>,
    stack: &mut ItemStack,
    range: f64,
) -> Option<UseOutcome> {
    if !has_use(stack) {
        return None;
    }
    let placer = context.placer;
    let (from, to) = clip::hand_ray(placer, range);
    let Some(hit) = clip::clip(world.as_dyn(), from, to, ClipFluid::Any) else {
        return Some(UseOutcome::of(InteractionResult::Pass));
    };
    if entity_in_the_way(world.as_dyn(), placer) {
        return Some(UseOutcome::of(InteractionResult::Pass));
    }
    // 26.4: the boat's type is the stack's `entity_data` type; absent or not a boat fails.
    let Some(kind) = VehicleKind::of_stack(stack).filter(|k| matches!(k, VehicleKind::Boat { .. }))
    else {
        return Some(UseOutcome::of(InteractionResult::Fail));
    };
    let location = hit.location;
    let spot_free = boat_box(kind, location).is_some_and(|box_| {
        crate::entity::physics::collide::no_collision(
            world.as_dyn(),
            &box_,
            &CollisionContext::empty(),
        ) && !entity_in_the_box(world.as_dyn(), &box_)
    });
    if !spot_free {
        return Some(UseOutcome::of(InteractionResult::Fail));
    }
    let Some(id) = kind.spawn(world, location, placer.yaw) else {
        return Some(UseOutcome::of(InteractionResult::Fail));
    };
    if let Some(plank_items::ComponentValue::Text(name)) =
        stack.get(plank_items::ComponentType::CUSTOM_NAME)
        && let Ok(tag) = plank_items::components::text::text_to_nbt(name)
        && let Some(entity) = world.context().entities.get_mut(id)
    {
        entity.base.custom_name = Some(tag);
    }
    let event_context = player_event_context(placer);
    world.post_game_event(GameEvent::ENTITY_PLACE, location, &event_context);
    let item = stack.item().name();
    // `ItemStack.consume(1, player)`: creative players keep the stack.
    if !placer.infinite_materials() {
        stack.shrink(1);
    }
    world
        .context()
        .award
        .award(placer.entity_id, crate::stat::StatKind::Used, item, 1);
    Some(UseOutcome::of(InteractionResult::Success(
        SwingSource::Client,
    )))
}

/// The entities the pick ray may stop at (`EntitySelector.CAN_BE_PICKED`, `isPickable`),
/// each with its box inflated by its pick radius: living entities (a marker armor stand is
/// not), vehicles, primed TNT, falling blocks, hanging entities, end crystals, shulker
/// bullets and redirectable projectiles (radius 1), interactions, and players that are not
/// spectators.
fn pickable_box(
    world: &dyn BlockWorld,
    entry: IndexEntry,
    record: Option<&Entity>,
) -> Option<Aabb> {
    match (entry, record) {
        (IndexEntry::Entity(_), Some(record)) if record.base.is_alive() => {
            let radius = match &record.kind {
                EntityKind::Mob(_)
                | EntityKind::Vehicle(_)
                | EntityKind::PrimedTnt(_)
                | EntityKind::FallingBlock(_)
                | EntityKind::Interaction(_) => 0.0,
                EntityKind::Static(entity)
                    if !(entity.kind() == Some(StaticKind::ArmorStand)
                        && armor_stand::is_marker(&entity.raw)) =>
                {
                    0.0
                }
                EntityKind::Projectile(projectile)
                    if projectile.kind.is_redirectable()
                        || matches!(projectile.kind, ProjectileKind::ShulkerBullet(_)) =>
                {
                    1.0
                }
                _ => return None,
            };
            let [x0, y0, z0, x1, y1, z1] = record.bounding_box();
            Some([
                x0 - radius,
                y0 - radius,
                z0 - radius,
                x1 + radius,
                y1 + radius,
                z1 + radius,
            ])
        }
        (IndexEntry::Player(id), _) => world
            .players()
            .iter()
            .find(|p| p.entity_id == id && p.alive && !p.spectator)
            .map(|p| p.bounding_box),
        _ => None,
    }
}

/// The entity part of the new boat's `noCollision`: a boat collides with every entity that
/// can be collided with or pushed (vehicles, shulkers, pushable living entities and
/// players), the user too.
fn entity_in_the_box(world: &dyn BlockWorld, box_: &Aabb) -> bool {
    let intersects = |other: &Aabb| {
        (0..3).all(|axis| {
            box_[axis] < other[axis + 3] - COLLISION_EPSILON
                && box_[axis + 3] > other[axis] + COLLISION_EPSILON
        })
    };
    let player_in_it = world.players().iter().any(|p| {
        p.alive && !p.spectator && !on_climbable(world, p.feet) && intersects(&p.bounding_box)
    });
    player_in_it
        || !world
            .context_ref()
            .entities
            .entities_in(box_, |entity| {
                stops_a_boat(world, entity) && intersects(&entity.bounding_box())
            })
            .is_empty()
}

/// `AbstractBoat.canVehicleCollide` of a new boat (which rides nothing) with a stored entity:
/// it can be collided with (boats, shulkers) or it is pushable: vehicles, and living entities
/// but a bat, a frozen creaking, a digging or emerging warden, a ridden horse or camel and
/// one on a climbable block.
fn stops_a_boat(world: &dyn BlockWorld, entity: &Entity) -> bool {
    if !entity.base.is_alive() {
        return false;
    }
    if collidable(entity) {
        return true;
    }
    match &entity.kind {
        EntityKind::Vehicle(_) => true,
        EntityKind::Mob(mob) => {
            !mob.is_digging_or_emerging() && record_pushable(world, entity).is_some()
        }
        _ => false,
    }
}

/// `AABB.contains(Vec3)`: the half-open box test.
fn contains(box_: &Aabb, point: Vec3) -> bool {
    point.x >= box_[0]
        && point.x < box_[3]
        && point.y >= box_[1]
        && point.y < box_[4]
        && point.z >= box_[2]
        && point.z < box_[5]
}

/// The entity-pick part of [`use_item`]: whether a pickable entity's box holds the eye.
fn entity_in_the_way(world: &dyn BlockWorld, placer: &Placer) -> bool {
    let view = clip::view_vector(placer.pitch, placer.yaw);
    let reach = Vec3::new(view.x * 5.0, view.y * 5.0, view.z * 5.0);
    let player_box: Aabb = [
        placer.feet.x - 0.3,
        placer.feet.y,
        placer.feet.z - 0.3,
        placer.feet.x + 0.3,
        placer.feet.y + 1.8,
        placer.feet.z + 0.3,
    ];
    let area: Aabb = [
        player_box[0] + reach.x.min(0.0) - 1.0,
        player_box[1] + reach.y.min(0.0) - 1.0,
        player_box[2] + reach.z.min(0.0) - 1.0,
        player_box[3] + reach.x.max(0.0) + 1.0,
        player_box[4] + reach.y.max(0.0) + 1.0,
        player_box[5] + reach.z.max(0.0) + 1.0,
    ];
    let mut blocked = false;
    world
        .context_ref()
        .entities
        .query_each(&area, |entry, record| {
            // The ray starts inside its user, who is left out of the query.
            if entry != IndexEntry::Player(placer.entity_id)
                && let Some(found) = pickable_box(world, entry, record)
                && contains(&found, placer.eyes)
            {
                blocked = true;
            }
        });
    blocked
}

/// The box the boat of `kind` would occupy at `pos` (its type's box around the position).
fn boat_box(kind: VehicleKind, pos: Vec3) -> Option<Aabb> {
    let type_id = crate::entity::types::type_id(&kind.entity_name())?;
    let info = crate::entity::types::info(type_id)?;
    let half = f64::from(info.width) / 2.0;
    Some([
        pos.x - half,
        pos.y,
        pos.z - half,
        pos.x + half,
        pos.y + f64::from(info.height),
        pos.z + half,
    ])
}
