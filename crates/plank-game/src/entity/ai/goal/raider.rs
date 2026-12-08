//! The witch's target goals (M11b WPS): `NearestHealableRaiderTargetGoal` and
//! `NearestAttackableWitchTargetGoal`. Their state lives in the witch's record
//! ([`crate::entity::mob::species::WitchData`]), because the witch's `aiStep` sets it while the
//! AI is detached.
//!
//! Raids are not simulated, so the healing goal never finds a target; it still draws what
//! vanilla draws: with its cooldown at or below 0 (always, without a raid, as `aiStep` counts
//! it down from 0), every `canUse` draws `E.nextBoolean()` before the raid check fails.

use super::target::{NearestAttackableTargetGoal, TargetBase};
use super::{Flags, TARGET};
use crate::entity::ai::AiCx;
use crate::entity::mob::species::{Species, WitchData};

/// The witch fields of the mob in `cx`, `None` for another mob.
fn witch(cx: &AiCx<'_, '_>) -> Option<WitchData> {
    match &cx.mob.mob().species {
        Species::Witch(data) => Some(*data),
        _ => None,
    }
}

/// `NearestHealableRaiderTargetGoal(witch, Raider.class, true, ...)`: see the module
/// documentation.
#[derive(Debug, Clone, PartialEq)]
pub struct NearestHealableRaiderTargetGoal {
    /// The shared target rules (never started without a raid).
    pub base: TargetBase,
}

impl Default for NearestHealableRaiderTargetGoal {
    fn default() -> Self {
        Self {
            base: TargetBase::new(true, false),
        }
    }
}

impl NearestHealableRaiderTargetGoal {
    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        TARGET
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        "NearestHealableRaiderTargetGoal"
    }

    /// `canUse`: a cooldown above 0 fails without a draw; otherwise `E.nextBoolean()`, then the
    /// raid check, which fails (raids are not simulated).
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let cooldown = witch(cx).map_or(1, |witch| witch.heal_cooldown);
        if cooldown > 0 {
            return false;
        }
        let _ = cx.mob.e().next_boolean();
        false
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.base.can_continue(cx)
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start` (unreachable without a raid).
    pub fn start(&mut self, _cx: &mut AiCx<'_, '_>) {
        self.base.start();
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        self.base.stop(cx);
    }

    /// `tick`.
    pub fn tick(&mut self, _cx: &mut AiCx<'_, '_>) {}

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// `NearestAttackableWitchTargetGoal(witch, Player.class, 10, true, false, null)`: the nearest
/// attackable target goal, used only while the witch's `canAttack` holds (no draw otherwise).
#[derive(Debug, Clone, PartialEq)]
pub struct NearestAttackableWitchTargetGoal {
    /// The nearest attackable target goal it extends.
    pub inner: NearestAttackableTargetGoal,
}

impl NearestAttackableWitchTargetGoal {
    /// The witch's player goal.
    pub fn new(inner: NearestAttackableTargetGoal) -> Self {
        Self { inner }
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        TARGET
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        "NearestAttackableWitchTargetGoal"
    }

    /// `canUse`: `canAttack`, then the nearest attackable target goal's.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        if !witch(cx).is_none_or(|witch| witch.can_attack) {
            return false;
        }
        self.inner.can_use(cx)
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.inner.can_continue(cx)
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        self.inner.start(cx);
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        self.inner.stop(cx);
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        self.inner.tick(cx);
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}
