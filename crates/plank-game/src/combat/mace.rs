//! The mace (M10b design B43, B44; CB §1.12; X2 S11): the smash predicate and bonus (Density
//! included), the smash's `hurtEnemy` effects (the attacker's motion, the impulse context, the
//! sounds, level event 2013 and the area knockback) and Wind Burst's deferred burst.
//!
//! * [`can_smash`]: fall distance strictly above 1.5 and not gliding (1.5 itself only crits,
//!   X2 S11).
//! * [`attack_bonus`]: `4f` up to 3, `12 + 2(f − 3)` up to 8, `22 + (f − 8)` beyond, plus
//!   Density's `smash_damage_per_fallen_block` × f, added to the scaled base before the
//!   critical × 1.5 (the resolver, [`super::attack::attack`]); the source is
//!   `minecraft:mace_smash`.
//! * [`hurt_enemy`] (the resolver's [`AttackEffect::Smash`], resolved at apply time): the
//!   attacker's motion and impulse ([`AttackEffect::SmashAttacker`]), the smash sound (heavy
//!   strictly above 5 on a grounded victim, `smash_air` for an airborne one), level event 2013
//!   data 750 at the victim's on-position, then the area knockback of every living entity
//!   within 3.5 blocks of the victim its predicate accepts (not the attacker, the victim,
//!   spectators, allies, the victim's tamed animals, marker stands or creative fliers).
//! * Wind Burst (B44): its `explode` post-attack effect is queued on the attacker
//!   ([`super::attack::WeaponMemory::pending_explosions`]) and runs from the attacker's next
//!   living tick ([`explode_pending`]; X2 S11 saw it one tick later), centred on the attacker,
//!   radius 3.5, no damage, wind visuals. Following vanilla, the burst sets no impulse context
//!   (its explosion has no source entity), unlike design B29's "Wind Burst grace 10".
//!
//! Breach (`armor_effectiveness`) needs nothing here: the damage pipeline already adds it to
//! the armor's reduction fraction (`living::damage`).
//!
//! Not modelled: Paper's `EntityAttemptSmashAttackEvent` (no plugins).

use plank_data::shapes::Aabb;
use plank_items::{ItemId, ItemStack};
use plank_types::{BlockPos, Vec3};

use super::attack::{AttackEffect, Smash, sound_id};
use crate::entity::EntityRef;
use crate::living::damage::DamageSource;
use crate::living::{LivingCtx, LivingState};
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;
use crate::world::explosion;

/// The smash's damage type (Paper 26.3's key, X2 S11).
pub const SMASH_DAMAGE_TYPE: &str = "minecraft:mace_smash";
/// The smash needs a fall strictly above this.
pub const SMASH_MIN_FALL: f64 = 1.5;
/// The heavy smash sound and the doubled area knockback need a fall strictly above this.
pub const HEAVY_MIN_FALL: f64 = 5.0;
/// The area knockback's reach from the victim.
pub const AREA_RADIUS: f64 = 3.5;
/// The smash's level event (`level.levelEvent(2013, victim.getOnPos(), 750)`).
pub const SMASH_LEVEL_EVENT: i32 = 2013;
/// The smash's level event data.
pub const SMASH_LEVEL_EVENT_DATA: i32 = 750;
/// The area knockback's factor and lift (`0.7F`).
pub const AREA_FACTOR: f32 = 0.7;
/// The attacker's vertical motion after a smash (`0.01F`).
pub const ATTACKER_MOTION_Y: f32 = 0.01;
/// The impulse grace of a smash.
pub const SMASH_GRACE: i32 = crate::living::impulse::IMPACT_GRACE;

/// The smash sounds.
pub mod sounds {
    /// A grounded victim after a fall of at most 5.
    pub const GROUND: &str = "minecraft:item.mace.smash_ground";
    /// A grounded victim after a fall above 5.
    pub const GROUND_HEAVY: &str = "minecraft:item.mace.smash_ground_heavy";
    /// An airborne victim.
    pub const AIR: &str = "minecraft:item.mace.smash_air";
}

