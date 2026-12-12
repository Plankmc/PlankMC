//! The behavior library (M11a design §5 BH): the generic behaviors of the reference brain
//! mobs, general enough for M11c and M11d. The dispatch is in `brain::behavior` (SK).
//!
//! How a brain spec uses them: every behavior has a `node(..)` constructor that returns the
//! [`BehaviorNode`](super::behavior::BehaviorNode) with vanilla's durations (a timed leaf) or
//! the one-shot. Timed leaves get the brain's memories, not the brain (design, SK
//! deviations); the shared helpers here read position trackers and walk and look targets the
//! way vanilla's `PositionTracker` does.
//!
//! Known gaps: the navigator seam has no `isStuck`, so `MoveToTargetSink` never draws its
//! retry cooldown; trackers never target an entity's eye block (`targetEyeHeight`); the
//! armadillo's roll-out at the start of its panic is not done here (it needs the armadillo's
//! `rollOut`); `RandomStroll` covers the land variants only.
//!
//! Random sources (design D5): durations, the `DoNothing` duration, the
//! `SetEntityLookTargetSometimes` ticker and the `MoveToTargetSink` retry cooldown draw from
//! `L`; every other behavior draw (swim jumps, look-around angles, the breeding delay) from
//! `E`.

pub mod cooldown;
pub mod idle;
pub mod look;
pub mod love;
pub mod panic;
pub mod stroll;
pub mod swim;
pub mod temptation;
pub mod villager;
pub mod villager_breed;
pub mod villager_daily;
pub mod villager_farm;
pub mod villager_job;
pub mod villager_raid;
pub mod villager_social;
pub mod walk;

// M11d FR: the frog's and tadpole's own behaviors.
pub mod frog;

// M11d AL: the allay's deposit behaviors.
pub mod allay;
// M11d SN: the sniffer's own behaviors.
pub mod sniffer;

// M11d GT: the goat's own behaviors.
pub mod goat;

// M11d CG: the copper golem's item transport between containers.
pub mod copper_golem;

// M11c1 SK: the shared combat behaviors (implemented) and the stubs of HG, PG and MR.
pub mod anger;
pub mod avoid;
pub mod back_up;
pub mod charge;
pub mod combat;
pub mod crossbow_attack;
pub mod door;
pub mod interact;
pub mod items;
pub mod memory_ops;
pub mod passive;
pub mod ride;
pub mod spear;

#[cfg(test)]
mod tests;

use plank_types::{BlockPos, Vec3};

use super::Brain;
use super::memory::{Memories, MemoryId, MemoryValue, PositionTracker, WalkTarget};
use crate::entity::EntityRef;
use crate::entity::ai::AiCx;
use crate::entity::mob::MobCtx;
use crate::util::java_random::JavaRandom;

/// The duration of a leaf whose `timedOut` is always false (`CountDownCooldownTicks`,
/// `FollowTemptation`): `min == max`, so the start still makes vanilla's single `L` draw
/// (`nextInt(1)`) and the end lies decades of game time ahead.
pub const NO_TIMEOUT: i32 = i32::MAX - 1;

impl Brain {
    /// Draws every sensor's first delay again from `e`, in sensor list order
    /// (`Sensor.randomlyDelayStart`, design D5). For constructors that build the brain
    /// without the entity random: call it at the constructor's brain draw slot (after the
    /// yaw, before the species fields), and after a `Brain` key is read from NBT.
    pub fn delay_sensors(&mut self, e: &mut JavaRandom) {
        for sensor in &mut self.sensors {
            sensor.time_to_tick = i64::from(e.next_int(sensor.kind.scan_rate()));
        }
    }
}

/// `BlockPos.containing(v)`: the floored position.
#[allow(
    clippy::cast_possible_truncation,
    reason = "saturating, like Java's Mth.floor"
)]
pub fn containing(v: Vec3) -> BlockPos {
    BlockPos::new(v.x.floor() as i32, v.y.floor() as i32, v.z.floor() as i32)
}

/// `Vec3.atBottomCenterOf(pos)`.
pub fn bottom_center(pos: BlockPos) -> Vec3 {
    Vec3::new(
        f64::from(pos.x) + 0.5,
        f64::from(pos.y),
        f64::from(pos.z) + 0.5,
    )
}

/// The squared distance of two points (`distanceToSqr`).
pub fn distance_sqr(a: Vec3, b: Vec3) -> f64 {
    let (dx, dy, dz) = (a.x - b.x, a.y - b.y, a.z - b.z);
    dx * dx + dy * dy + dz * dz
}

/// `Entity.closerThan(other, distance)`: the squared distance below `distance²`.
pub fn closer_than(a: Vec3, b: Vec3, distance: f64) -> bool {
    distance_sqr(a, b) < distance * distance
}

/// `Vec3i.distSqr` of two block positions.
pub fn block_distance_sqr(a: BlockPos, b: BlockPos) -> f64 {
    let (dx, dy, dz) = (
        f64::from(a.x - b.x),
        f64::from(a.y - b.y),
        f64::from(a.z - b.z),
    );
    dx * dx + dy * dy + dz * dz
}

