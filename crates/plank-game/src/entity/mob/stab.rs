//! A mob's charge with a kinetic weapon (`KineticWeapon.damageEntities` for a mob user and
//! `LivingEntity.stabAttack`): the targets, conditions and damage are the one pipeline
//! players use ([`crate::combat::spear::kinetic_hits`]); this module reads the mob and applies
//! the stabs from its tick.
//!
//! The ray follows the head from the eyes, with both reaches times the weapon's `mob_factor`;
//! the speeds are projected on the body's look, the mob's being its root vehicle's when it
//! rides. Each stab hurts, pushes (0.4, then the weapon's knockback, along the mob's yaw, the
//! mob slowing to 0.6 each time), dismounts, runs the post-attack effects and remembers the
//! target; entity event 2 follows when any target was affected. A mob plays no attack sound
//! with a spear and its weapon does not wear.

use plank_types::Vec3;

use super::{MobCtx, attack, push};
use crate::attribute::definitions::names;
use crate::combat::attack::{AttackEffect, AttackerSnapshot, StabHit};
use crate::combat::spear::{self, KineticAttacker, STAB_KNOCKBACK, StabAttacker, Wielder};
use crate::entity::players::PlayerPort;
use crate::entity::static_entity::armor_stand;
use crate::entity::{EntityKind, EntityRef, mount, riding};
use crate::interaction::clip::view_vector;
use crate::world::BlockWorld;

/// `entity_interaction_range` for a mob without the attribute.
const DEFAULT_INTERACTION_RANGE: f64 = 3.0;

/// Runs the charge the mob `id`'s use tick marked due this tick, if any.
pub(crate) fn kinetic_charge(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, id: i32) {
    let Some(EntityKind::Mob(mob)) = world.context().entities.get_mut(id).map(|e| &mut e.kind)
    else {
        return;
    };
    let Some(ticks_used) = mob.living.weapons.kinetic_due.take() else {
        return;
    };
    if !mob.living.use_state.is_using() {
        return;
    }
    let mut cx = MobCtx { world, players, id };
    let mut memory = std::mem::take(&mut cx.mob_mut().living.weapons.kinetic);
    let attacker = kinetic_attacker(&cx);
    let now = cx.game_time();
    let effects = {
        let world = cx.world.as_dyn();
        let speed = |target: EntityRef| spear::target_speed(world, target);
        spear::kinetic_hits(world, &attacker, &mut memory, ticks_used, now, &speed)
    };
    cx.mob_mut().living.weapons.kinetic = memory;
    let mut affected = false;
    for effect in effects {
        match effect {
            AttackEffect::StabHit(hit) => affected |= stab(&mut cx, &hit),
            AttackEffect::KineticHitEvent if affected => {
                cx.entity_event(spear::KINETIC_HIT_EVENT);
            }
            _ => {}
        }
        if cx.entity().is_none() {
            return;
        }
    }
}

/// What the charge reads of the mob in `cx`.
fn kinetic_attacker(cx: &MobCtx<'_>) -> KineticAttacker {
    let mob = cx.mob();
    let base = cx.base();
    let using = &mob.living.use_state;
    let world = cx.world.as_dyn();
    let root = push::root_vehicle(world, cx.id);
    let attributes = &mob.living.attributes;
    let interaction_range = match attributes.value(names::ENTITY_INTERACTION_RANGE) {
        range if range > 0.0 => range,
        _ => DEFAULT_INTERACTION_RANGE,
    };
    #[allow(
        clippy::cast_possible_truncation,
        reason = "vanilla reads the attribute as a float"
    )]
    let base_attack_damage = f64::from(attributes.base(names::ATTACK_DAMAGE) as f32);
    let snapshot = AttackerSnapshot {
        id: cx.id,
        pos: base.pos,
        yaw: base.yaw,
        weapon: using.item.clone(),
        attack_damage: attributes.value(names::ATTACK_DAMAGE),
        attack_knockback: attributes.value(names::ATTACK_KNOCKBACK),
        strength: 1.0,
        fall_distance: base.fall_distance,
        on_ground: base.on_ground,
        on_climbable: false,
        in_water: base.physics.in_water,
        blind: false,
        passenger: base.vehicle.is_some(),
        sprinting: false,
        known_lateral_speed_sqr: 0.0,
        movement_speed: attributes.value(names::MOVEMENT_SPEED),
        fall_flying: false,
        main_hand: None,
    };
    KineticAttacker {
        stab: StabAttacker {
            attacker: snapshot,
            stack: using.item.clone(),
            eyes: cx.eye_pos(),
            look: view_vector(base.pitch, mob.mob.body.head_yaw),
            known_movement: riding::known_movement(world, cx.id),
            known_speed: riding::known_speed(world, root),
            creative: false,
            pitch: base.pitch,
            interaction_range,
            using_main_hand: true,
            food_level: 0,
            wielder: Wielder::Mob,
        },
        slot: using.slot(),
        base_attack_damage,
        heading: view_vector(base.pitch, base.yaw),
        use_key: i64::from(using.starts),
    }
}

/// `LivingEntity.stabAttack` of the mob on one target; whether the target was affected.
fn stab(cx: &mut MobCtx<'_>, hit: &StabHit) -> bool {
    let weapon = cx.mob().living.use_state.item.clone();
    let living = is_living(cx.world.as_dyn(), hit.target);
    let hurt = hit
        .damage
        .is_some_and(|amount| cx.hurt(hit.target, &hit.source, amount).hurt);
    if cx.entity().is_none() {
        return hurt;
    }
    let knocked = hit.knockback.is_some();
    if let Some(extra) = hit.knockback
        && living
    {
        let (x, z) = hit.direction;
        for strength in [f64::from(STAB_KNOCKBACK), extra] {
            if strength > 0.0 {
                attack::knock_back(cx, hit.target, strength, x, z);
                let motion = cx.base().motion;
                cx.base_mut().motion = Vec3::new(motion.x * 0.6, motion.y, motion.z * 0.6);
            }
        }
    }
    let dismounted = hit.dismount && dismount(cx, hit.target);
    if hurt {
        attack::post_attack(cx, hit.target, &weapon, &hit.source);
    }
    let affected = hurt || knocked || dismounted;
    if affected && cx.entity().is_some() {
        let stamp = i64::from(cx.base().tick_count);
        cx.mob_mut()
            .living
            .set_last_hurt_mob(living.then_some(hit.target), stamp);
    }
    affected
}

/// Whether `target` is living: a player, a mob or an armor stand (`causeExtraKnockback`
/// pushes the living only).
fn is_living(world: &dyn BlockWorld, target: EntityRef) -> bool {
    match target {
        EntityRef::Player(_) => true,
        EntityRef::Stored(id) => world.context_ref().entities.get(id).is_some_and(|entity| {
            matches!(entity.kind, EntityKind::Mob(_)) || armor_stand::is_armor_stand(entity)
        }),
    }
}

/// `target.stopRiding()` when the stab may dismount it; whether it was a passenger to
/// dismount.
fn dismount(cx: &mut MobCtx<'_>, target: EntityRef) -> bool {
    if !spear::can_be_dismounted(cx.world.as_dyn(), target) {
        return false;
    }
    match target {
        EntityRef::Player(id) => {
            mount::dismount_player(&mut *cx.world, &mut *cx.players, id);
        }
        EntityRef::Stored(id) => {
            mount::dismount(&mut *cx.world, id);
        }
    }
    true
}

#[cfg(test)]
mod tests;
