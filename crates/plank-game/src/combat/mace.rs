//! The mace (M10b design B43, B44; CB §1.12; X2 S11): the smash predicate and bonus (Density
//! included), the smash's `hurt_enemy` effects (the attacker's motion, the impulse context, the
//! sounds, level event 2013 and the area knockback) and Wind Burst.
//!
//! **Stubs (W1a):** [`can_smash`] is false, [`attack_bonus`] 0 and [`hurt_enemy`] yields
//! nothing. SM (W2) fills them (and calls them from [`super::attack`]).

use plank_items::ItemStack;

use super::attack::{AttackEffect, AttackerSnapshot, TargetSnapshot};
use crate::world::BlockWorld;

/// `MaceItem.canSmashAttack`: fall distance strictly above 1.5 and not fall flying (B43).
///
/// Stub (W1a): `false`; SM fills it.
pub fn can_smash(fall_distance: f64, fall_flying: bool) -> bool {
    let _ = (fall_distance, fall_flying);
    false
}

/// `MaceItem.getAttackDamageBonus` for a smash after falling `fall_distance` (B43): `4f` up to
/// 3, `12 + 2(f − 3)` up to 8, `22 + (f − 8)` beyond, plus Density's per-block bonus × f.
///
/// Stub (W1a): 0; SM fills it.
pub fn attack_bonus(weapon: &ItemStack, fall_distance: f64) -> f32 {
    let _ = (weapon, fall_distance);
    0.0
}

/// `MaceItem.hurtEnemy` after a smash that hurt `target` (B43): the attacker's vertical motion
/// 0.01 sent at once, the impulse context, the smash sound by the victim's ground state and the
/// fall, level event 2013 data 750, the area knockback; `target_on_ground` is the victim's.
///
/// Stub (W1a): nothing; SM fills it.
pub fn hurt_enemy(
    world: &dyn BlockWorld,
    attacker: &AttackerSnapshot,
    target: &TargetSnapshot,
    target_on_ground: bool,
) -> Vec<AttackEffect> {
    let _ = (world, attacker, target, target_on_ground);
    Vec::new()
}
