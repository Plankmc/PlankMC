//! Walk behaviors (M11a design §5 BH): `MoveToTargetSink` (the `L` retry cooldown and the
//! partial step), `SetWalkTargetFromLookTarget` and `BabyFollowAdult` (with Paper's
//! `entity.target` `FOLLOW_LEADER`).

use plank_types::BlockPos;

use super::{
    block_distance_manhattan, block_distance_sqr, bottom_center, closer_than, containing,
    look_target, tracker_block_pos, walk_target,
};
use crate::entity::EntityRef;
use crate::entity::ai::AiCx;
use crate::entity::ai::brain::behavior::{BehaviorKind, BehaviorNode, OneShotKind};
use crate::entity::ai::brain::memory::{
    Access, Memories, MemoryId, MemoryStatus, MemoryValue, PositionTracker, WalkTarget,
};
use crate::entity::ai::path::path::Path;
use crate::entity::ai::random_pos;
use crate::entity::mob::species::{ArmadilloState, Species};
use crate::hooks::{Decision, EntityTarget, TargetReason};
use crate::loot::random::RandomSource;

/// `MoveToTargetSink`'s default timeout bounds.
pub const MOVE_TIMEOUT: (i32, i32) = (150, 250);

/// `MAX_COOLDOWN_BEFORE_RETRYING`.
const MAX_COOLDOWN_BEFORE_RETRYING: i32 = 40;

/// `MoveToTargetSink(minTimeout, maxTimeout)`: walks the navigation to `WALK_TARGET`.
///
/// It starts when a path to the target (or, failing that, a partial step towards it found
/// with `DefaultRandomPos.getPosTowards(10, 7)`) exists and the target is not reached
/// (manhattan block distance within `close_enough`); it keeps `CANT_REACH_WALK_TARGET_SINCE`
/// up to date and repaths when the target block moves more than 2 blocks. A stuck stop sets
/// a retry cooldown of `L.nextInt(40)` start attempts.
///
/// `PATH` holds `true` while it has a path: Plank's memories keep no path value; the path
/// itself lives in the behavior.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MoveToTargetSink {
    /// `remainingCooldown`.
    pub remaining_cooldown: i32,
    /// `path`.
    pub path: Option<Path>,
    /// `lastTargetPos`.
    pub last_target_pos: Option<BlockPos>,
    /// `speedModifier`.
    pub speed: f32,
    /// The armadillo's override: refuses to start (without counting the cooldown down)
    /// while the armadillo is scared (not idle).
    pub refuse_while_scared: bool,
}

const MOVE_ENTRY: &[(MemoryId, MemoryStatus)] = &[
    (MemoryId::CantReachWalkTargetSince, MemoryStatus::Registered),
    (MemoryId::Path, MemoryStatus::ValueAbsent),
    (MemoryId::WalkTarget, MemoryStatus::ValuePresent),
];

impl MoveToTargetSink {
    /// The node: a leaf timing out after `min..=max` ticks (vanilla's default 150, 250).
    pub const fn node(min_timeout: i32, max_timeout: i32) -> BehaviorNode {
        Self::node_with(Self::new(), min_timeout, max_timeout)
    }

    /// The node of `behavior` (for example with [`MoveToTargetSink::refuse_while_scared`]).
    pub const fn node_with(behavior: Self, min_timeout: i32, max_timeout: i32) -> BehaviorNode {
        BehaviorNode::leaf(
            BehaviorKind::MoveToTargetSink(behavior),
            min_timeout,
            max_timeout,
        )
    }

    /// A fresh behavior.
    pub const fn new() -> Self {
        Self {
            remaining_cooldown: 0,
            path: None,
            last_target_pos: None,
            speed: 0.0,
            refuse_while_scared: false,
        }
    }

