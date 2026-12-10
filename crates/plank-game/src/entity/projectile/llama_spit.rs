//! `minecraft:llama_spit` (M11d LL): the llama's spit projectile.
//!
//! No saved keys of its own: `Projectile`'s codec covers it (`Owner`, `LeftOwner`,
//! `HasBeenShot`, `can_break`).
//!
//! **Tick** ([`tick`]): `Projectile.tick` (the has-been-shot latch, the left-owner check, the
//! base tick), then the hit test along the **old** motion; the hit's reaction (an entity is
//! hurt for 1.0 by `minecraft:spit` when the owner is living, and the spit flies on; a block
//! ends it); the move by the old motion; the rotation toward it; and finally the discard when
//! the box touches no air or the spit is in water, else the air drag 0.99 and the gravity
//! 0.06 for the next tick.
//!
//! Paper adds remove causes only: the block hit is a hit, the air/water discards are
//! despawns.

use plank_types::Vec3;

use super::hit::{self, MoveHit};
use super::motion::{add, scale};
use super::shoot::update_rotation;
use super::{ProjectileKind, begin_tick, can_hit_entity, end_tick, get};
use crate::entity::physics::{fluid, inside};
use crate::entity::players::PlayerPort;
use crate::entity::{EntityKind, EntityRef, RemovalReason, remove_entity};
use crate::world::BlockWorld;

/// `LlamaSpit.getDefaultGravity`.
pub const GRAVITY: f64 = 0.06;
/// `LlamaSpit.getAirDrag`.
pub const AIR_DRAG: f32 = 0.99;
/// The damage of a spit hit (`hurtServer(..., 1.0F)`).
pub const DAMAGE: f32 = 1.0;
/// The damage type of a spit (`DamageTypes.SPIT`).
pub const DAMAGE_TYPE: &str = "minecraft:spit";

/// Whether record `id` is a llama spit.
pub fn is_spit(world: &dyn BlockWorld, id: i32) -> bool {
    get(world, id).is_some_and(|projectile| matches!(projectile.kind, ProjectileKind::LlamaSpit))
}

/// Whether record `id` is still in the level.
fn alive(world: &dyn BlockWorld, id: i32) -> bool {
    world
        .context_ref()
        .entities
        .get(id)
        .is_some_and(|entity| entity.base.is_alive())
}

/// One spit tick (`LlamaSpit.tick`); see the module documentation.
pub fn tick(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, id: i32) {
    if !is_spit(world.as_dyn(), id) {
        return;
    }
    // `super.tick()`: the projectile latch and the entity base tick.
    begin_tick(world, players, id);
    let heights = fluid::update_fluid_state(world, EntityRef::Stored(id));
    inside::base_tick_stored(world, id, heights.in_lava);
    end_tick(world, id);
    if !alive(world.as_dyn(), id) {
        return;
    }
    let Some(entity) = world.context_ref().entities.get(id) else {
        return;
    };
    let (pos, motion, bounds, margin) = (
        entity.base.pos,
        entity.base.motion,
        entity.bounding_box(),
        hit::margin(entity.base.tick_count),
    );
    let found = {
        let level = world.as_dyn();
        let port: &dyn PlayerPort = players;
        hit::hit_on_move_vector(level, pos, motion, &bounds, margin, &|target| {
            can_hit_entity(level, port, id, target)
        })
    };
    if let Some(found) = found {
        react(world, players, id, &found);
    }
    if !alive(world.as_dyn(), id) {
        return;
    }
    // The rotation still reads the old motion (`updateRotation` runs before the new one is set).
    if let Some(entity) = world.context().entities.get_mut(id) {
        update_rotation(&mut entity.base);
    }
    // `findBlocksIn(boundingBox)` touches no air, or in water: discarded before the move.
    let (no_air, in_water) = {
        let entity = world.context_ref().entities.get(id);
        let in_water = entity.is_some_and(|entity| entity.base.physics.in_water);
        let no_air = entity.is_some_and(|entity| {
            let bounds = entity.bounding_box();
            crate::entity::physics::inside::between_closed(&bounds)
                .into_iter()
                .all(|pos| !crate::blocks::families::state::is_air(world.state(pos)))
        });
        (no_air, in_water)
    };
    if no_air || in_water {
        remove_entity(world, id, RemovalReason::Despawn);
        return;
    }
    if let Some(entity) = world.context().entities.get_mut(id) {
        let new_pos = found.map_or_else(|| add(pos, motion), |hit| hit.location());
        entity.base.pos = new_pos;
        entity.base.motion = scale(motion, f64::from(AIR_DRAG));
        if !entity.base.no_gravity {
            entity.base.motion = Vec3::new(
                entity.base.motion.x,
                entity.base.motion.y - GRAVITY,
                entity.base.motion.z,
            );
        }
    }
    world.context().entities.moved(id);
}

/// The hit's reaction: an entity hit deflects a redirectable projectile and hurts the target
/// when the owner is living (the spit flies on); a block hit runs the block's reaction and
/// discards the spit (`LlamaSpit.onHitEntity`/`onHitBlock`).
fn react(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, id: i32, found: &MoveHit) {
    match found {
        MoveHit::Entity(entity_hit) => {
            // A redirectable projectile is deflected instead of hit (`deflection`).
            let deflects = matches!(entity_hit.entity, EntityRef::Stored(target)
                if get(world.as_dyn(), target)
                    .is_some_and(|projectile| projectile.kind.is_redirectable()));
            super::throwable::hit_target(world, players, id, found, false);
            if !deflects && living_owner(world.as_dyn(), players, id).is_some() {
                super::throwable::hurt(world, players, id, entity_hit.entity, DAMAGE_TYPE, DAMAGE);
            }
        }
        MoveHit::Block(_) => {
            if super::throwable::hit_target(world, players, id, found, false) {
                remove_entity(world, id, RemovalReason::Discarded);
            }
        }
    }
}

/// `getOwner() instanceof LivingEntity`: the resolved owner when it is a living entity.
pub fn living_owner(
    world: &dyn BlockWorld,
    players: &dyn PlayerPort,
    id: i32,
) -> Option<EntityRef> {
    let owner = super::owner(world, players, id)?;
    match owner {
        EntityRef::Player(player) => players.living(player).map(|_| owner),
        EntityRef::Stored(record) => world
            .context_ref()
            .entities
            .get(record)
            .filter(|entity| matches!(entity.kind, EntityKind::Mob(_)) && entity.base.is_alive())
            .map(|_| owner),
    }
}
