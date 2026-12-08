//! `PatrollingMonster.LongDistancePatrolGoal` (M11c1 SK seam): a patrol walks towards its patrol
//! target, the leader first. IP implements it.

use super::{Flags, LOOK, MOVE};
use crate::entity::ai::AiCx;

/// `LongDistancePatrolGoal` (a stub that never starts).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PatrolGoal {
    /// The speed modifier.
    pub speed: f64,
}

impl PatrolGoal {
    /// The goal.
    pub const fn new(speed: f64) -> Self {
        Self { speed }
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        let _ = self;
        MOVE | LOOK
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        let _ = self;
        "LongDistancePatrolGoal"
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
