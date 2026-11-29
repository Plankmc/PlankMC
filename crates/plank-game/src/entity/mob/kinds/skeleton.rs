//! `minecraft:skeleton` (M11a design §5 ZS, A8.2): goals, `reassessWeaponGoal`, the stray tracker and the bow shot.
#![allow(
    dead_code,
    unused_imports,
    unused_variables,
    clippy::unused_self,
    clippy::needless_pass_by_value,
    clippy::trivially_copy_pass_by_ref,
    clippy::unnecessary_wraps,
    clippy::too_many_arguments,
    clippy::return_self_not_must_use,
    reason = "SK stub: ZS fills the bodies and drops this allow"
)]

use super::super::Mob;
use super::super::MobCtx;
use super::super::sounds::MobSoundSet;
use crate::entity::EntityRef;
use crate::entity::ai::AiCx;
use crate::entity::ai::MobAi;
use plank_items::components::equippable::EquipmentSlot;

/// `registerGoals` (or the brain) of a fresh mob of type `type_id`.
pub fn register_goals(ai: &mut MobAi, type_id: i32) {}

/// The species part of `aiStep`.
pub fn ai_step(cx: &mut MobCtx<'_>) {}

/// `setItemSlot`'s species part (`reassessWeaponGoal`).
pub fn on_equip(ai: Option<&mut MobAi>, cx: &mut MobCtx<'_>, slot: EquipmentSlot) {}

/// The mob's sound events.
pub fn sounds(mob: &Mob, type_id: i32) -> MobSoundSet {
    MobSoundSet::default()
}

/// `getBaseExperienceReward`.
pub fn experience_reward(cx: &mut MobCtx<'_>) -> i32 {
    0
}

/// `performRangedAttack(target, power)`: the bow shot (`getMobArrow`, the inaccuracy by
/// difficulty, `entity.shoot_bow` then `projectile.launch`).
pub fn perform_ranged_attack(cx: &mut AiCx<'_, '_>, target: EntityRef, power: f32) {}
