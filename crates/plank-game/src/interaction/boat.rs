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
//!    there (`noCollision`), else the use fails;
//! 4. the boat is added, `entity_place` is posted where the ray hit, the item is consumed
//!    (not in creative) and the use succeeds with the client's swing.
//!
//! The item-used statistic is not tracked; the custom name of the stack is not copied to the boat yet (the spawn
//! egg path does not copy it either).

use plank_data::shapes::Aabb;
use plank_items::ItemStack;
use plank_types::Vec3;

use super::clip::{self, ClipFluid};
use super::place_context::Placer;
use super::use_on::{InteractionResult, SwingSource, UseContext, UseOutcome, player_event_context};
use crate::entity::index::IndexEntry;
use crate::entity::physics::shapes::CollisionContext;
use crate::entity::vehicle::record::VehicleKind;
use crate::world::BlockWorld;
use crate::world::game_event::GameEvent;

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
        )
    });
    if !spot_free {
        return Some(UseOutcome::of(InteractionResult::Fail));
    }
    if kind.spawn(world, location, placer.yaw).is_none() {
        return Some(UseOutcome::of(InteractionResult::Fail));
    }
    let event_context = player_event_context(placer);
    world.post_game_event(GameEvent::ENTITY_PLACE, location, &event_context);
    // `ItemStack.consume(1, player)`: creative players keep the stack.
    if !placer.infinite_materials() {
        stack.shrink(1);
    }
    Some(UseOutcome::of(InteractionResult::Success(
        SwingSource::Client,
    )))
}

/// The entities the pick ray may stop at (`EntitySelector.CAN_BE_PICKED`): a stored record
/// that is pickable (alive, a living entity or a vehicle: `LivingEntity.isPickable` and
/// `AbstractBoat`/`AbstractMinecart`'s `!isRemoved`), an interaction, or a player that is not
/// a spectator.
fn pickable_box(
    world: &dyn BlockWorld,
    entry: IndexEntry,
    record: Option<&crate::entity::Entity>,
) -> Option<Aabb> {
    match (entry, record) {
        (IndexEntry::Entity(_), Some(record)) => {
            let pickable = record.base.is_alive()
                && matches!(
                    record.kind,
                    crate::entity::EntityKind::Mob(_)
                        | crate::entity::EntityKind::Vehicle(_)
                        | crate::entity::EntityKind::Interaction(_)
                );
            pickable.then(|| record.base.bounding_box())
        }
        (IndexEntry::Player(id), _) => world
            .players()
            .iter()
            .find(|p| p.entity_id == id && p.alive && !p.spectator)
            .map(|p| p.bounding_box),
        _ => None,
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
