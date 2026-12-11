//! The happy ghast's own goals (M11d HG): the still-gated float goal and the
//! non-pathfinder temptation goal, with the Java names the trace oracle pins.

use crate::entity::ai::AiCx;
use crate::entity::ai::goal::animal::TemptGoal;
use crate::entity::ai::goal::movement::FloatGoal;
use crate::entity::ai::goal::{Flags, JUMP, LOOK, MOVE};

/// The happy ghast's goals.
#[derive(Debug, Clone, PartialEq)]
pub enum HappyGhastGoal {
    /// `HappyGhast.HappyGhastFloatGoal`: `FloatGoal`, skipped while the ghast stays still.
    Float(FloatGoal),
    /// `TemptGoal.ForNonPathfinders`.
    Tempt(TemptGoal),
}

impl HappyGhastGoal {
    /// Every goal of the enum, in declaration order (the seam tests).
    pub fn all() -> Vec<Self> {
        vec![
            Self::Float(FloatGoal::default()),
            Self::Tempt(TemptGoal::default()),
        ]
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        match self {
            Self::Float(_) => JUMP,
            Self::Tempt(_) => MOVE | LOOK,
        }
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        match self {
            Self::Float(_) => "HappyGhastFloatGoal",
            Self::Tempt(_) => "ForNonPathfinders",
        }
    }

    /// `canUse`.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::Float(goal) => !super::is_on_still_timeout(cx.mob.mob()) && goal.can_use(cx),
            Self::Tempt(goal) => goal.can_use(cx),
        }
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::Float(goal) => goal.can_continue(cx),
            Self::Tempt(goal) => goal.can_continue(cx),
        }
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        match self {
            Self::Float(goal) => goal.is_interruptable(),
            Self::Tempt(goal) => goal.is_interruptable(),
        }
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::Float(goal) => goal.start(cx),
            Self::Tempt(goal) => goal.start(cx),
        }
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::Float(goal) => goal.stop(cx),
            Self::Tempt(goal) => goal.stop(cx),
        }
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::Float(goal) => goal.tick(cx),
            Self::Tempt(goal) => goal.tick(cx),
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        match self {
            Self::Float(goal) => goal.requires_update_every_tick(),
            Self::Tempt(goal) => goal.requires_update_every_tick(),
        }
    }
}
