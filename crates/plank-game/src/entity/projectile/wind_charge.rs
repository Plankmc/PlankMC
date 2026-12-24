//! Wind charges (M10b design B27; PJ §1.7; X1 S1, S7): the hurting-projectile tick with inertia
//! 1.0 everywhere, no burning and the box 0.15 lower ([`super::hurting`]'s flight); the
//! entity hit's `wind_charge` 1 then the burst at the charge, the block hit's burst at the hit
//! point plus 0.25 × the face normal, the burst above `max_y + 30`, and the burst itself.
//!
//! # The tick (`AbstractWindCharge.tick`)
//!
//! Above the build limit by more than 30 blocks (`getBlockY() > getMaxY() + 30`) the charge
//! bursts where it is and is discarded (26.3: before the flight; 26.4: `killFromHeight` after
//! the inertia and the unloaded-chunk discard). Otherwise it flies as a hurting projectile
//! ([`super::hurting`]: the acceleration of `acceleration_power`, 0.1 for a summoned charge and
//! 0 for a thrown one, then no change of speed), refusing other wind charges and end crystals
//! as targets. `noDeflectTicks` is [`super::deflect`]'s (counted by the tick count).
//!
//! # Hits (`AbstractWindCharge.onHitEntity`, `onHitBlock`, `onHit`)
//!
//! * An entity hit: a redirectable victim is turned towards the owner's look (`onHit`'s
//!   redirect), the victim is hurt with `wind_charge` 1 (direct the charge, causing a player
//!   owner; the knockback along the charge's lateral motion), then the burst at the charge's
//!   position (the hit location, the charge has moved there), then the discard.
//! * A block hit: the block's `onProjectileHit`, the burst at the hit location plus 0.25 × the
//!   hit face's normal, the discard.
//!
//! # The burst (`WindCharge.explode`, [`burst`])
//!
//! A TRIGGER explosion of radius 1.2 with no fire, the charge as the source (so its owner's
//! UUID becomes the owner of the projectiles it redirects, WT's rule), the wind charge's
//! damage calculator (no entity damage, knockback × 1.22, `#blocks_wind_charge_explosions`
//! immune, flying players spared), `gust_emitter_small` / `gust_emitter_large`, no block
//! particles, `entity.wind_charge.wind_burst`, and the impulse context on the players it
//! reaches ([`ExplosionParams::wind_charge`]). Paper's prime event has no listener (radius 1.2,
//! no fire).

use plank_types::Vec3;

use super::hit::MoveHit;
use super::hurting::{
    Flight, alive, counts_as_hit, face_normal, fly, hit_block, hurt_entity,
    redirect_if_redirectable,
};
use super::motion::{WIND_CHARGE_INERTIA, add, scale};
use super::{ProjectileKind, owner};
use crate::entity::players::PlayerPort;
use crate::entity::static_entity::end_crystal;
use crate::entity::{EntityKind, EntityRef, RemovalReason, remove_entity};
use crate::living::damage::DamageSource;
use crate::world::BlockWorld;
use crate::world::explosion::{self, ExplosionParams};

/// How much lower than its position a wind charge's box sits (`makeBoundingBox`'s 0.15F).
pub const BOX_OFFSET: f32 = 0.15;
/// The damage of a wind charge's entity hit.
pub const DAMAGE: f32 = 1.0;
/// The share of the hit face's normal a block hit's burst is moved out by.
pub const BLOCK_HIT_OFFSET: f64 = 0.25;
/// The height above the build limit beyond which a charge bursts.
pub const ABOVE_LIMIT: i32 = 30;

/// One wind charge tick (`AbstractWindCharge.tick` and `onHit`); see the module
/// documentation.
pub fn tick(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, id: i32) {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return;
    };
    let EntityKind::Projectile(projectile) = &entity.kind else {
        return;
    };
    let ProjectileKind::WindCharge(charge) = &projectile.kind else {
        return;
    };
    let acceleration = charge.acceleration_power;
    let breeze = charge.breeze;
    let pos = entity.base.pos;
    // 26.3 `AbstractWindCharge.tick` bursts above the limit before anything else; 26.4 moved
    // the check into `AbstractHurtingProjectile.tick` (`killFromHeight`, after the inertia
    // and the unloaded-chunk discard), so the flight reports it instead.
    let max_y = world.min_y() + world.height() - 1;
    if plank_data::game_data::current() != plank_data::GameVersion::V26_4
        && entity.base.block_pos().y > max_y + ABOVE_LIMIT
    {
        burst_kind(world, pos, Some(EntityRef::Stored(id)), breeze);
        remove_entity(world, id, RemovalReason::Discarded);
        return;
    }
    let found = match fly(
        world,
        players,
        id,
        acceleration,
        WIND_CHARGE_INERTIA,
        false,
        refuses,
    ) {
        Flight::Hit(found) => found,
        Flight::TooHigh => {
            burst_kind(world, pos, Some(EntityRef::Stored(id)), breeze);
            remove_entity(world, id, RemovalReason::Discarded);
            return;
        }
        Flight::Gone | Flight::Miss => return,
    };
    if !alive(world.as_dyn(), id) || !counts_as_hit(world.as_dyn(), &found) {
        return;
    }
    on_hit(world, players, id, &found, breeze);
}

