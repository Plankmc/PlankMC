//! Mob pushing and cramming (M11a design §5 LT, M2.9): `pushEntities` with Paper's
//! `numCollisions` cap and the cramming roll.
//!
//! [`push_entities`] follows Paper's `LivingEntity.pushEntities`:
//!
//! 1. nothing when the mob is not pushable (dead, or on a climbable block), or when both
//!    `max_entity_cramming` and Paper's `max-entity-collisions` (8) are 0;
//! 2. the pushable entities whose box meets the mob's (live mobs not on a climbable block,
//!    players that are not spectators), in index order;
//! 3. the cramming roll: with more than `max_entity_cramming − 1` of them, one `nextInt(4)`
//!    of the entity random; on 0 the non-passengers (all of them: no record rides) are
//!    counted again and above `max − 1` the mob takes 6 `cramming` damage (design D8: no
//!    draw below the threshold);
//! 4. the pushes, capped by Paper's per-entity counter: the mob's counter first decays by the
//!    cap, then each push (while it is below the cap) counts one on both entities, and
//!    `other.push(mob)` moves both apart (`Entity.push`).
//!
//! An awake pusher and a sleeping body it pushes both stay still (`LivingEntity.push`), and a
//! push inside one vehicle stack moves nothing; what the pusher's own `doPush` adds still
//! runs in both cases.
//!
//! An entity that carries a rider is not moved (`Entity.push`'s `isVehicle` test), and a
//! ridden horse is not pushable at all (`AbstractHorse.isPushable`), so it pushes nothing.
//!
//! A player pushed by a mob is left alone: the client owns its motion and a push sets no
//! `hurtMarked` (only the mob's own share applies). A player's own `pushEntities` pushes the mobs
//! and minecarts it overlaps ([`pushed_by_player`]).

use plank_types::Vec3;

use super::MobCtx;
use crate::entity::activation::MAX_ENTITY_COLLISIONS;
use crate::entity::index::IndexEntry;
use crate::entity::{EntityKind, EntityRef};
use crate::living::damage::DamageSource;
use crate::living::tick::push_share;
use crate::living::travel::on_climbable;
use crate::world::BlockWorld;

/// One pushable entity next to the mob.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Pushable {
    entity: EntityRef,
    pos: Vec3,
}

/// `LivingEntity.isPushable` of the stored mob `id`: alive and not on a climbable block.
fn mob_pushable(world: &dyn BlockWorld, id: i32) -> Option<Vec3> {
    record_pushable(world, world.context_ref().entities.get(id)?)
}

/// [`mob_pushable`] of a record already read.
pub(crate) fn record_pushable(
    world: &dyn BlockWorld,
    entity: &crate::entity::Entity,
) -> Option<Vec3> {
    let EntityKind::Mob(mob) = &entity.kind else {
        return None;
    };
    // A bat is never pushable (Paper: `isCollidable` is false), so it pushes nothing either.
    if matches!(mob.species, super::species::Species::Bat(_)) {
        return None;
    }
    // M11c2 CK: a frozen creaking is not pushable (nor pushed). M11c2 DE: the ender dragon's
    // `aiStep` never calls `LivingEntity.pushEntities` (its wing and head knockbacks are
    // separate), so it neither pushes nor is pushed here.
    if !super::kinds::creaking::is_pushable(mob)
        || matches!(mob.species, super::species::Species::EnderDragon(_))
    {
        return None;
    }
    // `AbstractHorse.isPushable`: not while ridden (the camels are horses too).
    let horse = matches!(
        mob.species,
        super::species::Species::Camel(_) | super::species::Species::CamelHusk(_)
    ) || super::kinds::abstract_horse::with_horse(mob, |_| ()).is_some();
    if horse && !entity.base.passenger_ids.is_empty() {
        return None;
    }
    let alive = entity.base.is_alive() && mob.living.health > 0.0;
    // A spider's own climbing flag replaces the block test (M11b CS).
    let climbing = || {
        crate::entity::mob::kinds::spider::climbable_override(mob)
            .unwrap_or_else(|| on_climbable(world, entity.base.pos))
    };
    (alive && !climbing()).then_some(entity.base.pos)
}

