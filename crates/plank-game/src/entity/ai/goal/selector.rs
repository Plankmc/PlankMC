//! `GoalSelector` (M11a design §3.3 GS, D13, A2): goals in insertion order, the flag locks,
//! the alternate-tick rule and Paper's inactive counter.
//!
//! Goals are never sorted by priority: they run in insertion order and a re-added goal goes
//! last. A lock names the goal that took a flag last; a preempted goal keeps its other locks
//! until the next full tick's cleanup (stale locks still block, because replacing looks only
//! at the holder's interruptability and priority). The sentinel holder of a free flag
//! (`NO_GOAL`) has priority `i32::MAX` and is interruptable.

use super::{Flags, GoalKind, flag_indices};
use crate::entity::ai::AiCx;

/// A goal with its priority and whether it runs (`WrappedGoal`).
#[derive(Debug, Clone, PartialEq)]
pub struct WrappedGoal {
    /// The priority (lower wins).
    pub priority: i32,
    /// The goal.
    pub goal: GoalKind,
    /// Whether it runs.
    pub running: bool,
}

impl WrappedGoal {
    /// `WrappedGoal.start()`: only when not running; running is set first.
    fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        if !self.running {
            self.running = true;
            self.goal.start(cx);
        }
    }

    /// `WrappedGoal.stop()`: only when running; running is cleared first.
    fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        if self.running {
            self.running = false;
            self.goal.stop(cx);
        }
    }
}

/// `GoalSelector`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GoalSelector {
    /// The goals, in insertion order.
    pub goals: Vec<WrappedGoal>,
    /// The goal holding each flag's lock (MOVE, LOOK, JUMP, TARGET), by index in `goals`.
    pub locks: [Option<usize>; 4],
    /// The disabled flags.
    pub disabled: Flags,
    /// Paper's inactive tick counter (`curRate`).
    pub inactive_counter: u32,
}

impl GoalSelector {
    /// `addGoal(priority, goal)`: appended at the end.
    pub fn add(&mut self, priority: i32, goal: GoalKind) {
        self.goals.push(WrappedGoal {
            priority,
            goal,
            running: false,
        });
    }

    /// `removeAllGoals(predicate)`: the matching running goals stop first, in order, then
    /// every matching goal leaves. A lock held by a removed goal is dropped (the goal no
    /// longer runs, so the next cleanup would drop it anyway).
    pub fn remove_where(&mut self, cx: &mut AiCx<'_, '_>, pred: impl Fn(&GoalKind) -> bool) {
        for wrapped in &mut self.goals {
            if pred(&wrapped.goal) && wrapped.running {
                wrapped.stop(cx);
            }
        }
        let mut new_index = Vec::with_capacity(self.goals.len());
        let mut next = 0;
        for wrapped in &self.goals {
            if pred(&wrapped.goal) {
                new_index.push(None);
            } else {
                new_index.push(Some(next));
                next += 1;
            }
        }
        self.goals.retain(|wrapped| !pred(&wrapped.goal));
        for lock in &mut self.locks {
            *lock = lock.and_then(|index| new_index[index]);
        }
    }

    /// Whether the goal at `index` has a disabled flag (`goalContainsAnyFlags`).
    fn has_disabled_flag(&self, index: usize) -> bool {
        self.goals[index].goal.flags() & self.disabled != 0
    }

    /// `goalCanBeReplacedForAllFlags`: for every flag of the goal at `index`, its holder (or
    /// `NO_GOAL`) is interruptable and has a strictly greater priority.
    fn can_take_locks(&self, index: usize) -> bool {
        let candidate = &self.goals[index];
        flag_indices(candidate.goal.flags()).all(|flag| match self.locks[flag] {
            None => candidate.priority < i32::MAX,
            Some(holder) => {
                let holder = &self.goals[holder];
                holder.goal.is_interruptable() && candidate.priority < holder.priority
            }
        })
    }

