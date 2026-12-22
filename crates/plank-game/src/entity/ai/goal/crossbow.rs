//! `RangedCrossbowAttackGoal` (M11c1 IP): the pillager's crossbow goal, which charges and
//! fires through [`crate::entity::mob::crossbow`].
//!
//! - **`canUse`**: a living target and a crossbow in either hand; it goes on while the
//!   navigation still runs. `start` does nothing (the goal never raises the aggressive flag).
//! - **`tick`** (every tick): the sight counter as the bow goal's; the mob closes in (path
//!   every `20 + E.nextInt(21)` ticks, at half speed unless uncharged) while farther than the
//!   attack radius, seen for under 5 ticks, and not holding a charged shot; else it stops.
//!   It looks at the target (30, 30). Then the crossbow state: uncharged and in place starts
//!   charging; charging returns to uncharged when the use ended, and at the full charge
//!   duration releases the use, waits `20 + E.nextInt(20)` ticks and clears the charging
//!   flag; the wait counts down to ready; ready with sight shoots ([`perform_ranged_attack`]
//!   with power 1) and starts over.
//! - **`stop`**: not aggressive, no target, the sight counter reset; a mob still charging
//!   stops using its crossbow, clears the charging flag and loses what it loaded.
//!
//! [`perform_ranged_attack`]: crate::entity::mob::kinds::perform_ranged_attack

use std::sync::Arc;

use plank_items::components::equippable::EquipmentSlot;
use plank_items::components::{ComponentType, ComponentValue};

use super::combat::set_aggressive;
use super::target::dist_sqr;
use super::{Flags, LOOK, MOVE};
use crate::entity::ai::AiCx;
use crate::entity::mob::crossbow;
use crate::hooks::TargetReason;
use crate::interaction::place_context::Hand;

/// `RangedCrossbowAttackGoal.CrossbowState`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CrossbowState {
    /// `UNCHARGED`.
    #[default]
    Uncharged,
    /// `CHARGING`.
    Charging,
    /// `CHARGED`.
    Charged,
    /// `READY_TO_ATTACK`.
    ReadyToAttack,
}

/// `RangedCrossbowAttackGoal`.
#[derive(Debug, Clone, PartialEq)]
pub struct CrossbowAttackGoal {
    /// `speedModifier`.
    pub speed: f64,
    /// `attackRadiusSqr`.
    pub attack_radius_sqr: f32,
    /// `crossbowState`.
    pub state: CrossbowState,
    /// `seeTime`.
    pub see_time: i32,
    /// `attackDelay`.
    pub attack_delay: i32,
    /// `updatePathDelay`.
    pub update_path_delay: i32,
}

impl Default for CrossbowAttackGoal {
    fn default() -> Self {
        Self::new(1.0)
    }
}

impl CrossbowAttackGoal {
    /// `new RangedCrossbowAttackGoal(mob, speed, 8.0F)` (the pillager's radius).
    pub const fn new(speed: f64) -> Self {
        Self::with_radius(speed, 8.0)
    }

    /// `new RangedCrossbowAttackGoal(mob, speed, attackRadius)`.
    pub const fn with_radius(speed: f64, attack_radius: f32) -> Self {
        Self {
            speed,
            attack_radius_sqr: attack_radius * attack_radius,
            state: CrossbowState::Uncharged,
            see_time: 0,
            attack_delay: 0,
            update_path_delay: 0,
        }
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        let _ = self;
        MOVE | LOOK
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        let _ = self;
        "RangedCrossbowAttackGoal"
    }

    /// `canUse`: a living target and a crossbow in hand.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        cx.mob.target().is_some() && crossbow::holds_crossbow(cx.mob.mob())
    }

    /// `canContinueToUse`: a living target, `canUse` or the navigation still running, and a
    /// crossbow in hand.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        cx.mob.target().is_some()
            && (self.can_use(cx) || !cx.nav.is_done())
            && crossbow::holds_crossbow(cx.mob.mob())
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

    /// `stop`: see the module documentation.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        set_aggressive(cx.mob, false);
        cx.mob.set_target(None, TargetReason::Unknown);
        self.see_time = 0;
        if cx.mob.entity().is_none() || !cx.mob.mob().living.use_state.is_using() {
            return;
        }
        cx.mob.mob_mut().living.use_state.stop();
        crossbow::set_charging(cx.mob, false);
        // `getUseItem()` is the hand's stack: its loaded projectiles go.
        let slot = match crossbow::weapon_hand(cx.mob.mob()) {
            Hand::Main => EquipmentSlot::Mainhand,
            Hand::Off => EquipmentSlot::Offhand,
        };
        let equipment = &mut cx.mob.mob_mut().mob.equipment;
        let mut stack = equipment.get(slot).clone();
        if stack.item().name() == crossbow::CROSSBOW {
            stack.set(
                ComponentType::CHARGED_PROJECTILES,
                ComponentValue::ChargedProjectiles(Arc::new(Vec::new())),
            );
            equipment.set(slot, stack);
        }
    }

    /// `tick`: see the module documentation.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        let Some(quarry) = cx.mob.target() else {
            return;
        };
        let Some(quarry_facts) = cx.mob.living(quarry) else {
            return;
        };
        let has_sightline = cx.sensing.has_line_of_sight(cx.mob, quarry);
        let had_sightline = self.see_time > 0;
        // A change of sight restarts the counter first; then it moves
        // with the current sightline, before the movement decision.
        if has_sightline != had_sightline {
            self.see_time = 0;
        }
        if has_sightline {
            self.see_time += 1;
        } else {
            self.see_time -= 1;
        }
        let gap_sq = dist_sqr(cx.mob.base().pos, quarry_facts.pos);
        let must_close_in = (gap_sq > f64::from(self.attack_radius_sqr) || self.see_time < 5)
            && self.attack_delay == 0;
        if must_close_in {
            self.update_path_delay -= 1;
            if self.update_path_delay <= 0 {
                let approach_speed = if self.state == CrossbowState::Uncharged {
                    self.speed
                } else {
                    self.speed * 0.5
                };
                cx.nav.move_to_entity(cx.mob, quarry, approach_speed);
                // The next path refresh waits one to two seconds; this
                // draw happens only when the old delay expired.
                self.update_path_delay = 20 + cx.mob.e().next_int(21);
            }
        } else {
            self.update_path_delay = 0;
            cx.nav.stop();
        }
        cx.look.set_look_at_entity(cx.mob, quarry, 30.0, 30.0);
        // The weapon state is handled only after moving and looking;
        // the charging checks inside run in their fixed sequence.
        match self.state {
            CrossbowState::Uncharged => {
                if !must_close_in {
                    crossbow::start_charging(cx.mob);
                    self.state = CrossbowState::Charging;
                }
            }
            CrossbowState::Charging => {
                if !cx.mob.mob().living.use_state.is_using() {
                    self.state = CrossbowState::Uncharged;
                }
                if crossbow::charge_finished(cx.mob) {
                    crossbow::stop_charging(cx.mob);
                    self.state = CrossbowState::Charged;
                    self.attack_delay = 20 + cx.mob.e().next_int(20);
                }
            }
            CrossbowState::Charged => {
                self.attack_delay -= 1;
                if self.attack_delay == 0 {
                    self.state = CrossbowState::ReadyToAttack;
                }
            }
            CrossbowState::ReadyToAttack => {
                if has_sightline {
                    crate::entity::mob::kinds::perform_ranged_attack(cx, quarry, 1.0);
                    self.state = CrossbowState::Uncharged;
                }
            }
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        let _ = self;
        true
    }
}
