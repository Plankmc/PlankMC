//! Combat goals (M11a design §5 GL, A5).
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
    reason = "SK stub: GL fills the bodies and drops this allow"
)]

use super::Flags;
use crate::entity::ai::AiCx;

/// `MeleeAttackGoal`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MeleeAttackGoal {}

impl MeleeAttackGoal {
    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        0
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        "MeleeAttackGoal"
    }

    /// `canUse`.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        false
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        false
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {}

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {}

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {}

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// `RangedBowAttackGoal`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RangedBowAttackGoal {}

impl RangedBowAttackGoal {
    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        0
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        "RangedBowAttackGoal"
    }

    /// `canUse`.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        false
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        false
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {}

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {}

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {}

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// `SpearUseGoal`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SpearUseGoal {}

impl SpearUseGoal {
    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        0
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        "SpearUseGoal"
    }

    /// `canUse`.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        false
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        false
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {}

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {}

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {}

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}