/// A minecart is pushable (`AbstractMinecart.isPushable`): a mob overlapping one pushes it by
/// the cart's own rule (`AbstractMinecart.push`), as a pig riding a cart pushes the cart it
/// meets. Returns its position when `record` is a live minecart.
fn cart_pushable(record: &crate::entity::Entity) -> Option<Vec3> {
    let EntityKind::Vehicle(vehicle) = &record.kind else {
        return None;
    };
    (record.base.is_alive()
        && matches!(
            vehicle.kind,
            crate::entity::vehicle::record::VehicleKind::Minecart(_)
        ))
    .then_some(record.base.pos)
}

/// `LivingEntity.push(Entity)` does nothing on a sleeping body, so an entity's `doPush` of
/// the stored mob `id` moves neither of the two while it sleeps. (Its own `pushEntities`
/// still pushes what it overlaps, and that moves both.)
fn sleeps(world: &dyn BlockWorld, id: i32) -> bool {
    world.context_ref().entities.get(id).is_some_and(
        |entity| matches!(&entity.kind, EntityKind::Mob(mob) if mob.mob.sleeping_pos.is_some()),
    )
}

/// `level.getPushableEntities(mob, box)`: the pushable entities other than the mob whose box
/// meets the mob's, in index order.
fn pushable_entities(world: &dyn BlockWorld, id: i32) -> Vec<Pushable> {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return Vec::new();
    };
    let aabb = entity.base.bounding_box();
    let mut out = Vec::new();
    world
        .context_ref()
        .entities
        .query_each(&aabb, |entry, record| {
            let found = match (entry, record) {
                (IndexEntry::Entity(other), Some(record)) if other != id => cart_pushable(record)
                    .or_else(|| record_pushable(world, record))
                    .map(|pos| Pushable {
                        entity: EntityRef::Stored(other),
                        pos,
                    }),
                (IndexEntry::Player(player), _) => world
                    .players()
                    .iter()
                    .find(|p| p.entity_id == player && p.alive && !p.spectator)
                    .map(|p| Pushable {
                        entity: EntityRef::Player(player),
                        pos: p.feet,
                    }),
                (IndexEntry::Entity(_), _) => None,
            };
            out.extend(found);
        });
    out
}

/// `Entity.push(x, 0, z)` of the stored entity `id`: the motion grows and the entity needs a
/// motion sync.
fn add_push(world: &mut dyn BlockWorld, id: i32, push: Vec3) {
    if !(push.x.is_finite() && push.z.is_finite()) {
        return;
    }
    if let Some(entity) = world.context().entities.get_mut(id) {
        let base = &mut entity.base;
        base.motion = Vec3::new(
            base.motion.x + push.x,
            base.motion.y,
            base.motion.z + push.z,
        );
        base.needs_sync = true;
    }
}

/// `pushEntities` of the mob in `cx`; see the module documentation.
pub fn push_entities(cx: &mut MobCtx<'_>) {
    let id = cx.id;
    if mob_pushable(cx.world.as_dyn(), id).is_none() {
        return;
    }
    let max_cramming = cx.rules().max_entity_cramming;
    if max_cramming <= 0 && MAX_ENTITY_COLLISIONS <= 0 {
        return;
    }
    let others = pushable_entities(cx.world.as_dyn(), id);
    if others.is_empty() {
        return;
    }
    // Every entity found counts towards the roll; then only those that ride nothing do.
    let count = i32::try_from(others.len()).unwrap_or(i32::MAX);
    if max_cramming > 0
        && count > max_cramming - 1
        && cx.e().next_int(4) == 0
        && others
            .iter()
            .filter(|other| vehicle_of(other.entity, cx).is_none())
            .count()
            >= usize::try_from(max_cramming).unwrap_or(usize::MAX)
    {
        cx.hurt(
            EntityRef::Stored(id),
            &DamageSource::of("minecraft:cramming"),
            6.0,
        );
    }
    let activation = &mut cx.world.context().entities.activation;
    let mut own = (activation.collisions(id) - MAX_ENTITY_COLLISIONS).max(0);
    let mut pushed = Vec::new();
    for other in others {
        if own >= MAX_ENTITY_COLLISIONS {
            break;
        }
        if let EntityRef::Stored(other_id) = other.entity {
            let theirs = activation.collisions(other_id);
            activation.set_collisions(other_id, theirs + 1);
        }
        own += 1;
        pushed.push(other);
    }
    activation.set_collisions(id, own);
    for other in pushed {
        do_push(cx, other);
    }
}

