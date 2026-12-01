//! Look behaviors (M11a design §5 BH): `LookAtTargetSink`, `SetEntityLookTargetSometimes`
//! (the `L` ticker) and `RandomLookAround`.

use plank_types::Vec3;

use super::{distance_sqr, look_target, sample_uniform, tracker_position, tracker_visible};
use crate::entity::EntityRef;
use crate::entity::ai::AiCx;
use crate::entity::ai::brain::behavior::{
    BehaviorKind, BehaviorNode, DEFAULT_DURATION, OneShotKind,
};
use crate::entity::ai::brain::memory::{
    Access, Memories, MemoryId, MemoryStatus, MemoryValue, PositionTracker,
};
use crate::entity::ai::control::wrap_degrees;
use crate::interaction::place_context::{mth_cos, mth_sin};
use crate::loot::random::RandomSource;

/// `LookAtTargetSink(min, max)`: while the look target stays visible, keeps the look control
/// on it; forgets the look target when it stops.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LookAtTargetSink {}

const LOOK_PRESENT: &[(MemoryId, MemoryStatus)] =
    &[(MemoryId::LookTarget, MemoryStatus::ValuePresent)];

impl LookAtTargetSink {
    /// The node: a leaf lasting `min_duration..=max_duration` ticks (the armadillo: 45, 90).
    pub const fn node(min_duration: i32, max_duration: i32) -> BehaviorNode {
        BehaviorNode::leaf(
            BehaviorKind::LookAtTargetSink(Self {}),
            min_duration,
            max_duration,
        )
    }

    /// The behavior's memory requirements: a look target.
    pub fn entry_condition(&self) -> &'static [(MemoryId, MemoryStatus)] {
        LOOK_PRESENT
    }

    /// `checkExtraStartConditions`: always.
    pub fn check_extra_start_conditions(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories) -> bool {
        true
    }

    /// `start`: nothing.
    pub fn start(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) {}

    /// `canStillUse`: the look target is still there and visible (`isVisibleBy`).
    pub fn can_still_use(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
        _: i64,
    ) -> bool {
        look_target(memories).is_some_and(|target| tracker_visible(cx, memories, &target))
    }

    /// `tick`: `lookControl.setLookAt(target.currentPosition())`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) {
        if let Some(pos) = look_target(memories).and_then(|t| tracker_position(cx.mob, &t)) {
            cx.look.set_look_at_default(pos.x, pos.y, pos.z);
        }
    }

    /// `stop`: forgets the look target.
    pub fn stop(&mut self, _: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) {
        memories.erase(MemoryId::LookTarget);
    }
}

/// `RandomLookAround(interval, maxYaw, minPitch, maxPitch)`: with no look target and no gaze
/// cooldown, looks at a point one block from the eyes at a random pitch and a yaw within
/// `max_yaw` of the body's, then sets `GAZE_COOLDOWN_TICKS` from `interval` (all `E` draws).
/// It runs for one brain tick (the default `canStillUse` is false).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RandomLookAround {
    /// The gaze cooldown bounds (`UniformInt`, inclusive).
    pub interval: (i32, i32),
    /// `maxYaw`.
    pub max_yaw: f32,
    /// `minPitch`.
    pub min_pitch: f32,
    /// `maxPitch - minPitch`.
    pub pitch_range: f32,
}

const LOOK_AROUND: &[(MemoryId, MemoryStatus)] = &[
    (MemoryId::LookTarget, MemoryStatus::ValueAbsent),
    (MemoryId::GazeCooldownTicks, MemoryStatus::ValueAbsent),
];

impl RandomLookAround {
    /// `new RandomLookAround(UniformInt.of(min, max), maxYaw, minPitch, maxPitch)`; a
    /// minimum pitch above the maximum is clamped to it (vanilla throws).
    pub fn new(interval: (i32, i32), max_yaw: f32, min_pitch: f32, max_pitch: f32) -> Self {
        Self {
            interval,
            max_yaw,
            min_pitch,
            pitch_range: (max_pitch - min_pitch).max(0.0),
        }
    }

    /// The node: a leaf with the default duration.
    pub fn node(
        interval: (i32, i32),
        max_yaw: f32,
        min_pitch: f32,
        max_pitch: f32,
    ) -> BehaviorNode {
        BehaviorNode::leaf(
            BehaviorKind::RandomLookAround(Self::new(interval, max_yaw, min_pitch, max_pitch)),
            DEFAULT_DURATION,
            DEFAULT_DURATION,
        )
    }

