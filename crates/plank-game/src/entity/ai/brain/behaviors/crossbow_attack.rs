//! `CrossbowAttack` (M11c1 PG): it charges and fires through [`crate::entity::mob::crossbow`].
//!
//! While the body holds a crossbow and its attack target is visible and within the
//! crossbow's range: uncharged, it starts using the crossbow (the charging flag on); charging,
//! once fully drawn it releases it and waits `20 + E.nextInt(20)` ticks; then it fires
//! (`performRangedAttack`, the piglin's power 1.6). Stopping ends the use and clears the
//! charging flag. It looks at the target every tick and lasts at most 1200 ticks.

use crate::entity::ai::AiCx;
use crate::entity::ai::brain::behavior::{BehaviorKind, BehaviorNode, Timed};
use crate::entity::ai::brain::memory::{
    Memories, MemoryId, MemoryStatus, MemoryValue, PositionTracker,
};
use crate::entity::mob::crossbow;

/// `CrossbowAttack.TIMEOUT`.
const TIMEOUT: i32 = 1200;

/// `CrossbowAttack.CrossbowState`.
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

/// `CrossbowAttack` (a timed behavior, see the module documentation).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CrossbowAttack {
    /// `attackDelay`.
    pub attack_delay: i32,
    /// `crossbowState`.
    pub state: CrossbowState,
}

impl CrossbowAttack {
    /// The node.
    pub const fn node() -> BehaviorNode {
        BehaviorNode::Leaf(Timed::new(
            BehaviorKind::CrossbowAttack(Self {
                attack_delay: 0,
                state: CrossbowState::Uncharged,
            }),
            TIMEOUT,
            TIMEOUT,
        ))
    }

    /// `entryCondition`.
    pub fn entry_condition(&self) -> &'static [(MemoryId, MemoryStatus)] {
        &[
            (MemoryId::LookTarget, MemoryStatus::Registered),
            (MemoryId::AttackTarget, MemoryStatus::ValuePresent),
        ]
    }

    /// `checkExtraStartConditions`.
    pub fn check_extra_start_conditions(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
    ) -> bool {
        let Some(target) = memories.entity(MemoryId::AttackTarget) else {
            return false;
        };
        crossbow::holds_crossbow(cx.mob.mob())
            && memories.has(MemoryId::NearestVisibleLivingEntities)
            && memories.contains_visible(cx, target)
            && super::combat::within_attack_range(cx, target, 0)
    }

    /// `start`.
    pub fn start(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) {}

    /// `canStillUse`.
    pub fn can_still_use(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
        _: i64,
    ) -> bool {
        memories.has(MemoryId::AttackTarget) && self.check_extra_start_conditions(cx, memories)
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) {
        let Some(target) = memories.entity(MemoryId::AttackTarget) else {
            return;
        };
        memories.set(
            MemoryId::LookTarget,
            MemoryValue::Look(PositionTracker::Entity(target, true)),
        );
        match self.state {
            CrossbowState::Uncharged => {
                crossbow::start_charging(cx.mob);
                self.state = CrossbowState::Charging;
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
                crate::entity::mob::kinds::perform_ranged_attack(cx, target, 1.0);
                self.state = CrossbowState::Uncharged;
            }
        }
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) {
        if cx.mob.mob().living.use_state.is_using() {
            cx.mob.mob_mut().living.use_state.stop();
        }
        if crossbow::holds_crossbow(cx.mob.mob()) {
            crossbow::set_charging(cx.mob, false);
        }
    }
}
