//! `minecraft:chicken` (M11a design §5 CC, A8.3): goals, the flapping fall, egg laying and the variants.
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
    reason = "SK stub: CC fills the bodies and drops this allow"
)]

use super::super::Mob;
use super::super::MobCtx;
use super::super::sounds::MobSoundSet;
use crate::entity::ai::MobAi;
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::InteractionResult;
use plank_items::ItemId;

/// `registerGoals` (or the brain) of a fresh mob of type `type_id`.
pub fn register_goals(ai: &mut MobAi, type_id: i32) {}

/// The species part of `aiStep`.
pub fn ai_step(cx: &mut MobCtx<'_>) {}

/// `mobInteract`'s species part; `Pass` hands over to the breeding core.
pub fn interact(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    InteractionResult::Pass
}

/// The mob's sound events.
pub fn sounds(mob: &Mob, type_id: i32) -> MobSoundSet {
    MobSoundSet::default()
}

/// `isFood`.
pub fn is_food(item: ItemId) -> bool {
    false
}

/// `getBaseExperienceReward`.
pub fn experience_reward(cx: &mut MobCtx<'_>) -> i32 {
    0
}