/// `AbstractWindCharge.canHitEntity`'s own refusals: other wind charges and end crystals.
fn refuses(world: &dyn BlockWorld, target: EntityRef) -> bool {
    let EntityRef::Stored(id) = target else {
        return false;
    };
    match world.context_ref().entities.get(id).map(|e| &e.kind) {
        Some(EntityKind::Projectile(projectile)) => {
            matches!(projectile.kind, ProjectileKind::WindCharge(_))
        }
        _ => world
            .context_ref()
            .entities
            .get(id)
            .is_some_and(end_crystal::is_end_crystal),
    }
}

/// `onHit`: the entity or block reaction (each with its burst), then the discard.
fn on_hit(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    id: i32,
    hit: &MoveHit,
    breeze: bool,
) {
    match hit {
        MoveHit::Entity(entity) => {
            redirect_if_redirectable(world, &*players, id, entity.entity);
            // `damageSources().windCharge(this, owner)`: the causing entity is the
            // owner when it is living (a player or a mob), else none.
            let causing = owner(world.as_dyn(), &*players, id).and_then(|owner| match owner {
                player @ EntityRef::Player(_) => Some(player),
                stored @ EntityRef::Stored(record) => world
                    .context_ref()
                    .entities
                    .get(record)
                    .filter(|entity| matches!(entity.kind, EntityKind::Mob(_)))
                    .map(|_| stored),
            });
            let source = DamageSource {
                kind: "minecraft:wind_charge".to_owned(),
                direct: Some(EntityRef::Stored(id)),
                causing,
                position: None,
            };
            // `AbstractWindCharge.onHitEntity`: a living owner remembers the target
            // before the hurt.
            if let Some(EntityRef::Player(owner)) = causing {
                players.set_last_hurt_mob(world, owner, entity.entity);
            }
            let hurt = hurt_entity(world, players, id, entity.entity, source.clone(), DAMAGE);
            // `AbstractWindCharge.onHitEntity`: a hurt living victim runs the
            // post-attack effects, before the burst.
            let living_victim = match entity.entity {
                EntityRef::Player(_) => true,
                EntityRef::Stored(record) => matches!(
                    world.context_ref().entities.get(record).map(|e| &e.kind),
                    Some(EntityKind::Mob(_))
                ),
            };
            if hurt && living_victim {
                super::arrow::post_attack_effects(world, players, None, entity.entity, &source);
            }
            if let Some(charge) = world.context_ref().entities.get(id) {
                let pos = charge.base.pos;
                burst_kind(world, pos, Some(EntityRef::Stored(id)), breeze);
            }
        }
        MoveHit::Block(block) => {
            hit_block(world, &*players, id, block);
            let pos = block_burst_position(block.hit.location, block.hit.face);
            burst_kind(world, pos, Some(EntityRef::Stored(id)), breeze);
        }
    }
    // `AbstractWindCharge.onHit`'s `super.onHit` landing post, after the burst.
    super::hurting::land_event(world, id, hit);
    remove_entity(world, id, RemovalReason::Discarded);
}

/// Where a block hit bursts: the hit location plus 0.25 × the hit face's normal.
pub fn block_burst_position(location: Vec3, face: crate::world::Direction) -> Vec3 {
    add(location, scale(face_normal(face), BLOCK_HIT_OFFSET))
}

/// `WindCharge.explode(pos)`: the TRIGGER explosion at `pos` with `source` the charge (its
/// owner the indirect source, by its stored UUID); see the module documentation.
pub fn burst(world: &mut dyn BlockWorld, pos: Vec3, source: Option<EntityRef>) {
    explosion::explode(world, ExplosionParams::wind_charge(pos, source));
}

/// `BreezeWindCharge.explode(pos)`: the TRIGGER explosion of radius 3 with the abstract wind
/// charge's calculator and the breeze visuals.
pub fn breeze_burst(world: &mut dyn BlockWorld, pos: Vec3, source: Option<EntityRef>) {
    explosion::explode(world, ExplosionParams::breeze_wind_charge(pos, source));
}

/// The burst of a wind charge (`breeze`: a breeze's) at `pos`.
fn burst_kind(world: &mut dyn BlockWorld, pos: Vec3, source: Option<EntityRef>, breeze: bool) {
    if breeze {
        breeze_burst(world, pos, source);
    } else {
        burst(world, pos, source);
    }
}

#[cfg(test)]
mod tests;
