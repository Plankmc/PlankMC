//! `RangedAttackGoal` (M11b WPS: the witch's; also the snow golem's and the wither's once
//! they are simulated): walks to the target until it has been seen for 5 ticks within the
//! attack radius, looks at it, and attacks through
//! [`crate::entity::mob::kinds::perform_ranged_attack`] when the attack time runs out.
//!
//! The target is the one `canUse` found: the goal keeps it while the navigation still runs,
//! even once the mob's own target is gone. The first attack time is the interval lerped by
//! the distance over the radius; after an attack it is `floor(d × (max − min) + min)` with `d`
//! that ratio as a float. No random draws.

use super::combat::within_melee_range;
use super::target::{block_of, dist_sqr};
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
    /// `RangedZombie`: the item the main hand must hold for the goal to run (`None` for the
    /// plain goal).
    pub weapon_gate: Option<plank_items::ItemId>,
    /// `RangedZombie.getMaxRangedAttackDistance` (16 for frostbite; unused without a gate).
    pub max_range: f32,
    /// `RangedZombie`'s range threshold: `isRanged ? 9 : 25` (`None` without a gate).
    pub ranged_threshold: Option<f32>,
    /// `RangedZombie.isRanged`, set while the goal runs.
    pub is_ranged: bool,
    /// `RangedZombieRangedAttackGoal.stopWhenInRange` (false for frostbite).
    pub stop_when_in_range: bool,
    /// The attack interval depends on the difficulty (`RangedZombie`'s suppliers).
    pub difficulty_intervals: bool,
}

impl RangedAttackGoal {
    /// `new RangedAttackGoal(mob, speed, attackInterval, attackRadius)`: one interval.
    pub fn new(speed: f64, attack_interval: i32, attack_radius: f32) -> Self {
        Self::with_intervals(speed, attack_interval, attack_interval, attack_radius)
    }

    /// `new RangedAttackGoal(mob, speed, min, max, attackRadius)`.
    #[must_use]
    pub const fn with_intervals(speed: f64, min: i32, max: i32, attack_radius: f32) -> Self {
        Self {
            speed,
            attack_interval_min: min,
            attack_interval_max: max,
            attack_radius,
            target: None,
            attack_time: -1,
            see_time: 0,
            weapon_gate: None,
            max_range: f32::MAX,
            ranged_threshold: None,
            is_ranged: false,
            stop_when_in_range: true,
            difficulty_intervals: false,
        }
    }

    /// The `RangedZombie` goal: gated on `weapon` in the main hand, with the melee/ranged
    /// distance thresholds and difficulty-scaled intervals.
    pub fn ranged_zombie(weapon: plank_items::ItemId) -> Self {
        Self {
            weapon_gate: Some(weapon),
            max_range: 16.0,
            ranged_threshold: Some(25.0),
            stop_when_in_range: false,
            difficulty_intervals: true,
            ..Self::with_intervals(1.0, 20, 40, 16.0)
        }
    }

    /// `RangedZombie.shouldDoRangedAttack`: the weapon in hand, a live target within
    /// [`Self::max_range`], the distance thresholds, and a path that ends at the target but
    /// cannot reach it.
    fn should_do_ranged_attack(&mut self, cx: &mut AiCx<'_, '_>, target: EntityRef) -> bool {
        let Some(weapon) = self.weapon_gate else {
            return true;
        };
        if cx
            .mob
            .mob()
            .mob
            .equipment
            .get(plank_items::components::equippable::EquipmentSlot::Mainhand)
            .item()
            != weapon
        {
            return false;
        }
        let Some(facts) = cx.mob.living(target) else {
            return false;
        };
        let dist_sqr = dist_sqr(cx.mob.base().pos, facts.pos);
        if dist_sqr > f64::from(self.max_range * self.max_range) {
            return false;
        }
        // `RangedZombie`'s thresholds are squared distances already (25 = 5 blocks, 9 = 3).
        let threshold = self.ranged_threshold.unwrap_or(0.0);
        let threshold = if self.is_ranged { 9.0 } else { threshold };
        if dist_sqr >= f64::from(threshold) {
            return true;
        }
        if within_melee_range(cx.mob, target) {
            return false;
        }
        let path = match cx.nav.path() {
            Some(path) => Some(path.clone()),
            None => cx.nav.create_path_to_entity(cx.mob, target, 0),
        };
        let Some(path) = path else {
            return false;
        };
        path.target == block_of(facts.pos) && !path.reached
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
        if !self.should_do_ranged_attack(cx, target) {
            return false;
        }
        self.target = Some(target);
        true
    }

