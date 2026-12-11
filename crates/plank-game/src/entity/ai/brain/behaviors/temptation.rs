//! `FollowTemptation` (M11a design §5 BH).

use super::{NO_TIMEOUT, distance_sqr};
use crate::entity::ai::AiCx;
use crate::entity::ai::brain::behavior::{BehaviorKind, BehaviorNode};
use crate::entity::ai::brain::memory::{
    Memories, MemoryId, MemoryStatus, MemoryValue, PositionTracker, WalkTarget,
};

/// `FollowTemptation.TEMPTATION_COOLDOWN`.
pub const TEMPTATION_COOLDOWN: i32 = 100;

/// `FollowTemptation(speed, closeEnough, lookInTheEyes)`: follows the tempting player (looks
/// at its eyes; walks to it, close enough 2, unless already within the close-enough
/// distance) while there is no breed target and no panic. It never times out; when it stops
/// the temptation cooldown is set to 100 and the walk and look targets are forgotten.
///
/// `lookInTheEyes` makes the walk tracker follow the player's eyes; Plank's trackers walk to
/// the player's block either way (no vanilla brain uses it before M11c).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FollowTemptation {
    /// The speed modifier.
    pub speed: f32,
    /// The close-enough distance of an adult (vanilla's default 2.5).
    pub close_enough: f64,
    /// The close-enough distance of a baby.
    pub baby_close_enough: f64,
    /// `lookInTheEyes`.
    pub look_in_the_eyes: bool,
    /// The sniffer's `start` override: reset its sniffing before following.
    pub reset_sniffing: bool,
}

const TEMPT_ENTRY: &[(MemoryId, MemoryStatus)] = &[
    (MemoryId::LookTarget, MemoryStatus::Registered),
    (MemoryId::WalkTarget, MemoryStatus::Registered),
    (MemoryId::TemptationCooldownTicks, MemoryStatus::ValueAbsent),
    (MemoryId::TemptingPlayer, MemoryStatus::ValuePresent),
    (MemoryId::BreedTarget, MemoryStatus::ValueAbsent),
    (MemoryId::IsPanicking, MemoryStatus::ValueAbsent),
];

impl FollowTemptation {
    /// `new FollowTemptation(speed, closeEnough)`: the same distance for babies.
    pub const fn new(speed: f32, close_enough: f64) -> Self {
        Self {
            speed,
            close_enough,
            baby_close_enough: close_enough,
            look_in_the_eyes: false,
            reset_sniffing: false,
        }
    }

    /// The sniffer's temptation: `start` also resets its sniffing.
    #[must_use]
    pub const fn with_reset_sniffing(mut self) -> Self {
        self.reset_sniffing = true;
        self
    }

    /// The node of `behavior`: a leaf that never times out (the armadillo: speed 1.25,
    /// close enough 2, babies 1).
    pub const fn node(behavior: Self) -> BehaviorNode {
        BehaviorNode::leaf(
            BehaviorKind::FollowTemptation(behavior),
            NO_TIMEOUT,
            NO_TIMEOUT,
        )
    }

    /// The behavior's memory requirements.
    pub fn entry_condition(&self) -> &'static [(MemoryId, MemoryStatus)] {
        TEMPT_ENTRY
    }

    /// `checkExtraStartConditions`: always.
    pub fn check_extra_start_conditions(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories) -> bool {
        true
    }

    /// `start`: nothing (the sniffer's resets its sniffing).
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) {
        if self.reset_sniffing {
            crate::entity::mob::kinds::sniffer::reset_sniffing(cx, memories);
        }
    }

    /// `canStillUse`: a tempting player, no breed target, no panic.
    pub fn can_still_use(&mut self, _: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) -> bool {
        memories.has(MemoryId::TemptingPlayer)
            && !memories.has(MemoryId::BreedTarget)
            && !memories.has(MemoryId::IsPanicking)
    }

    /// `tick`: looks at the player's eyes; forgets the walk target within the close-enough
    /// distance, else walks to the player.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) {
        let Some(player) = memories.entity(MemoryId::TemptingPlayer) else {
            return;
        };
        memories.set(
            MemoryId::LookTarget,
            MemoryValue::Look(PositionTracker::Entity(player, true)),
        );
        let Some(facts) = cx.mob.living(player) else {
            return;
        };
        let close = if cx.mob.mob().is_baby() {
            self.baby_close_enough
        } else {
            self.close_enough
        };
        if distance_sqr(cx.mob.base().pos, facts.pos) < close * close {
            memories.erase(MemoryId::WalkTarget);
        } else {
            memories.set(
                MemoryId::WalkTarget,
                MemoryValue::WalkTarget(WalkTarget {
                    target: PositionTracker::Entity(player, self.look_in_the_eyes),
                    speed: self.speed,
                    close_enough: 2,
                }),
            );
        }
    }

    /// `stop`: the temptation cooldown (100) and the walk and look targets forgotten.
    pub fn stop(&mut self, _: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) {
        memories.set(
            MemoryId::TemptationCooldownTicks,
            MemoryValue::Int(TEMPTATION_COOLDOWN),
        );
        memories.erase(MemoryId::WalkTarget);
        memories.erase(MemoryId::LookTarget);
    }
}