/// The vehicle `other` rides directly.
fn vehicle_of(other: EntityRef, cx: &MobCtx<'_>) -> Option<i32> {
    match other {
        EntityRef::Player(player) => cx.players.vehicle(player),
        EntityRef::Stored(stored) => cx
            .world
            .context_ref()
            .entities
            .get(stored)
            .and_then(|entity| entity.base.vehicle),
    }
}

/// A player's team id, from the world's player facts.
fn player_team(world: &dyn BlockWorld, id: i32) -> Option<u16> {
    world
        .players()
        .iter()
        .find(|facts| facts.entity_id == id)
        .and_then(|facts| facts.team)
}

/// `doPush(other)` = `other.push(mob)`: the mob moves away from `other` (when it is still
/// pushable), and a stored `other` away from the mob.
fn do_push(cx: &mut MobCtx<'_>, other: Pushable) {
    let id = cx.id;
    let Some(pos) = cx.entity().map(|entity| entity.base.pos) else {
        return;
    };
    // `Entity.push` does nothing inside one vehicle stack (`isPassengerOfSameVehicle`);
    // what the pusher's own `doPush` adds still runs.
    let top = vehicle_of(other.entity, cx).unwrap_or(other.entity.id());
    if root_vehicle(cx.world.as_dyn(), top) == root_vehicle(cx.world.as_dyn(), id) {
        after_push(cx, other.entity);
        return;
    }
    // A minecart's own rule moves it and the mob (`AbstractMinecart.push`).
    if let EntityRef::Stored(other_id) = other.entity
        && crate::entity::vehicle::minecart::pushed_by_mob(cx.world, other_id, id)
    {
        return;
    }
    let Some(share) = push_share(other.pos, pos) else {
        return;
    };
    // The team collision rule: the pushed entity's rule decides whether the pushing mob may
    // push it. A mob (or any non-player) has no team; a player carries its team id.
    let pushed_team = match other.entity {
        EntityRef::Player(id) => player_team(cx.world.as_dyn(), id),
        EntityRef::Stored(_) => None,
    };
    if !cx
        .world
        .context_ref()
        .teams
        .can_collide_ids(None, pushed_team)
    {
        return;
    }
    // A sleeping `other` takes no push and gives none back. A sleeping player still moves
    // the mob by its own `pushEntities` ([`pushed_by_player`]).
    let asleep = match other.entity {
        EntityRef::Stored(other_id) => sleeps(cx.world.as_dyn(), other_id),
        EntityRef::Player(player) => cx.players.sleeping(player).is_some(),
    };
    if !asleep {
        if let EntityRef::Stored(other_id) = other.entity
            && mob_pushable(cx.world.as_dyn(), other_id).is_some()
            && !is_vehicle(cx.world.as_dyn(), other_id)
        {
            add_push(cx.world, other_id, Vec3::new(-share.x, 0.0, -share.z));
        }
        if mob_pushable(cx.world.as_dyn(), id).is_some() && !is_vehicle(cx.world.as_dyn(), id) {
            add_push(cx.world, id, share);
        }
    }
    after_push(cx, other.entity);
}