/// Whether `stack` is a mace (`MaceItem`: the item, not a component).
pub fn is_mace(stack: &ItemStack) -> bool {
    !stack.is_empty() && ItemId::from_name("minecraft:mace") == Some(stack.item())
}

/// `MaceItem.canSmashAttack`: fall distance strictly above 1.5 and not fall flying (B43).
pub fn can_smash(fall_distance: f64, fall_flying: bool) -> bool {
    fall_distance > SMASH_MIN_FALL && !fall_flying
}

/// `MaceItem.getAttackDamageBonus` for a smash after falling `fall_distance` (B43): `4f` up to
/// 3, `12 + 2(f − 3)` up to 8, `22 + (f − 8)` beyond, plus Density's per-block bonus × f, as a
/// float. The caller checks [`can_smash`] first.
#[allow(
    clippy::cast_possible_truncation,
    reason = "vanilla's (float) cast of the double bonus"
)]
pub fn attack_bonus(weapon: &ItemStack, fall_distance: f64) -> f32 {
    let f = fall_distance;
    let damage = if f <= 3.0 {
        4.0 * f
    } else if f <= 8.0 {
        12.0 + 2.0 * (f - 3.0)
    } else {
        22.0 + f - 8.0
    };
    (damage + f64::from(density_per_block(weapon)) * f) as f32
}

/// `EnchantmentHelper.modifyFallBasedDamage(weapon, 0)`: the `smash_damage_per_fallen_block`
/// effects of the weapon's enchantments (Density: 0.5 per level). No vanilla effect of the
/// component has requirements or draws, so the damage context holds only the smash source.
fn density_per_block(weapon: &ItemStack) -> f32 {
    let source = DamageSource {
        kind: SMASH_DAMAGE_TYPE.to_owned(),
        direct: None,
        causing: None,
        position: None,
    };
    let mut random = JavaRandom::new(0);
    crate::enchant::modify_damage_filtered(
        "smash_damage_per_fallen_block",
        weapon,
        None,
        &source,
        0.0,
        &mut random,
    )
}

/// The smash sound for a victim on the ground or not after `fall_distance` (B43).
pub fn smash_sound(target_on_ground: bool, fall_distance: f64) -> &'static str {
    if !target_on_ground {
        sounds::AIR
    } else if fall_distance > HEAVY_MIN_FALL {
        sounds::GROUND_HEAVY
    } else {
        sounds::GROUND
    }
}

/// `getKnockbackPower` before the knockback resistance: `(3.5 − distance) × 0.7f`, doubled
/// after a fall above 5.
pub fn area_power(distance: f64, fall_distance: f64) -> f64 {
    let doubling = if fall_distance > HEAVY_MIN_FALL {
        2.0
    } else {
        1.0
    };
    (AREA_RADIUS - distance) * f64::from(AREA_FACTOR) * doubling
}

/// The feet of an entity whose box is `bounding_box` (centred laterally, its bottom).
fn feet(bounding_box: &Aabb) -> Vec3 {
    Vec3::new(
        f64::midpoint(bounding_box[0], bounding_box[3]),
        bounding_box[1],
        f64::midpoint(bounding_box[2], bounding_box[5]),
    )
}

/// `getOnPos()` with no supporting block known: the block `0.2f` below the feet.
#[allow(
    clippy::cast_possible_truncation,
    reason = "saturating, like Java's `Mth.floor`"
)]
fn on_pos(pos: Vec3) -> BlockPos {
    BlockPos::new(
        pos.x.floor() as i32,
        (pos.y - f64::from(0.2_f32)).floor() as i32,
        pos.z.floor() as i32,
    )
}

/// Whether two boxes overlap (`AABB.intersects`: strict on every axis).
fn intersects(a: &Aabb, b: &Aabb) -> bool {
    a[0] < b[3] && a[3] > b[0] && a[1] < b[4] && a[4] > b[1] && a[2] < b[5] && a[5] > b[2]
}