    /// `canContinueToUse`: `canUse`, or the kept target alive while the navigation runs; a
    /// `RangedZombie` also needs its ranged-attack condition.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let base = if self.can_use(cx) {
            true
        } else {
            let alive = self
                .target
                .and_then(|target| cx.mob.living(target))
                .is_some_and(|facts| facts.alive);
            alive && !cx.nav.is_done()
        };
        if !base {
            return false;
        }
        if self.weapon_gate.is_none() {
            return true;
        }
        // `RangedZombie.shouldDoRangedAttack` reads the mob's own target, not the goal's
        // kept one: a mob that lost its target ends the goal.
        match cx.mob.target() {
            Some(target) => self.should_do_ranged_attack(cx, target),
            None => false,
        }
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`: the zombie is aggressive and ranged while the goal runs.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        if self.weapon_gate.is_some() {
            self.is_ranged = true;
            super::combat::set_aggressive(cx.mob, true);
        }
    }

    /// `stop`: the target, the sight counter and the attack time reset, no longer aggressive
    /// or ranged.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        self.target = None;
        self.see_time = 0;
        self.attack_time = -1;
        self.is_ranged = false;
        if self.weapon_gate.is_some() {
            super::combat::set_aggressive(cx.mob, false);
        }
    }

    /// `tick`: see the module documentation.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        let Some(quarry) = self.target else {
            return;
        };
        let Some(quarry_facts) = cx.mob.living(quarry) else {
            return;
        };
        let gap_sq = dist_sqr(cx.mob.base().pos, quarry_facts.pos);
        // The gap is measured once for the power and interval maths
        // below; neither branch can move the quarry in between.
        let gap = gap_sq.sqrt();
        let has_sightline = cx.sensing.has_line_of_sight(cx.mob, quarry);
        // The sight counter moves with the sightline itself, before any
        // decision that reads it.
        if has_sightline {
            self.see_time += 1;
        } else {
            self.see_time = 0;
        }
        let engage_sq = f64::from(self.attack_radius * self.attack_radius);
        let settled_in_range = gap_sq <= engage_sq && self.see_time >= 5 && self.stop_when_in_range;
        if settled_in_range {
            cx.nav.stop();
        } else {
            cx.nav.move_to_entity(cx.mob, quarry, self.speed);
        }
        cx.look.set_look_at_entity(cx.mob, quarry, 30.0, 30.0);
        // The countdown runs before the due test, every tick; only an
        // expired timer reaches the attack or rearm maths.
        self.attack_time -= 1;
        if self.attack_time <= 0 {
            if self.attack_time == 0 {
                if !has_sightline {
                    return;
                }
                #[allow(clippy::cast_possible_truncation, reason = "vanilla's (float) cast")]
                let closeness = gap as f32 / self.attack_radius;
                let draw_strength = closeness.clamp(0.1, 1.0);
                crate::entity::mob::kinds::perform_ranged_attack(cx, quarry, draw_strength);
                let (interval_low, interval_high) = self.intervals(cx);
                #[allow(clippy::cast_precision_loss, reason = "small intervals as floats")]
                let interval_span = (interval_high - interval_low) as f32;
                #[allow(clippy::cast_precision_loss, reason = "small intervals as floats")]
                let rearmed = closeness * interval_span + interval_low as f32;
                #[allow(clippy::cast_possible_truncation, reason = "Mth.floor")]
                let rearmed = rearmed.floor() as i32;
                self.attack_time = rearmed;
            } else {
                let range_ratio = gap / f64::from(self.attack_radius);
                let (interval_low, interval_high) = self.intervals(cx);
                let (interval_low, interval_high) =
                    (f64::from(interval_low), f64::from(interval_high));
                #[allow(clippy::cast_possible_truncation, reason = "Mth.floor")]
                let rearmed_wait =
                    (interval_low + range_ratio * (interval_high - interval_low)).floor() as i32;
                self.attack_time = rearmed_wait;
            }
        }
    }

    /// The attack interval: the fields, or the difficulty-scaled pair of `RangedZombie`
    /// (`20 × 1/2` at peaceful and normal, `20 × 3` at easy, `20 × 0.75/1.5` at hard).
    fn intervals(&self, cx: &AiCx<'_, '_>) -> (i32, i32) {
        if !self.difficulty_intervals {
            return (self.attack_interval_min, self.attack_interval_max);
        }
        match cx.mob.environment().difficulty {
            1 => (60, 60),
            3 => (15, 30),
            _ => (20, 40),
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        true
    }
}
