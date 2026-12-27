//! TNT minecart (M11d MH): the fuse it carries, priming, the speed-scaled explosion and the
//! activator rail.
//!
//! The fuse is the saved `fuse` key (default -1, 80 ticks once primed) and `TNTFuse` on the
//! wire. A primed cart counts down and explodes at zero; a cart that hits a block fast
//! enough (horizontal speed squared at least 0.01) explodes at once. The explosion power is
//! `explosion_power + explosion_speed_factor × random × 1.5 × min(sqrt(speed²), 5)` with the
//! defaults 4 and 1, through the shared explosion code with the cart as the source.
//!
//! A primed cart's explosion spares rails and the blocks under them
//! ([`ExplosionDamage::PRIMED_TNT_CART`](crate::world::explosion::ExplosionDamage)).
//!
//! The activator rail primes a TNT cart; the fire, arrow and destroy paths are MH's
//! remaining slice (they need the damage source at the cart's hurt hooks).

use plank_types::Vec3;

use crate::entity::events::EntityEvent;
use crate::entity::{EntityKind, RemovalReason, remove_entity};
use crate::living::damage::DamageSource;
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

/// `primeFuse(source)`: 80 ticks (unless TNT is off), the ignition source kept, the prime
/// event and sound.
pub fn prime(world: &mut dyn BlockWorld, id: i32) {
    prime_with(world, id, None);
}

/// [`prime`] with the source that ignited the cart (`MinecartTNT.primeFuse`): the first
/// one wins, like vanilla's `ignitionSource` field, and what is kept is the blast's own
/// source (`cart_blast`) with the hit's cause.
pub fn prime_with(world: &mut dyn BlockWorld, id: i32, source: Option<&DamageSource>) {
    if !world.context_ref().rules.tnt_explodes {
        return;
    }
    if let Some(source) = source
        && let Some(data) = minecart_data_mut(world, id)
        && data.ignition_source.is_none()
    {
        data.ignition_source = Some(cart_blast(id, source.causing));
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

/// `MinecartTNT.hurtServer`'s first part: a flaming arrow as the direct entity explodes the
/// cart at once with the arrow's speed. Runs before the shared hurt.
pub fn on_hurt(world: &mut dyn BlockWorld, id: i32, source: &DamageSource) {
    if !matches!(
        kind(world, id),
        Some(crate::entity::vehicle::MinecartKind::Tnt)
    ) {
        return;
    }
    let Some(arrow) = flaming_arrow(world.as_dyn(), source) else {
        return;
    };
    let speed_sqr = arrow;
    explode_with(world, id, Some(&cart_blast(id, source.causing)), speed_sqr);
}

/// `damageSources().explosion(cart, causing)`: the cart direct, `player_explosion` when
/// someone caused it.
fn cart_blast(id: i32, causing: Option<crate::entity::EntityRef>) -> DamageSource {
    let kind = if causing.is_some() {
        "minecraft:player_explosion"
    } else {
        "minecraft:explosion"
    };
    DamageSource {
        direct: Some(crate::entity::EntityRef::Stored(id)),
        causing,
        ..DamageSource::of(kind)
    }
}

/// The speed squared of a flaming arrow behind `source`, if the direct entity is one.
fn flaming_arrow(world: &dyn BlockWorld, source: &DamageSource) -> Option<f64> {
    let crate::entity::EntityRef::Stored(direct) = source.direct? else {
        return None;
    };
    let entity = world.context_ref().entities.get(direct)?;
    if entity.base.remaining_fire_ticks <= 0 {
        return None;
    }
    let EntityKind::Projectile(projectile) = &entity.kind else {
        return None;
    };
    if !matches!(
        projectile.kind,
        crate::entity::projectile::ProjectileKind::Arrow(_)
            | crate::entity::projectile::ProjectileKind::SpectralArrow(_)
            | crate::entity::projectile::ProjectileKind::Trident(_)
    ) {
        return None;
    }
    let motion = entity.base.motion;
    Some(motion.x * motion.x + motion.y * motion.y + motion.z * motion.z)
}

/// `MinecartTNT.tick` after the shared cart tick: the fuse counts down (exploding at zero),
/// and a fast cart that hit a block explodes.
pub fn tick(world: &mut dyn BlockWorld, id: i32) {
    match fuse(world, id) {
        remaining if remaining > 0 => set_fuse(world, id, remaining - 1),
        0 => {
            let flat_speed_sqr = horizontal_distance_sqr(motion(world, id));
            let priming = ignition(world.as_dyn(), id);
            explode_with(world, id, priming.as_ref(), flat_speed_sqr);
            return;
        }
        _ => {}
    }
    // A cart that ran into a block at speed explodes: the horizontal collision is read
    // first, then the squared horizontal speed is compared with the threshold.
    if horizontal_collision(world, id) {
        let flat_speed_sqr = horizontal_distance_sqr(motion(world, id));
        if flat_speed_sqr >= f64::from(0.01_f32) {
            let priming = ignition(world.as_dyn(), id);
            explode_with(world, id, priming.as_ref(), flat_speed_sqr);
        }
    }
}

/// The source that primed the cart, when one did.
fn ignition(world: &dyn BlockWorld, id: i32) -> Option<DamageSource> {
    match &world.context_ref().entities.get(id)?.kind {
        EntityKind::Vehicle(vehicle) => vehicle.minecart()?.ignition_source.clone(),
        _ => None,
    }
}

/// `MinecartTNT.explode(source, speedSqr)`: the explosion (when TNT is on) and the cart's
/// removal; a primed cart is discarded when TNT is off.
pub fn explode(world: &mut dyn BlockWorld, id: i32, speed_sqr: f64) {
    explode_with(world, id, None, speed_sqr);
}

/// [`explode`] with the source that ignited the cart (the explosion's damage source when
/// known).
#[allow(
    clippy::cast_possible_truncation,
    reason = "vanilla passes the power as a float to explode"
)]
pub fn explode_with(
    world: &mut dyn BlockWorld,
    id: i32,
    ignition: Option<&DamageSource>,
    speed_sqr: f64,
) {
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
        // The cart's own rule asks whether it is primed: a fall, a hit at speed or a burning
        // arrow can explode one that is not, and that breaks rails like any blast.
        damage: if is_primed(world, id) {
            crate::world::explosion::ExplosionDamage::PRIMED_TNT_CART
        } else {
            crate::world::explosion::ExplosionDamage::DEFAULT
        },
        particles: crate::world::explosion::ExplosionVisuals::DEFAULT,
        sets_impulse: false,
        indirect_source: None,
    };
    params.damage_source = ignition.cloned();
    params.damage_source = Some(explosion::damage_source(world.as_dyn(), &params));
    explosion::explode(world, params);
    remove_entity(world, id, RemovalReason::Discarded);
}

