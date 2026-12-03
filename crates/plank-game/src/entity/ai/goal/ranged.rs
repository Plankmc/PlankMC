//! `RangedAttackGoal` (M11b WPS: the witch's; also the snow golem's and the wither's once
//! they are simulated): walks to the target until it has been seen for 5 ticks within the
//! attack radius, looks at it, and attacks through
//! [`crate::entity::mob::kinds::perform_ranged_attack`] when the attack time runs out.
//!
//! The target is the one `canUse` found: the goal keeps it while the navigation still runs,
//! even once the mob's own target is gone. The first attack time is the interval lerped by
//! the distance over the radius; after an attack it is `floor(d × (max − min) + min)` with `d`
//! that ratio as a float. No random draws.

use super::target::dist_sqr;
use super::{Flags, LOOK, MOVE};
use crate::entity::EntityRef;
use crate::entity::ai::AiCx;

/// `RangedAttackGoal`.
#[derive(Debug, Clone, PartialEq)]
pub struct RangedAttackGoal {
    /// `speedModifier`.
    pub speed: f64,
    /// `attackIntervalMin`.
    pub attack_interval_min: i32,
    /// `attackIntervalMax`.
    pub attack_interval_max: i32,
    /// `attackRadius`.
    pub attack_radius: f32,
    /// `target`: the one `canUse` found.
    pub target: Option<EntityRef>,
    /// `attackTime`.
    pub attack_time: i32,
    /// `seeTime`.
    pub see_time: i32,
}

impl RangedAttackGoal {
    /// `new RangedAttackGoal(mob, speed, attackInterval, attackRadius)`: one interval.
    pub fn new(speed: f64, attack_interval: i32, attack_radius: f32) -> Self {
        Self::with_intervals(speed, attack_interval, attack_interval, attack_radius)
    }

    /// `new RangedAttackGoal(mob, speed, min, max, attackRadius)`.
    pub fn with_intervals(speed: f64, min: i32, max: i32, attack_radius: f32) -> Self {
        Self {
            speed,
            attack_interval_min: min,
            attack_interval_max: max,
            attack_radius,
            target: None,
            attack_time: -1,
            see_time: 0,
        }
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        MOVE | LOOK
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        "RangedAttackGoal"
    }

    /// `canUse`: the mob's target, alive.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let Some(target) = cx.mob.target() else {
            return false;
        };
        if !cx.mob.living(target).is_some_and(|facts| facts.alive) {
            return false;
        }
        self.target = Some(target);
        true
    }

    /// `canContinueToUse`: `canUse`, or the kept target alive while the navigation runs.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        if self.can_use(cx) {
            return true;
        }
        let alive = self
            .target
            .and_then(|target| cx.mob.living(target))
            .is_some_and(|facts| facts.alive);
        alive && !cx.nav.is_done()
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`.
    pub fn start(&mut self, _cx: &mut AiCx<'_, '_>) {}

    /// `stop`: the target, the sight counter and the attack time reset.
    pub fn stop(&mut self, _cx: &mut AiCx<'_, '_>) {
        self.target = None;
        self.see_time = 0;
        self.attack_time = -1;
    }

    /// `tick`: see the module documentation.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        let Some(target) = self.target else {
            return;
        };
        let Some(facts) = cx.mob.living(target) else {
            return;
        };
        let dist_sqr = dist_sqr(cx.mob.base().pos, facts.pos);
        let sees = cx.sensing.has_line_of_sight(cx.mob, target);
        if sees {
            self.see_time += 1;
        } else {
            self.see_time = 0;
        }
        let radius_sqr = f64::from(self.attack_radius * self.attack_radius);
        if dist_sqr <= radius_sqr && self.see_time >= 5 {
            cx.nav.stop();
        } else {
            cx.nav.move_to_entity(cx.mob, target, self.speed);
        }
        cx.look.set_look_at_entity(cx.mob, target, 30.0, 30.0);
        self.attack_time -= 1;
        if self.attack_time == 0 {
            if !sees {
                return;
            }
            #[allow(clippy::cast_possible_truncation, reason = "vanilla's (float) cast")]
            let dist = dist_sqr.sqrt() as f32 / self.attack_radius;
            let power = dist.clamp(0.1, 1.0);
            crate::entity::mob::kinds::perform_ranged_attack(cx, target, power);
            #[allow(clippy::cast_precision_loss, reason = "small intervals as floats")]
            let span = (self.attack_interval_max - self.attack_interval_min) as f32;
            #[allow(clippy::cast_precision_loss, reason = "small intervals as floats")]
            let next = dist * span + self.attack_interval_min as f32;
            #[allow(clippy::cast_possible_truncation, reason = "Mth.floor")]
            let next = next.floor() as i32;
            self.attack_time = next;
        } else if self.attack_time < 0 {
            let ratio = dist_sqr.sqrt() / f64::from(self.attack_radius);
            let (min, max) = (
                f64::from(self.attack_interval_min),
                f64::from(self.attack_interval_max),
            );
            #[allow(clippy::cast_possible_truncation, reason = "Mth.floor")]
            let next = (min + ratio * (max - min)).floor() as i32;
            self.attack_time = next;
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        true
    }
}
