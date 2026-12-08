//! `SpellcasterIllager` (M11c1 SK seam): the spellcasting base of the evoker and the
//! illusioner. IS implements it (the spell state machine, `SpellTicks`, the spell metadata).

use crate::entity::ai::AiCx;
use crate::entity::ai::goal::{Flags, LOOK, MOVE};

/// `SpellcasterIllager`'s, the evoker's and the illusioner's goals (M11c1 SK stubs that never start; IS implements them).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpellcasterGoal {
    /// `SpellcasterCastingSpellGoal`.
    CastingSpell,
    /// `EvokerAttackSpellGoal`.
    EvokerAttackSpell,
    /// `EvokerSummonSpellGoal`.
    EvokerSummonSpell,
    /// `EvokerWololoSpellGoal`.
    EvokerWololoSpell,
    /// `IllusionerMirrorSpellGoal`.
    IllusionerMirrorSpell,
    /// `IllusionerBlindnessSpellGoal`.
    IllusionerBlindnessSpell,
}

impl SpellcasterGoal {
    /// Every goal of the enum, in declaration order.
    pub const ALL: &'static [Self] = &[
        Self::CastingSpell,
        Self::EvokerAttackSpell,
        Self::EvokerSummonSpell,
        Self::EvokerWololoSpell,
        Self::IllusionerMirrorSpell,
        Self::IllusionerBlindnessSpell,
    ];

    /// The goal's flags.
    #[allow(clippy::match_same_arms, reason = "one arm per vanilla goal")]
    pub fn flags(&self) -> Flags {
        match self {
            Self::CastingSpell => MOVE | LOOK,
            Self::EvokerAttackSpell => 0,
            Self::EvokerSummonSpell => 0,
            Self::EvokerWololoSpell => 0,
            Self::IllusionerMirrorSpell => 0,
            Self::IllusionerBlindnessSpell => 0,
        }
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        match self {
            Self::CastingSpell => "SpellcasterCastingSpellGoal",
            Self::EvokerAttackSpell => "EvokerAttackSpellGoal",
            Self::EvokerSummonSpell => "EvokerSummonSpellGoal",
            Self::EvokerWololoSpell => "EvokerWololoSpellGoal",
            Self::IllusionerMirrorSpell => "IllusionerMirrorSpellGoal",
            Self::IllusionerBlindnessSpell => "IllusionerBlindnessSpellGoal",
        }
    }

    /// `canUse`.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let _ = (self, cx);
        false
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let _ = (self, cx);
        false
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        let _ = self;
        true
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        let _ = (self, cx);
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        let _ = (self, cx);
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        let _ = (self, cx);
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        let _ = self;
        false
    }
}