/// `MaceItem.hurtEnemy` after a smash that hurt its target (B43), with the victim on the
/// ground or not: [`AttackEffect::SmashAttacker`], the smash sound at the attacker to
/// everyone, level event 2013 data 750 at the victim's on-position, then one
/// [`AttackEffect::AreaPush`] per living entity `knockbackPredicate` accepts in the victim's
/// box inflated by 3.5 (not the attacker or the victim, no spectator, ally or victim-tamed
/// animal, no marker armor stand, no creative flier, within 3.5 blocks of the victim), in
/// query order; players known only by their facts follow as in [`super::sweep::victims`].
pub fn hurt_enemy(
    world: &dyn BlockWorld,
    smash: &Smash,
    target_on_ground: bool,
) -> Vec<AttackEffect> {
    let mut out = vec![AttackEffect::SmashAttacker];
    // 26.4's `MaceItem` asks a silent attacker; 26.3's does not.
    let silent = world
        .players()
        .iter()
        .any(|facts| facts.entity_id == smash.attacker && facts.silent);
    if !crate::living::mutes_own_sound(silent)
        && let Some(sound) = sound_id(smash_sound(target_on_ground, smash.fall_distance))
    {
        out.push(AttackEffect::LevelSound {
            sound,
            except_attacker: false,
            volume: 1.0,
            pitch: 1.0,
        });
    }
    let center = feet(&smash.target_box);
    out.push(AttackEffect::LevelEvent {
        event: SMASH_LEVEL_EVENT,
        pos: on_pos(center),
        data: SMASH_LEVEL_EVENT_DATA,
    });
    out.extend(area_pushes(world, smash, center));
    out
}

/// The area pushes of [`hurt_enemy`]: every living entity of `knockbackPredicate` in the
/// victim's box inflated by 3.5, in query order (facts-only players follow, as in
/// [`super::sweep::victims`]).
fn area_pushes(world: &dyn BlockWorld, smash: &Smash, center: Vec3) -> Vec<AttackEffect> {
    let mut out = Vec::new();
    let b = smash.target_box;
    let area = [
        b[0] - AREA_RADIUS,
        b[1] - AREA_RADIUS,
        b[2] - AREA_RADIUS,
        b[3] + AREA_RADIUS,
        b[4] + AREA_RADIUS,
        b[5] + AREA_RADIUS,
    ];
    // `MaceItem.knockback`'s `getEntitiesOfClass(LivingEntity.class, …)` with its
    // `knockbackPredicate`: the victim's own UUID spares its tamed animals.
    let victim_uuid = match smash.target {
        EntityRef::Player(id) => world
            .players()
            .iter()
            .find(|p| p.entity_id == id)
            .map(|p| p.uuid),
        EntityRef::Stored(id) => world
            .context_ref()
            .entities
            .get(id)
            .map(|entity| entity.base.uuid),
    };
    let store = &world.context_ref().entities;
    let mut entries = store.query(&area, |_| true);
    for player in world.players() {
        let entry = crate::entity::index::IndexEntry::Player(player.entity_id);
        if !entries.contains(&entry)
            && !store.index().contains(entry)
            && intersects(&player.bounding_box, &area)
        {
            entries.push(entry);
        }
    }
    for entry in entries {
        let Some((entity, nearby_feet)) = nearby(world, smash, victim_uuid, entry) else {
            continue;
        };
        let direction = Vec3::new(
            nearby_feet.x - center.x,
            nearby_feet.y - center.y,
            nearby_feet.z - center.z,
        );
        let distance_sqr =
            direction.x * direction.x + direction.y * direction.y + direction.z * direction.z;
        if distance_sqr > AREA_RADIUS * AREA_RADIUS {
            continue;
        }
        let distance = distance_sqr.sqrt();
        // `Vec3.normalize`: zero below 1e-5f.
        let (dx, dz) = if distance < f64::from(1.0e-5_f32) {
            (0.0, 0.0)
        } else {
            (direction.x / distance, direction.z / distance)
        };
        out.push(AttackEffect::AreaPush {
            target: entity,
            dx,
            dz,
            power: area_power(distance, smash.fall_distance),
        });
    }
    out
}

