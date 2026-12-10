//! TNT minecart (M11d MH): the fuse it carries, priming, the speed-scaled explosion and the
//! activator rail.
//!
//! The fuse is the saved `fuse` key (default -1, 80 ticks once primed) and `TNTFuse` on the
//! wire. A primed cart counts down and explodes at zero; a cart that hits a block fast
//! enough (horizontal speed squared at least 0.01) explodes at once. The explosion power is
//! `explosion_power + explosion_speed_factor × random × 1.5 × min(sqrt(speed²), 5)` with the
//! defaults 4 and 1, through the shared explosion code with the cart as the source.
//!
//! The activator rail primes a TNT cart; the fire, arrow and destroy paths are MH's
//! remaining slice (they need the damage source at the cart's hurt hooks).

use plank_types::Vec3;

use crate::entity::events::EntityEvent;
use crate::entity::{EntityKind, RemovalReason, remove_entity};
use crate::world::BlockWorld;
use crate::world::explosion::{self, ExplosionParams};

/// `DATA_ID_FUSE`'s default: not primed.
pub const DEFAULT_FUSE: i32 = -1;
/// `primeFuse`: the fuse of a primed cart.
pub const PRIME_TICKS: i32 = 80;
/// `DEFAULT_EXPLOSION_POWER_BASE`.
pub const DEFAULT_POWER_BASE: f32 = 4.0;
/// `DEFAULT_EXPLOSION_SPEED_FACTOR`.
pub const DEFAULT_SPEED_FACTOR: f32 = 1.0;

/// The cart's stored compound.
fn raw(world: &dyn BlockWorld, id: i32) -> Option<&plank_nbt::Compound> {
    match &world.context_ref().entities.get(id)?.kind {
        EntityKind::Vehicle(vehicle) => Some(&vehicle.raw),
        _ => None,
    }
}

fn raw_mut(world: &mut dyn BlockWorld, id: i32) -> Option<&mut plank_nbt::Compound> {
    match &mut world.context().entities.get_mut(id)?.kind {
        EntityKind::Vehicle(vehicle) => Some(&mut vehicle.raw),
        _ => None,
    }
}

/// `fuse`: the countdown, `-1` when not primed.
pub fn fuse(world: &dyn BlockWorld, id: i32) -> i32 {
    raw(world, id)
        .and_then(|raw| raw.int("fuse"))
        .unwrap_or(DEFAULT_FUSE)
}

fn set_fuse(world: &mut dyn BlockWorld, id: i32, fuse: i32) {
    if let Some(raw) = raw_mut(world, id) {
        raw.insert("fuse", plank_nbt::Tag::Int(fuse));
    }
    if let Some(entity) = world.context().entities.get_mut(id) {
        entity.base.needs_sync = true;
    }
}

/// `isPrimed`: a fuse is running.
pub fn is_primed(world: &dyn BlockWorld, id: i32) -> bool {
    fuse(world, id) > -1
}

/// `primeFuse(source)`: 80 ticks (unless TNT is off), the prime event and sound.
pub fn prime(world: &mut dyn BlockWorld, id: i32) {
    if !world.context_ref().rules.tnt_explodes {
        return;
    }
    set_fuse(world, id, PRIME_TICKS);
    let pos = world
        .context_ref()
        .entities
        .get(id)
        .map_or(Vec3::ZERO, |e| e.base.pos);
    world
        .context()
        .events
        .entities
        .push(EntityEvent::EntityEvent { id, event: 70 });
    if let Some(sound) = crate::blocks::sign::sound_id("minecraft:entity.tnt.primed") {
        world.context().events.entities.push(EntityEvent::Sound {
            sound,
            source: crate::world::events::SoundSource::Blocks,
            pos,
            volume: 1.0,
            pitch: 1.0,
            except: None,
        });
    }
}

/// `MinecartTNT.tick` after the shared cart tick: the fuse counts down (exploding at zero),
/// and a fast cart that hit a block explodes.
pub fn tick(world: &mut dyn BlockWorld, id: i32) {
    let fuse = fuse(world, id);
    if fuse > 0 {
        set_fuse(world, id, fuse - 1);
    } else if fuse == 0 {
        let speed_sqr = horizontal_distance_sqr(motion(world, id));
        explode(world, id, speed_sqr);
        return;
    }
    if horizontal_collision(world, id) {
        let speed_sqr = horizontal_distance_sqr(motion(world, id));
        if speed_sqr >= f64::from(0.01_f32) {
            explode(world, id, speed_sqr);
        }
    }
}

/// `MinecartTNT.explode(source, speedSqr)`: the explosion (when TNT is on) and the cart's
/// removal; a primed cart is discarded when TNT is off.
#[allow(
    clippy::cast_possible_truncation,
    reason = "vanilla passes the power as a float to explode"
)]
pub fn explode(world: &mut dyn BlockWorld, id: i32, speed_sqr: f64) {
    if !world.context_ref().rules.tnt_explodes {
        if is_primed(world, id) {
            remove_entity(world, id, RemovalReason::Discarded);
        }
        return;
    }
    let Some(entity) = world.context_ref().entities.get(id) else {
        return;
    };
    let feet = entity.base.pos;
    let power_base = f64::from(
        raw(world, id)
            .and_then(|raw| raw.float("explosion_power"))
            .unwrap_or(DEFAULT_POWER_BASE)
            .clamp(0.0, 128.0),
    );
    let speed_factor = f64::from(
        raw(world, id)
            .and_then(|raw| raw.float("explosion_speed_factor"))
            .unwrap_or(DEFAULT_SPEED_FACTOR)
            .clamp(0.0, 128.0),
    );
    let speed = speed_sqr.sqrt().min(5.0);
    let draw = world.context().entity_random.next_double();
    let radius = power_base + speed_factor * draw * 1.5 * speed;
    let interaction = explosion::tnt_interaction(&world.context_ref().rules);
    let mut params = ExplosionParams {
        center: feet,
        radius: radius as f32,
        fire: false,
        interaction,
        source: Some(crate::entity::EntityRef::Stored(id)),
        damage_source: None,
        damage: crate::world::explosion::ExplosionDamage::DEFAULT,
        particles: crate::world::explosion::ExplosionVisuals::DEFAULT,
        sets_impulse: false,
    };
    params.damage_source = Some(explosion::damage_source(world.as_dyn(), &params));
    explosion::explode(world, params);
    remove_entity(world, id, RemovalReason::Discarded);
}

/// `MinecartTNT.activateMinecart`: a powered activator primes an unprimed cart.
pub fn activate(world: &mut dyn BlockWorld, id: i32, powered: bool) {
    if powered && !is_primed(world, id) {
        prime(world, id);
    }
}

/// The cart's motion.
fn motion(world: &dyn BlockWorld, id: i32) -> Vec3 {
    world
        .context_ref()
        .entities
        .get(id)
        .map_or(Vec3::ZERO, |e| e.base.motion)
}

/// `horizontalCollision` of the cart.
fn horizontal_collision(world: &dyn BlockWorld, id: i32) -> bool {
    world
        .context_ref()
        .entities
        .get(id)
        .is_some_and(|e| e.base.horizontal_collision)
}

fn horizontal_distance_sqr(v: Vec3) -> f64 {
    v.x * v.x + v.z * v.z
}

#[cfg(test)]
mod tests;
