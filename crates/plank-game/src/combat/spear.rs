//! Spears (M10b design B45–B47; CB §1.10; X2 S12, S13): the jab (`player_action` STAB), the
//! kinetic charge while the spear is in use, and Lunge.
//!
//! **Stubs (W1a):** [`stab`] yields nothing, [`use_start`] and [`kinetic_tick`] do nothing. SM
//! (W2) fills them; the application's STAB handler is `game/combat/stab.rs`.

use plank_items::ItemStack;
use plank_types::Vec3;

use super::attack::{AttackEffect, AttackerSnapshot};
use crate::living::{LivingCtx, LivingState};
use crate::world::BlockWorld;

/// What the jab reads about the attacking player beyond the melee snapshot (B45).
#[derive(Debug, Clone, PartialEq)]
pub struct StabAttacker {
    /// The melee snapshot (weapon, damage, knockback, position, ...).
    pub attacker: AttackerSnapshot,
    /// The eye position.
    pub eyes: Vec3,
    /// The look vector.
    pub look: Vec3,
    /// The known movement (the ray's extension along the look).
    pub known_movement: Vec3,
    /// A creative player (`attack_range`'s creative reach).
    pub creative: bool,
}

/// The jab (`player_action` STAB after the handler's checks, B45): the ray from `eye + look ×
/// min` to `eye + look × (max + …)` stopped by the first collider block, every hittable entity
/// on it ([`crate::entity::projectile::hit::entities_along`], margin 0.125) hurt through
/// `stab_attack`, then Lunge (B47); the ordered effects for the application.
///
/// Stub (W1a): nothing; SM fills it.
pub fn stab(world: &dyn BlockWorld, attacker: &StabAttacker) -> Vec<AttackEffect> {
    let _ = (world, attacker);
    Vec::new()
}

/// The use start of a `kinetic_weapon` (B46, `KineticWeapon.makeSound`): `item.spear.use` to
/// the others ([`crate::living::LivingEvent::OthersSound`]).
///
/// Stub (W1a): nothing; SM fills it.
pub fn use_start(ctx: &mut dyn LivingCtx, stack: &ItemStack) {
    let _ = (ctx, stack);
}

/// One use tick of a `kinetic_weapon` (B46, `KineticWeapon.damageEntities`): after
/// `delay_ticks`, the targets on the ray hit by the charge (relative speed, the component's
/// conditions, the contact cooldown), entity event 2 on the attacker and 1 durability per
/// hitting tick. `remaining` is the use's remaining ticks.
///
/// Stub (W1a): nothing; SM fills it.
pub fn kinetic_tick(
    state: &mut LivingState,
    ctx: &mut dyn LivingCtx,
    stack: &ItemStack,
    remaining: i32,
) {
    let _ = (state, ctx, stack, remaining);
}
