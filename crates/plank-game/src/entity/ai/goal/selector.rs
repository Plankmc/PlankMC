//! `GoalSelector` (M11a design §3.3 GS, D13, A2): goals in insertion order, the flag locks,
//! the alternate-tick rule and Paper's inactive counter.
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
    reason = "SK stub: GS fills the bodies and drops this allow"
)]

use super::{Flags, GoalKind};
use crate::entity::ai::AiCx;

/// A goal with its priority and whether it runs (`WrappedGoal`).
#[derive(Debug, Clone, PartialEq)]
pub struct WrappedGoal {
    /// The priority.
    pub priority: i32,
    /// The goal.
    pub goal: GoalKind,
    /// Whether it runs.
    pub running: bool,
}

/// `GoalSelector`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GoalSelector {
    /// The goals, in insertion order.
    pub goals: Vec<WrappedGoal>,
    /// The goal holding each flag's lock (MOVE, LOOK, JUMP, TARGET), by index.
    pub locks: [Option<usize>; 4],
    /// The disabled flags.
    pub disabled: Flags,
    /// Paper's inactive tick counter.
    pub inactive_counter: u32,
}

impl GoalSelector {
    /// `addGoal(priority, goal)`: appended at the end.
    pub fn add(&mut self, priority: i32, goal: GoalKind) {}

    /// `removeAllGoals(predicate)`: running ones stop first, in order.
    pub fn remove_where(&mut self, cx: &mut AiCx<'_, '_>, pred: impl Fn(&GoalKind) -> bool) {}

    /// `tick`: the full tick A2.2.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {}

    /// `tickRunningGoals(force)`: the alternate ticks.
    pub fn tick_running(&mut self, cx: &mut AiCx<'_, '_>, force: bool) {}

    /// Paper's `inactiveTick`: true every third call.
    pub fn inactive_tick(&mut self) -> bool {
        false
    }

    /// Whether a goal runs (EAR immunity 0).
    pub fn has_running(&self) -> bool {
        false
    }

    /// The running goals with their priorities (trace lines).
    pub fn running(&self) -> impl Iterator<Item = (i32, &GoalKind)> {
        self.goals
            .iter()
            .filter(|wrapped| wrapped.running)
            .map(|wrapped| (wrapped.priority, &wrapped.goal))
    }

    /// `disableControlFlag(flag)`.
    pub fn disable_flag(&mut self, flag: Flags) {}

    /// `enableControlFlag(flag)`.
    pub fn enable_flag(&mut self, flag: Flags) {}
}