/// `knockbackPredicate(attacker, victim)` of one query entry: the entity and its feet when
/// the push reaches it. The predicate has no alive test and the lookup holds every entity
/// not yet removed, dying ones included (`LivingEntity.isAlive` is health-gated, but the
/// lookup membership is not): a player known only by facts is tested by those facts alone
/// (spectator, creative flight, alliance), a stored entity by its record being unremoved
/// (`EntityBase::is_alive` is `Entity.isAlive`, removal only) and living.
fn nearby(
    world: &dyn BlockWorld,
    smash: &Smash,
    victim_uuid: Option<u128>,
    entry: crate::entity::index::IndexEntry,
) -> Option<(EntityRef, Vec3)> {
    use crate::entity::index::IndexEntry;
    match entry {
        IndexEntry::Player(id) => {
            if id == smash.attacker || EntityRef::Player(id) == smash.target {
                return None;
            }
            let player = world.players().iter().find(|p| p.entity_id == id)?;
            if player.spectator
                || player.creative_flying
                || super::sweep::is_allied_to(world, IndexEntry::Player(smash.attacker), entry)
            {
                return None;
            }
            Some((EntityRef::Player(id), player.feet))
        }
        IndexEntry::Entity(id) => {
            if EntityRef::Stored(id) == smash.target {
                return None;
            }
            let record = world.context_ref().entities.get(id)?;
            if !record.base.is_alive() {
                return None;
            }
            let is_stand = crate::entity::static_entity::armor_stand::is_armor_stand(record);
            let marker = match &record.kind {
                crate::entity::EntityKind::Static(stored) => {
                    crate::entity::static_entity::armor_stand::is_marker(&stored.raw)
                }
                _ => false,
            };
            if marker
                || !(matches!(record.kind, crate::entity::EntityKind::Mob(_)) || is_stand)
                || super::sweep::is_allied_to(world, IndexEntry::Player(smash.attacker), entry)
            {
                return None;
            }
            // `animal.isTame() && animal.isOwnedBy(livingAttacker)` with the victim as the
            // owner it tests.
            let tamed_by_victim = match &record.kind {
                crate::entity::EntityKind::Mob(mob) => {
                    crate::entity::ai::goal::tame::tame_data(mob).is_some_and(|tame| {
                        tame.tame && victim_uuid.is_some() && tame.owner == victim_uuid
                    })
                }
                _ => false,
            };
            if tamed_by_victim {
                return None;
            }
            Some((EntityRef::Stored(id), record.base.pos))
        }
    }
}

/// The push of an [`AttackEffect::AreaPush`] on an entity with `knockback_resistance`: `None`
/// when the power is not positive (`knockbackPower > 0`), else `(dx × p, 0.7f, dz × p)`.
pub fn area_push(dx: f64, dz: f64, power: f64, knockback_resistance: f64) -> Option<Vec3> {
    let power = power * (1.0 - knockback_resistance);
    (power > 0.0).then(|| Vec3::new(dx * power, f64::from(AREA_FACTOR), dz * power))
}

/// Queues Wind Burst's explosion (B44): it runs from the attacker's next living tick.
pub fn queue_explosion(state: &mut LivingState, params: explosion::ExplosionParams) {
    state.weapons.pending_explosions.push(params);
}

/// Runs the explosions queued on the entity behind `ctx` (Wind Burst, B44, B52), in order,
/// from its living tick.
pub fn explode_pending(state: &mut LivingState, ctx: &mut dyn LivingCtx) {
    for params in std::mem::take(&mut state.weapons.pending_explosions) {
        explosion::explode(ctx.world(), params);
    }
}

#[cfg(test)]
mod tests;