    /// The behavior's memory requirements: `CANT_REACH_WALK_TARGET_SINCE` registered, no
    /// `PATH`, a `WALK_TARGET`.
    pub fn entry_condition(&self) -> &'static [(MemoryId, MemoryStatus)] {
        MOVE_ENTRY
    }

    /// `checkExtraStartConditions`: counts a retry cooldown down (failing); else starts when
    /// the target is not reached and a path is computed. On failure the walk target is
    /// forgotten (and the can't-reach time too when reached).
    pub fn check_extra_start_conditions(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
    ) -> bool {
        if self.refuse_while_scared && is_scared_armadillo(cx) {
            return false;
        }
        if self.remaining_cooldown > 0 {
            self.remaining_cooldown -= 1;
            return false;
        }
        let Some(walk) = walk_target(memories) else {
            return false;
        };
        let reached = reached_target(cx, &walk);
        let time = cx.mob.game_time();
        if !reached && self.try_compute_path(cx, memories, &walk, time) {
            self.last_target_pos = tracker_block_pos(cx.mob, &walk.target);
            return true;
        }
        memories.erase(MemoryId::WalkTarget);
        if reached {
            memories.erase(MemoryId::CantReachWalkTargetSince);
        }
        false
    }

    /// `start`: remembers the path and moves the navigation along it.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) {
        memories.set_optional(
            MemoryId::Path,
            self.path.as_ref().map(|_| MemoryValue::Bool(true)),
        );
        cx.nav
            .move_to_path(cx.mob, self.path.clone(), f64::from(self.speed));
    }

    /// `canStillUse`: with a path and a last target, the navigation is not done, the walk
    /// target is there, not reached and not a spectator.
    pub fn can_still_use(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
        _: i64,
    ) -> bool {
        if self.path.is_none() || self.last_target_pos.is_none() {
            return false;
        }
        let Some(walk) = walk_target(memories) else {
            return false;
        };
        let spectator = match walk.target {
            PositionTracker::Entity(entity, _) => {
                cx.mob.living(entity).is_some_and(|facts| facts.spectator)
            }
            _ => false,
        };
        !cx.nav.is_done() && !reached_target(cx, &walk) && !spectator
    }

    /// `tick`: follows the navigation's path into `PATH`; repaths (and restarts) when the
    /// target block moved more than 2 blocks from the last one.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {
        let new_path = cx.nav.path().cloned();
        if self.path != new_path {
            self.path.clone_from(&new_path);
            memories.set_optional(
                MemoryId::Path,
                new_path.as_ref().map(|_| MemoryValue::Bool(true)),
            );
        }
        let (Some(_), Some(last)) = (new_path, self.last_target_pos) else {
            return;
        };
        let Some(walk) = walk_target(memories) else {
            return;
        };
        let Some(target) = tracker_block_pos(cx.mob, &walk.target) else {
            return;
        };
        if block_distance_sqr(target, last) > 4.0
            && self.try_compute_path(cx, memories, &walk, cx.mob.game_time())
        {
            self.last_target_pos = Some(target);
            self.start(cx, memories, time);
        }
    }

    /// `stop`: a stuck stop short of the target draws the retry cooldown from `L`; then the
    /// navigation stops and the walk target and path are forgotten.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) {
        // Draw order matters: the retry cooldown is drawn before the navigation
        // stop below, and only when a walk target is present, not yet reached
        // and the navigation is stuck; the three tests run in that order.
        let mut retry_cooldown = || {
            let current_walk = walk_target(memories)?;
            if reached_target(cx, &current_walk) || !cx.nav.is_stuck() {
                return None;
            }
            Some(cx.mob.l().next_int_bounded(MAX_COOLDOWN_BEFORE_RETRYING))
        };
        if let Some(cooldown) = retry_cooldown() {
            self.remaining_cooldown = cooldown;
        }
        cx.nav.stop();
        memories.erase(MemoryId::WalkTarget);
        memories.erase(MemoryId::Path);
        self.path = None;
    }

    /// `tryComputePath`: a path to the target block (reach 0) and the speed; updates
    /// `CANT_REACH_WALK_TARGET_SINCE`; without a path tries a partial step towards the target.
    fn try_compute_path(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
        walk: &WalkTarget,
        time: i64,
    ) -> bool {
        let Some(target) = tracker_block_pos(cx.mob, &walk.target) else {
            self.path = None;
            return false;
        };
        self.path = cx.nav.create_path_to_pos(cx.mob, target, 0);
        self.speed = walk.speed;
        if reached_target(cx, walk) {
            memories.erase(MemoryId::CantReachWalkTargetSince);
            return false;
        }
        if self.path.as_ref().is_some_and(|path| path.reached) {
            memories.erase(MemoryId::CantReachWalkTargetSince);
        } else if !memories.has(MemoryId::CantReachWalkTargetSince) {
            memories.set(MemoryId::CantReachWalkTargetSince, MemoryValue::Long(time));
        }
        if self.path.is_some() {
            return true;
        }
        let towards = bottom_center(target);
        let max_angle = f64::from(std::f32::consts::FRAC_PI_2);
        let Some(step) =
            random_pos::default_pos_towards(cx.mob, &*cx.nav, 10, 7, towards, max_angle)
        else {
            return false;
        };
        self.path = cx.nav.create_path_to_pos(cx.mob, containing(step), 0);
        self.path.is_some()
    }
}

/// `reachedTarget`: the target block within `close_enough` (manhattan) of the mob's block.
/// A target whose entity is gone is not reached.
fn reached_target(cx: &AiCx<'_, '_>, walk: &WalkTarget) -> bool {
    tracker_block_pos(cx.mob, &walk.target).is_some_and(|target| {
        block_distance_manhattan(target, cx.mob.base().block_pos()) <= walk.close_enough
    })
}

/// `armadillo.isScared()`: an armadillo whose state is not idle.
fn is_scared_armadillo(cx: &AiCx<'_, '_>) -> bool {
    matches!(&cx.mob.mob().species, Species::Armadillo(data) if data.state != ArmadilloState::Idle)
}

