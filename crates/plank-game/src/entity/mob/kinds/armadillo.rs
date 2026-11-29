//! `minecraft:armadillo` (M11a design §5 CC, A8.4, M3.6): the brain mob reference: brain spec, scare sensor, rolling up and out, scutes, brushing.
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
use crate::entity::ai::AiCx;
use crate::entity::ai::LivingFacts;
use crate::entity::ai::MobAi;
use crate::entity::ai::brain::Brain;
use crate::entity::ai::brain::memory::{Memories, MemoryId, MemoryStatus};
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::InteractionResult;
use crate::living::damage::{DamageSource, HurtOutcome};
use plank_items::ItemId;

/// `registerGoals` (or the brain) of a fresh mob of type `type_id`.
pub fn register_goals(ai: &mut MobAi, type_id: i32) {}

/// `customServerAiStep`: the brain tick, the activity update and the scute timer.
pub fn custom_server_ai_step(cx: &mut AiCx<'_, '_>, brain: Option<&mut Brain>) {}

/// The species part of `actuallyHurt` after a hurt.
pub fn on_hurt(cx: &mut MobCtx<'_>, source: &DamageSource, outcome: &HurtOutcome) {}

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

/// `getMaxHeadYRot`: 0 while scared, else 32.
pub fn max_head_yaw(mob: &Mob) -> f32 {
    32.0
}

/// The scare sensor's predicate (`MobSensorKind::ArmadilloScareDetected`): whether `entity`
/// scares the armadillo in `cx`.
pub fn is_scary(cx: &mut MobCtx<'_>, entity: &LivingFacts) -> bool {
    false
}

/// `ArmadilloAi.ArmadilloBallUp`: rolls up while danger is detected.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ArmadilloBallUp {}

impl ArmadilloBallUp {
    /// The behavior's memory requirements.
    pub fn entry_condition(&self) -> &'static [(MemoryId, MemoryStatus)] {
        &[]
    }

    /// `checkExtraStartConditions`.
    pub fn check_extra_start_conditions(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
    ) -> bool {
        false
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {}

    /// `canStillUse`.
    pub fn can_still_use(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
        time: i64,
    ) -> bool {
        false
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {}

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {}
}

/// The rolling-out one-shot (`ArmadilloAi`'s `ARMADILLO_ROLLING_OUT`): whether it ran.
pub fn rolling_out_trigger(cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) -> bool {
    false
}