/// `Entity.isVehicle` of the stored entity `id`: something rides it.
fn is_vehicle(world: &dyn BlockWorld, id: i32) -> bool {
    world
        .context_ref()
        .entities
        .get(id)
        .is_some_and(|entity| !entity.base.passenger_ids.is_empty())
}

/// What a mob's `doPush` adds to `Entity.push`.
fn after_push(cx: &mut MobCtx<'_>, other: EntityRef) {
    // CU: `SulfurCube.doPush` applies its archetype's contact damage to what it pushed.
    super::kinds::sulfur_cube::contact_damage(cx, other);
    // M11c2 WD: `Warden.doPush` raises anger at what it pushed (a touch cooldown).
    if matches!(
        cx.mob().species,
        crate::entity::mob::species::Species::Warden(_)
    ) {
        super::kinds::warden::do_push(cx, other);
    }
}

/// A player's `pushEntities` against the mobs and minecarts (`ServerPlayer.doTick` runs `aiStep`; the
/// caller skips it while the tick rate does not run normally, as `ServerPlayer` does): every
/// pushable mob or minecart whose box meets the player's `aabb`, in index order and under
/// Paper's collision cap, gets `Entity.push(player)`'s share away from the player's `feet`
/// (a minecart by its own rule, `AbstractMinecart.push`, also with a rider in it). The
/// player's own share is left alone (the client owns its motion); the cramming roll draws from
/// the player's random and hurts only the player, so it is not modelled here.
/// `pusher_team` is the pushing player's scoreboard team: a `never` collision rule there
/// selects no target (`EntitySelector.pushableBy`). `vehicle` is what the player rides:
/// nothing of the same vehicle stack is pushed (`isPassengerOfSameVehicle`). Returns
/// whether a mob or minecart was pushed.
pub fn pushed_by_player(
    world: &mut dyn BlockWorld,
    feet: Vec3,
    aabb: &plank_data::shapes::Aabb,
    pusher_team: Option<u16>,
    vehicle: Option<i32>,
) -> bool {
    let mut targets = Vec::new();
    {
        let view = world.as_dyn();
        // A mob has no modelled team, so the pushed side is the teamless `always` default;
        // the pusher's own rule is the one that can refuse.
        if !view.context_ref().teams.can_collide_ids(pusher_team, None) {
            return false;
        }
        let own_root = vehicle.map(|vehicle| root_vehicle(view, vehicle));
        view.context_ref()
            .entities
            .query_each(aabb, |entry, record| {
                if let (IndexEntry::Entity(id), Some(record)) = (entry, record)
                    && own_root.is_none_or(|own| own != root_vehicle(view, id))
                    && let Some(pos) =
                        cart_pushable(record).or_else(|| record_pushable(view, record))
                {
                    targets.push((id, pos));
                }
            });
    }
    let mut own = 0;
    for (id, pos) in targets {
        if own >= MAX_ENTITY_COLLISIONS {
            break;
        }
        let activation = &mut world.context().entities.activation;
        let theirs = activation.collisions(id);
        activation.set_collisions(id, theirs + 1);
        own += 1;
        if crate::entity::vehicle::minecart::pushed_by_player(world, id, feet) {
            continue;
        }
        if !sleeps(world.as_dyn(), id)
            && let Some(share) = push_share(feet, pos)
            && !is_vehicle(world.as_dyn(), id)
        {
            add_push(world, id, share);
        }
    }
    own > 0
}

/// The bottom of the stored entity `id`'s vehicle stack (`getRootVehicle`).
pub fn root_vehicle(world: &dyn BlockWorld, id: i32) -> i32 {
    let mut root = id;
    for _ in 0..64 {
        let store = &world.context_ref().entities;
        match store.get(root).and_then(|e| e.base.vehicle) {
            Some(vehicle) => root = vehicle,
            None => break,
        }
    }
    root
}

#[cfg(test)]
mod tests;