/// `MinecartTNT.destroy(level, source)`: with a non-igniting source and almost no speed the
/// cart is destroyed normally; otherwise a fuse is lit from the entity random (when none is
/// running yet).
pub fn destroy(world: &mut dyn BlockWorld, id: i32, source: &DamageSource) {
    let speed_sqr = horizontal_distance_sqr(motion(world, id));
    if !ignites(world.as_dyn(), source) && speed_sqr < f64::from(0.01_f32) {
        crate::entity::vehicle::tick::destroy(world, id);
        return;
    }
    if fuse(world, id) < 0 {
        prime_with(world, id, Some(source));
        let fuse =
            world.context().entity_random.next_int(20) + world.context().entity_random.next_int(20);
        set_fuse(world, id, fuse);
    }
}

/// `MinecartTNT.damageSourceIgnitesTnt`: a flaming projectile as the direct entity, or a
/// fire- or explosion-tagged source.
pub fn ignites(world: &dyn BlockWorld, source: &DamageSource) -> bool {
    if flaming_projectile(world, source).is_some() {
        return true;
    }
    source.is_tagged("minecraft:is_fire") || source.is_tagged("minecraft:is_explosion")
}

/// The speed squared of a flaming projectile behind `source`, if the direct entity is one.
fn flaming_projectile(world: &dyn BlockWorld, source: &DamageSource) -> Option<f64> {
    let crate::entity::EntityRef::Stored(direct) = source.direct? else {
        return None;
    };
    let entity = world.context_ref().entities.get(direct)?;
    if entity.base.remaining_fire_ticks <= 0 || !matches!(entity.kind, EntityKind::Projectile(_)) {
        return None;
    }
    let motion = entity.base.motion;
    Some(motion.x * motion.x + motion.y * motion.y + motion.z * motion.z)
}

/// The minecart data, mutably.
fn minecart_data_mut(
    world: &mut dyn BlockWorld,
    id: i32,
) -> Option<&mut crate::entity::vehicle::MinecartData> {
    match &mut world.context().entities.get_mut(id)?.kind {
        EntityKind::Vehicle(vehicle) => match &mut vehicle.data {
            crate::entity::vehicle::VehicleData::Minecart(data) => Some(data),
            crate::entity::vehicle::VehicleData::Boat(_) => None,
        },
        _ => None,
    }
}

/// The cart's kind.
fn kind(world: &dyn BlockWorld, id: i32) -> Option<crate::entity::vehicle::MinecartKind> {
    match &world.context_ref().entities.get(id)?.kind {
        EntityKind::Vehicle(vehicle) => match vehicle.kind {
            crate::entity::vehicle::VehicleKind::Minecart(kind) => Some(kind),
            crate::entity::vehicle::VehicleKind::Boat { .. } => None,
        },
        _ => None,
    }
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
