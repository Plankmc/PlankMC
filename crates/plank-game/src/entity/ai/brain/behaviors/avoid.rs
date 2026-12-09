//! `SetWalkTargetAwayFrom` (M11c1 HG): the position and entity variants, with an optional
//! `BehaviorBuilder.triggerIf` gate. Its flee positions draw from `E` (`LandRandomPos`).

use plank_types::Vec3;

use super::memory_ops::MobPredicate;
use super::{bottom_center, tracker_position, walk_target, walk_to_point};
use crate::entity::ai::brain::behavior::{BehaviorNode, OneShotKind};
use crate::entity::ai::brain::memory::{Memories, MemoryId, MemoryValue};
use crate::entity::ai::{AiCx, random_pos};

/// What the avoided memory holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AwayFrom {
    /// A block (`SetWalkTargetAwayFrom.pos`: its bottom centre).
    Pos,
    /// An entity (`SetWalkTargetAwayFrom.entity`: its position).
    Entity,
}

/// `SetWalkTargetAwayFrom.pos|entity(memory, speed, desiredDistance, interruptCurrentWalk)` (a
/// one-shot): when the avoided position is closer than the desired distance, walks (close
/// enough 0) to `LandRandomPos.getPosAway(body, 16, 7, avoided)` (up to ten tries). It does
/// not run with a walk target unless it may interrupt it, nor while the current walk target
/// at the same speed already leads away (a negative dot product). Without a flee position it
/// still ran.
#[derive(Debug, Clone, PartialEq)]
pub struct SetWalkTargetAwayFrom {
    /// The avoided memory.
    pub memory: MemoryId,
    /// What the memory holds.
    pub away_from: AwayFrom,
    /// `speedModifier`.
    pub speed: f32,
    /// `desiredDistance`.
    pub desired_distance: i32,
    /// `interruptCurrentWalk`.
    pub interrupt_current_walk: bool,
    /// `BehaviorBuilder.triggerIf(predicate, ..)`: checked first (`None`: always).
    pub condition: Option<MobPredicate>,
}

/// `LandRandomPos.getPosAway(body, 16, 7, ..)`'s ranges.
const FLEE_HORIZONTAL: f64 = 16.0;
const FLEE_VERTICAL: i32 = 7;
/// The flee position tries.
const FLEE_TRIES: usize = 10;

impl SetWalkTargetAwayFrom {
    /// The fixed memories its accessors read (the avoided memory too, see
    /// [`Self::register`]).
    pub const REQUIRED: &'static [MemoryId] = &[MemoryId::WalkTarget];

    /// `SetWalkTargetAwayFrom.pos(memory, speed, desiredDistance, interruptCurrentWalk)`.
    pub const fn pos(memory: MemoryId, speed: f32, desired_distance: i32, interrupt: bool) -> Self {
        Self {
            memory,
            away_from: AwayFrom::Pos,
            speed,
            desired_distance,
            interrupt_current_walk: interrupt,
            condition: None,
        }
    }

    /// `SetWalkTargetAwayFrom.entity(memory, speed, desiredDistance, interruptCurrentWalk)`.
    pub const fn entity(
        memory: MemoryId,
        speed: f32,
        desired_distance: i32,
        interrupt: bool,
    ) -> Self {
        Self {
            away_from: AwayFrom::Entity,
            ..Self::pos(memory, speed, desired_distance, interrupt)
        }
    }

    /// The same behavior behind `BehaviorBuilder.triggerIf(condition, ..)`.
    #[must_use]
    pub const fn trigger_if(self, condition: MobPredicate) -> Self {
        Self {
            condition: Some(condition),
            ..self
        }
    }

    /// The node of `behavior`.
    pub const fn node(behavior: Self) -> BehaviorNode {
        BehaviorNode::OneShot(OneShotKind::SetWalkTargetAwayFrom(behavior))
    }

    /// Registers the memories its accessors read.
    pub fn register(&self, register: &mut dyn FnMut(MemoryId)) {
        register(MemoryId::WalkTarget);
        register(self.memory);
    }

    /// The avoided position, if the memory holds one (an entity no longer in the level has
    /// none).
    fn avoided(&self, cx: &AiCx<'_, '_>, memories: &Memories) -> Option<Vec3> {
        match (self.away_from, memories.get(self.memory)?) {
            (AwayFrom::Pos, MemoryValue::Pos(pos)) => Some(bottom_center(*pos)),
            (AwayFrom::Entity, MemoryValue::Entity(entity)) => {
                cx.mob.living(*entity).map(|facts| facts.pos)
            }
            _ => None,
        }
    }

    /// The one-shot's trigger: whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) -> bool {
        if let Some(condition) = self.condition
            && !condition.test(cx, memories)
        {
            return false;
        }
        if !memories.is_registered(MemoryId::WalkTarget) || !memories.has(self.memory) {
            return false;
        }
        let current = walk_target(memories);
        if current.is_some() && !self.interrupt_current_walk {
            return false;
        }
        let Some(avoid) = self.avoided(cx, memories) else {
            return false;
        };
        let body = cx.mob.base().pos;
        let reach = f64::from(self.desired_distance);
        if super::distance_sqr(body, avoid) >= reach * reach {
            return false;
        }
        if let Some(current) = current
            && current.speed.to_bits() == self.speed.to_bits()
            && let Some(at) = tracker_position(cx.mob, &current.target)
        {
            let (cx_, cy, cz) = (at.x - body.x, at.y - body.y, at.z - body.z);
            let (ax, ay, az) = (avoid.x - body.x, avoid.y - body.y, avoid.z - body.z);
            if cx_ * ax + cy * ay + cz * az < 0.0 {
                return false;
            }
        }
        for _ in 0..FLEE_TRIES {
            let flee = random_pos::land_pos_away(
                cx.mob,
                &*cx.nav,
                (0.0, FLEE_HORIZONTAL),
                FLEE_VERTICAL,
                avoid,
            );
            if let Some(flee) = flee {
                memories.set(MemoryId::WalkTarget, walk_to_point(flee, self.speed, 0));
                break;
            }
        }
        true
    }
}