/// `Vec3i.distManhattan` of two block positions.
pub fn block_distance_manhattan(a: BlockPos, b: BlockPos) -> i32 {
    (a.x - b.x).abs() + (a.y - b.y).abs() + (a.z - b.z).abs()
}

/// `UniformInt.of(min, max).sample(random)` on the entity random: `nextInt(max − min + 1) +
/// min`.
pub fn sample_uniform(e: &mut JavaRandom, min: i32, max: i32) -> i32 {
    e.next_int(max - min + 1) + min
}

/// `PositionTracker.currentPosition`: a block's centre, a point, or an entity's feet (its
/// eyes with `trackEyeHeight`); `None` when the entity is gone.
pub fn tracker_position(mob: &MobCtx<'_>, tracker: &PositionTracker) -> Option<Vec3> {
    match *tracker {
        PositionTracker::Block(pos) => Some(Vec3::new(
            f64::from(pos.x) + 0.5,
            f64::from(pos.y) + 0.5,
            f64::from(pos.z) + 0.5,
        )),
        PositionTracker::Point(point) => Some(point),
        PositionTracker::Entity(entity, eyes) => mob
            .living(entity)
            .map(|facts| if eyes { facts.eye_pos } else { facts.pos }),
    }
}

/// `PositionTracker.currentBlockPosition`: the block, the block holding the point, or the
/// entity's block (Plank's trackers never target the eye block); `None` when the entity is
/// gone.
pub fn tracker_block_pos(mob: &MobCtx<'_>, tracker: &PositionTracker) -> Option<BlockPos> {
    match *tracker {
        PositionTracker::Block(pos) => Some(pos),
        PositionTracker::Point(point) => Some(containing(point)),
        PositionTracker::Entity(entity, _) => mob.living(entity).map(|facts| containing(facts.pos)),
    }
}

/// `PositionTracker.isVisibleBy(body)`: blocks and points always; a living entity when alive
/// and in the body's `NEAREST_VISIBLE_LIVING_ENTITIES` (`BehaviorUtils.entityIsVisible`).
pub fn tracker_visible(
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
    tracker: &PositionTracker,
) -> bool {
    match *tracker {
        PositionTracker::Block(_) | PositionTracker::Point(_) => true,
        PositionTracker::Entity(entity, _) => {
            cx.mob.living(entity).is_some_and(|facts| facts.alive)
                && memories.contains_visible(cx, entity)
        }
    }
}

/// The walk target, if any.
pub fn walk_target(memories: &Memories) -> Option<WalkTarget> {
    match memories.get(MemoryId::WalkTarget) {
        Some(MemoryValue::WalkTarget(target)) => Some(*target),
        _ => None,
    }
}

/// The look target, if any.
pub fn look_target(memories: &Memories) -> Option<PositionTracker> {
    match memories.get(MemoryId::LookTarget) {
        Some(MemoryValue::Look(target)) => Some(*target),
        _ => None,
    }
}

/// `new WalkTarget(Vec3 pos, speed, closeEnough)`: a block tracker on the block holding
/// `pos`.
pub fn walk_to_point(pos: Vec3, speed: f32, close_enough: i32) -> MemoryValue {
    MemoryValue::WalkTarget(WalkTarget {
        target: PositionTracker::Block(containing(pos)),
        speed,
        close_enough,
    })
}

/// `BehaviorUtils.setWalkAndLookTargetMemories(walker, target, speed, closeEnough)` on one
/// brain's memories.
pub fn set_walk_and_look(
    memories: &mut Memories,
    target: PositionTracker,
    speed: f32,
    close_enough: i32,
) {
    memories.set(MemoryId::LookTarget, MemoryValue::Look(target));
    memories.set(
        MemoryId::WalkTarget,
        MemoryValue::WalkTarget(WalkTarget {
            target,
            speed,
            close_enough,
        }),
    );
}

/// `isPanicking()` of another mob: its brain's `IS_PANICKING` when the brain is alive, else
/// a running `PanicGoal`. `false` for players and mobs whose AI is not reachable.
pub fn other_is_panicking(cx: &mut AiCx<'_, '_>, entity: EntityRef) -> bool {
    let EntityRef::Stored(id) = entity else {
        return false;
    };
    cx.mob
        .with_other_ai(id, |ai, _| match ai.brain.as_deref() {
            Some(brain) if !brain.is_dead() => brain.memories.has(MemoryId::IsPanicking),
            _ => ai
                .goals
                .running()
                .any(|(_, goal)| matches!(goal, crate::entity::ai::goal::GoalKind::Panic(_))),
        })
        .unwrap_or(false)
}

/// Runs `f` on the memories of another mob's brain (`partner.getBrain()`); nothing when it
/// is not a mob, has no brain or its AI is detached.
pub fn with_other_memories(
    cx: &mut AiCx<'_, '_>,
    entity: EntityRef,
    f: impl FnOnce(&mut Memories),
) {
    if let EntityRef::Stored(id) = entity {
        cx.mob.with_other_ai(id, |ai, _| {
            if let Some(brain) = ai.brain.as_deref_mut() {
                f(&mut brain.memories);
            }
        });
    }
}

/// The mob's position.
pub fn mob_pos(cx: &AiCx<'_, '_>) -> Vec3 {
    cx.mob.base().pos
}