    /// The behavior's memory requirements: no look target, no gaze cooldown.
    pub fn entry_condition(&self) -> &'static [(MemoryId, MemoryStatus)] {
        LOOK_AROUND
    }

    /// `checkExtraStartConditions`: always.
    pub fn check_extra_start_conditions(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories) -> bool {
        true
    }

    /// `start`: pitch `clamp(E.nextFloat() * range + min, -90, 90)`, yaw
    /// `wrapDegrees(yRot + 2 * E.nextFloat() * maxYaw - maxYaw)`; the look target is the eye
    /// position plus that direction; the gaze cooldown is drawn from `E`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) {
        let yaw = cx.mob.base().yaw;
        let e = cx.mob.e();
        let pitch = (e.next_float() * self.pitch_range + self.min_pitch).clamp(-90.0, 90.0);
        let rotation = wrap_degrees(yaw + 2.0 * e.next_float() * self.max_yaw - self.max_yaw);
        let look = direction_from_rotation(pitch, rotation);
        let eyes = cx.mob.eye_pos();
        let point = Vec3::new(eyes.x + look.x, eyes.y + look.y, eyes.z + look.z);
        memories.set(
            MemoryId::LookTarget,
            MemoryValue::Look(PositionTracker::Point(point)),
        );
        let cooldown = sample_uniform(cx.mob.e(), self.interval.0, self.interval.1);
        memories.set(MemoryId::GazeCooldownTicks, MemoryValue::Int(cooldown));
    }

    /// `canStillUse`: never (it stops in the tick pass of its start tick).
    pub fn can_still_use(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) -> bool {
        false
    }

    /// `tick`: nothing.
    pub fn tick(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) {}

    /// `stop`: nothing.
    pub fn stop(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) {}
}

/// `Vec3.directionFromRotation(xRot, yRot)` with vanilla's float sine table.
pub fn direction_from_rotation(pitch: f32, yaw: f32) -> Vec3 {
    #[allow(clippy::cast_possible_truncation, reason = "vanilla's float constants")]
    const RADIANS: f32 = (std::f64::consts::PI / 180.0) as f32;
    let y = -yaw * RADIANS - std::f32::consts::PI;
    let x = -pitch * RADIANS;
    let y_cos = mth_cos(f64::from(y));
    let y_sin = mth_sin(f64::from(y));
    let x_cos = -mth_cos(f64::from(x));
    let x_sin = mth_sin(f64::from(x));
    Vec3::new(
        f64::from(y_sin * x_cos),
        f64::from(x_sin),
        f64::from(y_cos * x_cos),
    )
}

/// `SetEntityLookTargetSometimes.create([type,] maxDist, interval)` (a one-shot): with no
/// look target, picks the nearest visible entity (of `only_type` when set) within `max_dist`
/// and, when its `L` ticker fires, looks at its eyes.
///
/// The ticker: at 0 it draws the next wait (`interval` sampled from `L`, minus 1) and fails;
/// otherwise it counts down and fires on reaching 0. It only runs when a candidate exists.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SetEntityLookTargetSometimes {
    /// `maxDist`.
    pub max_dist: f32,
    /// The ticker's interval (`UniformInt`, inclusive; vanilla requires `min > 1`).
    pub interval: (i32, i32),
    /// The entity type looked at, `None` for any living entity.
    pub only_type: Option<i32>,
    /// `Ticker.ticksUntilNextStart`.
    pub ticks_until_next_start: i32,
}

const LOOK_SOMETIMES: &[Access] = &[
    Access::Absent(MemoryId::LookTarget),
    Access::Present(MemoryId::NearestVisibleLivingEntities),
];

impl SetEntityLookTargetSometimes {
    /// The one-shot for entities of `only_type` (or any) within `max_dist`, every
    /// `interval` brain ticks at most.
    pub const fn new(only_type: Option<i32>, max_dist: f32, interval: (i32, i32)) -> Self {
        Self {
            max_dist,
            interval,
            only_type,
            ticks_until_next_start: 0,
        }
    }

    /// The node (the armadillo: players, 6, 30..=60).
    pub const fn node(only_type: Option<i32>, max_dist: f32, interval: (i32, i32)) -> BehaviorNode {
        BehaviorNode::OneShot(OneShotKind::SetEntityLookTargetSometimes(Self::new(
            only_type, max_dist, interval,
        )))
    }

    /// The one-shot's trigger: whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) -> bool {
        if !memories.accessors(LOOK_SOMETIMES) {
            return false;
        }
        let max_dist_sqr = f64::from(self.max_dist * self.max_dist);
        let me = cx.mob.base().pos;
        let only_type = self.only_type;
        let Some(target) = memories.find_visible(cx, &mut |facts| {
            only_type.is_none_or(|t| facts.type_id == t)
                && distance_sqr(facts.pos, me) <= max_dist_sqr
        }) else {
            return false;
        };
        if !self.tick_down_and_check(cx) {
            return false;
        }
        memories.set(
            MemoryId::LookTarget,
            MemoryValue::Look(PositionTracker::Entity(target.entity, true)),
        );
        true
    }

    /// `Ticker.tickDownAndCheck(level random)`.
    fn tick_down_and_check(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        if self.ticks_until_next_start == 0 {
            let (min, max) = self.interval;
            self.ticks_until_next_start = cx.mob.l().next_int_bounded(max - min + 1) + min - 1;
            false
        } else {
            self.ticks_until_next_start -= 1;
            self.ticks_until_next_start == 0
        }
    }
}

/// The player entity type (for `only_type`).
pub fn player_type() -> Option<i32> {
    crate::entity::types::type_id("minecraft:player")
}

/// An entity look target with eye tracking (`new EntityTracker(entity, true)`).
pub const fn look_at_entity(entity: EntityRef) -> MemoryValue {
    MemoryValue::Look(PositionTracker::Entity(entity, true))
}