    /// `tick`: the full tick A2.2. Cleanup (stop goals with a disabled flag or that cannot
    /// continue), drop the locks of goals that no longer run, start every goal that can take
    /// all its flags and `canUse` (stopping the holders, lowest flag first), then tick every
    /// running goal.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        // A goal may remove its own mob from the store (a parrot landing on a shoulder):
        // vanilla keeps ticking the Java object, but a removed record has no mob to read.
        if cx.mob.entity().is_none() {
            return;
        }
        for index in 0..self.goals.len() {
            // A goal stopped before this one removed the mob: stop here too.
            if cx.mob.entity().is_none() {
                return;
            }
            if self.goals[index].running
                && (self.has_disabled_flag(index) || !self.goals[index].goal.can_continue(cx))
            {
                self.goals[index].stop(cx);
            }
        }
        for lock in &mut self.locks {
            if lock.is_some_and(|holder| !self.goals[holder].running) {
                *lock = None;
            }
        }
        for index in 0..self.goals.len() {
            // A goal started before this one removed the mob (a bee entering its hive in
            // `start`): vanilla keeps asking the Java object, a removed record has no mob.
            if cx.mob.entity().is_none() {
                return;
            }
            if !self.goals[index].running
                && !self.has_disabled_flag(index)
                && self.can_take_locks(index)
                && self.goals[index].goal.can_use(cx)
            {
                for flag in flag_indices(self.goals[index].goal.flags()) {
                    if let Some(holder) = self.locks[flag] {
                        self.goals[holder].stop(cx);
                    }
                    self.locks[flag] = Some(index);
                }
                self.goals[index].start(cx);
            }
        }
        if cx.mob.entity().is_none() {
            return;
        }
        self.tick_running(cx, true);
    }

    /// `tickRunningGoals(force)`: ticks the running goals in order; without `force` only
    /// those that require an update every tick (the alternate ticks).
    pub fn tick_running(&mut self, cx: &mut AiCx<'_, '_>, force: bool) {
        for wrapped in &mut self.goals {
            // A goal before this one removed the mob (the parrot on the shoulder): stop.
            if cx.mob.entity().is_none() {
                return;
            }
            if wrapped.running && (force || wrapped.goal.requires_update_every_tick()) {
                wrapped.goal.tick(cx);
            }
        }
    }

    /// Paper's `inactiveTick`: counts up, true every third call.
    pub fn inactive_tick(&mut self) -> bool {
        self.inactive_counter = self.inactive_counter.wrapping_add(1);
        self.inactive_counter.is_multiple_of(3)
    }

    /// Paper's `hasTasks`: whether a goal runs (EAR immunity 0 for the target selector).
    pub fn has_running(&self) -> bool {
        self.goals.iter().any(|wrapped| wrapped.running)
    }

    /// The running goals with their priorities (trace lines).
    pub fn running(&self) -> impl Iterator<Item = (i32, &GoalKind)> {
        self.goals
            .iter()
            .filter(|wrapped| wrapped.running)
            .map(|wrapped| (wrapped.priority, &wrapped.goal))
    }

    /// `disableControlFlag(flag)`.
    pub fn disable_flag(&mut self, flag: Flags) {
        self.disabled |= flag;
    }

    /// `enableControlFlag(flag)`.
    pub fn enable_flag(&mut self, flag: Flags) {
        self.disabled &= !flag;
    }

    /// `setControlFlag(flag, enabled)`.
    pub fn set_flag(&mut self, flag: Flags, enabled: bool) {
        if enabled {
            self.enable_flag(flag);
        } else {
            self.disable_flag(flag);
        }
    }
}

/// Whether `serverAiStep` runs the full selector ticks this tick: false when
/// `tickCount + id` is odd and `tickCount > 1` (then only the every-tick goals tick).
pub fn is_full_tick(tick_count: i32, id: i32) -> bool {
    tick_count.wrapping_add(id) % 2 == 0 || tick_count <= 1
}

/// `serverAiStep`'s selector step (A1 step 3): the target selector first, then the goal
/// selector; full ticks or the alternate `tickRunningGoals(false)` by [`is_full_tick`].
pub fn tick_selectors(
    targets: &mut GoalSelector,
    goals: &mut GoalSelector,
    cx: &mut AiCx<'_, '_>,
    tick_count: i32,
    id: i32,
) {
    if is_full_tick(tick_count, id) {
        targets.tick(cx);
        goals.tick(cx);
    } else {
        targets.tick_running(cx, false);
        goals.tick_running(cx, false);
    }
}

/// Paper's `Mob.inactiveTick` selector part (design D12): the goal selector's counter and
/// its full tick every third call, then the target selector's. The inactive goal selector
/// throttle is off (Paper's default).
pub fn inactive_tick_selectors(
    goals: &mut GoalSelector,
    targets: &mut GoalSelector,
    cx: &mut AiCx<'_, '_>,
) {
    if goals.inactive_tick() {
        goals.tick(cx);
    }
    if targets.inactive_tick() {
        targets.tick(cx);
    }
}

#[cfg(test)]
mod tests;