/// `SetWalkTargetFromLookTarget.create(speed, closeEnough)` (a one-shot): with no walk target
/// and a look target, walks to the look target.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SetWalkTargetFromLookTarget {
    /// The speed modifier.
    pub speed: f32,
    /// The close-enough distance.
    pub close_enough: i32,
}

const FROM_LOOK: &[Access] = &[
    Access::Absent(MemoryId::WalkTarget),
    Access::Present(MemoryId::LookTarget),
];

impl SetWalkTargetFromLookTarget {
    /// The one-shot.
    pub const fn new(speed: f32, close_enough: i32) -> Self {
        Self {
            speed,
            close_enough,
        }
    }

    /// The node.
    pub const fn node(speed: f32, close_enough: i32) -> BehaviorNode {
        BehaviorNode::OneShot(OneShotKind::SetWalkTargetFromLookTarget(Self::new(
            speed,
            close_enough,
        )))
    }

    /// The one-shot's trigger: whether it ran.
    pub fn trigger(&mut self, _: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) -> bool {
        if !memories.accessors(FROM_LOOK) {
            return false;
        }
        let Some(look) = look_target(memories) else {
            return false;
        };
        memories.set(
            MemoryId::WalkTarget,
            MemoryValue::WalkTarget(WalkTarget {
                target: look,
                speed: self.speed,
                close_enough: self.close_enough,
            }),
        );
        true
    }
}

/// `BabyFollowAdult.create(UniformInt.of(min, max), speed)` (a one-shot): a baby whose
/// nearest visible adult is closer than `max + 1` but not closer than `min` walks to it
/// (close enough `min - 1`) and looks at it. Paper asks `entity.target` (`FOLLOW_LEADER`)
/// first: a cancel fails the one-shot, no target forgets the walk target and succeeds, another
/// entity is followed instead.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BabyFollowAdult {
    /// The follow range bounds (`UniformInt`, inclusive).
    pub follow_range: (i32, i32),
    /// The speed modifier.
    pub speed: f32,
}

const FOLLOW_ADULT: &[Access] = &[
    Access::Present(MemoryId::NearestVisibleAdult),
    Access::Registered(MemoryId::LookTarget),
    Access::Absent(MemoryId::WalkTarget),
];

impl BabyFollowAdult {
    /// The one-shot.
    pub const fn new(follow_range: (i32, i32), speed: f32) -> Self {
        Self {
            follow_range,
            speed,
        }
    }

    /// The node (the armadillo: 5..=16, 1.25).
    pub const fn node(follow_range: (i32, i32), speed: f32) -> BehaviorNode {
        BehaviorNode::OneShot(OneShotKind::BabyFollowAdult(Self::new(follow_range, speed)))
    }

    /// The one-shot's trigger: whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) -> bool {
        if !memories.accessors(FOLLOW_ADULT) || !cx.mob.mob().is_baby() {
            return false;
        }
        let Some(adult) = memories.entity(MemoryId::NearestVisibleAdult) else {
            return false;
        };
        let Some(facts) = cx.mob.living(adult) else {
            return false;
        };
        let (min, max) = self.follow_range;
        let me = cx.mob.base().pos;
        if !closer_than(me, facts.pos, f64::from(max + 1))
            || closer_than(me, facts.pos, f64::from(min))
        {
            return false;
        }
        let adult = match follow_leader(cx, adult) {
            Decision::Allow => adult,
            Decision::Cancel => return false,
            Decision::Modify(None) => {
                memories.erase(MemoryId::WalkTarget);
                return true;
            }
            Decision::Modify(Some(other)) => {
                if cx.mob.living(other).is_none() {
                    return false;
                }
                other
            }
        };
        memories.set(
            MemoryId::LookTarget,
            MemoryValue::Look(PositionTracker::Entity(adult, true)),
        );
        memories.set(
            MemoryId::WalkTarget,
            MemoryValue::WalkTarget(WalkTarget {
                target: PositionTracker::Entity(adult, false),
                speed: self.speed,
                close_enough: min - 1,
            }),
        );
        true
    }
}

/// Paper's `EntityTargetLivingEntityEvent` (`FOLLOW_LEADER`) of the baby towards `adult`
/// (`entity.target`; the mob's own target does not change, so no post-event).
fn follow_leader(cx: &mut AiCx<'_, '_>, adult: EntityRef) -> Decision<Option<EntityRef>> {
    let entity = cx.mob.id;
    let hooks = cx.mob.hooks();
    let scope = cx.mob.world.context_ref().hook_scope();
    hooks.ask(|hooks| {
        hooks.entity_target(
            scope,
            &EntityTarget {
                entity,
                target: Some(adult),
                reason: TargetReason::FollowLeader,
            },
        )
    })
}
