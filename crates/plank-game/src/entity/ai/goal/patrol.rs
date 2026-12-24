//! `PatrollingMonster.LongDistancePatrolGoal` (M11c1 IP): a patrol walks towards its patrol
//! target, the leader first.
//!
//! - **`canUse`** (and `canContinueToUse`): the mob is patrolling, has no target, carries no
//!   controlling passenger, has a patrol target, and the game time has reached the cooldown
//!   (−1 at first). No draws.
//! - **`tick`** (not every tick): only while the navigation is done. The companions are the
//!   other patrolling monsters (the raiders) in the mob's box grown by 16. Without companions a
//!   patrolling mob stops patrolling. A leader within 10 blocks of its target's centre picks a
//!   new target ([`find_patrol_target`]: `E.nextInt(1000)` twice, up to 500 blocks away on
//!   each axis). Otherwise the mob aims at the target's bottom centre swung sideways (the
//!   offset from the target turned by `yRot(90)`, which vanilla passes as radians, scaled by
//!   0.4), 10 blocks along that direction, at the `MOTION_BLOCKING_NO_LEAVES` height there,
//!   and walks (the leader at 0.595, the others at 0.7). A failed path walks to a random spot
//!   within 8 blocks (`E.nextInt(16)` twice) and sets a 200-tick cooldown; a leader's
//!   successful path becomes every companion's patrol target (which also makes them patrol).

use plank_types::{BlockPos, ChunkPos, Vec3};
use plank_world::HeightmapKind;

use super::{Flags, MOVE};
use crate::entity::EntityKind;
use crate::entity::ai::AiCx;
use crate::entity::mob::MobCtx;
use crate::entity::mob::species::RaiderData;
use crate::util::java_random::JavaRandom;
use crate::util::mth::{cos, sin};
use crate::world::BlockWorld;

/// The followers' speed modifier (`speedModifier`).
pub const FOLLOWER_SPEED: f64 = 0.7;
/// The leader's speed modifier (`leaderSpeedModifier`).
pub const LEADER_SPEED: f64 = 0.595;
/// `NAVIGATION_FAILED_COOLDOWN`.
const NAVIGATION_FAILED_COOLDOWN: i64 = 200;

/// `LongDistancePatrolGoal`.
#[derive(Debug, Clone, PartialEq)]
pub struct PatrolGoal {
    /// The followers' speed modifier.
    pub speed: f64,
    /// The leader's speed modifier.
    pub leader_speed: f64,
    /// `cooldownUntil`: the game time the goal may start again.
    pub cooldown_until: i64,
}

impl Default for PatrolGoal {
    fn default() -> Self {
        Self::new(FOLLOWER_SPEED)
    }
}

impl PatrolGoal {
    /// The goal with the followers' speed `speed` and the leader's [`LEADER_SPEED`]
    /// (`PatrollingMonster` registers it with 0.7).
    pub const fn new(speed: f64) -> Self {
        Self {
            speed,
            leader_speed: LEADER_SPEED,
            cooldown_until: -1,
        }
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        let _ = self;
        MOVE
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        let _ = self;
        "LongDistancePatrolGoal"
    }

    /// `canUse`: see the module documentation.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let Some(raider) = raider(cx.mob) else {
            return false;
        };
        let cooling = cx.mob.game_time() < self.cooldown_until;
        raider.patrolling
            && cx.mob.target().is_none()
            && crate::entity::mount::controlling_passenger(cx.mob.world.as_dyn(), cx.mob.id)
                .is_none()
            && raider.patrol_target.is_some()
            && !cooling
    }

    /// `canContinueToUse`: `canUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.can_use(cx)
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

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        let _ = (self, cx);
    }

    /// `tick`: see the module documentation.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        if !cx.nav.is_done() {
            return;
        }
        let Some(raider) = raider(cx.mob) else {
            return;
        };
        let leader = raider.patrol_leader;
        let companions = companions(cx.mob);
        let pos = cx.mob.base().pos;
        if raider.patrolling && companions.is_empty() {
            if let Some(data) = raider_mut(cx.mob) {
                data.patrolling = false;
            }
            return;
        }
        let Some(target) = raider.patrol_target else {
            return;
        };
        if leader && closer_to_center(target, pos, 10.0) {
            let block = cx.mob.base().block_pos();
            let found = find_patrol_target(block, cx.mob.e());
            if let Some(data) = raider_mut(cx.mob) {
                data.patrol_target = Some(found);
                data.patrolling = true;
            }
            return;
        }
        let path_target = step_towards(cx.mob.world.as_dyn(), pos, target);
        let speed = if leader {
            self.leader_speed
        } else {
            self.speed
        };
        let moved = cx.nav.move_to_pos(
            cx.mob,
            f64::from(path_target.x),
            f64::from(path_target.y),
            f64::from(path_target.z),
            speed,
        );
        if !moved {
            self.move_randomly(cx);
            self.cooldown_until = cx.mob.game_time() + NAVIGATION_FAILED_COOLDOWN;
        } else if leader {
            for companion in companions {
                set_patrol_target(cx.mob.world, companion, path_target);
            }
        }
    }

    /// `moveRandomly`: a walk to the `MOTION_BLOCKING_NO_LEAVES` height of a random column
    /// within 8 blocks.
    fn move_randomly(&self, cx: &mut AiCx<'_, '_>) {
        let block = cx.mob.base().block_pos();
        let dx = -8 + cx.mob.e().next_int(16);
        let dz = -8 + cx.mob.e().next_int(16);
        let (x, z) = (block.x + dx, block.z + dz);
        let y = motion_blocking_no_leaves(cx.mob.world.as_dyn(), x, z);
        let _ = cx
            .nav
            .move_to_pos(cx.mob, f64::from(x), f64::from(y), f64::from(z), self.speed);
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        let _ = self;
        false
    }
}

/// The patrol fields of the mob in `cx`, `None` for a mob that is not a patrolling monster.
fn raider(mob: &MobCtx<'_>) -> Option<RaiderData> {
    mob.mob().species.raider().copied()
}

/// The patrol fields of the mob in `cx`, mutable.
fn raider_mut<'a>(mob: &'a mut MobCtx<'_>) -> Option<&'a mut RaiderData> {
    mob.mob_mut().species.raider_mut()
}

/// `findPatrolCompanions`: the other patrolling monsters that may join a patrol (every raider
/// without an active raid, `Raider.canJoinPatrol`) in the mob's box grown by 16.
fn companions(mob: &MobCtx<'_>) -> Vec<i32> {
    let me = mob.id;
    let aabb = super::target::inflate(mob.base().bounding_box(), 16.0, 16.0, 16.0);
    mob.world
        .context_ref()
        .entities
        .entities_in(&aabb, |entity| {
            entity.base.id != me
                && entity.base.removal.is_none()
                && matches!(&entity.kind, EntityKind::Mob(m) if m.species.raider().is_some())
                && !crate::village::raid_raider::has_active_raid(
                    mob.world.as_dyn(),
                    entity.base.uuid,
                )
        })
}

/// `setPatrolTarget(target)` of the stored patrolling monster `id`: the target, and patrolling.
pub fn set_patrol_target(world: &mut dyn BlockWorld, id: i32, target: BlockPos) {
    if let Some(entity) = world.context().entities.get_mut(id)
        && let EntityKind::Mob(mob) = &mut entity.kind
        && let Some(data) = mob.species.raider_mut()
    {
        data.patrol_target = Some(target);
        data.patrolling = true;
    }
}

/// `findPatrolTarget`: `from` moved by `−500 + E.nextInt(1000)` on X, then on Z.
pub fn find_patrol_target(from: BlockPos, e: &mut JavaRandom) -> BlockPos {
    let dx = -500 + e.next_int(1000);
    let dz = -500 + e.next_int(1000);
    BlockPos::new(from.x + dx, from.y, from.z + dz)
}

/// `BlockPos.closerToCenterThan(pos, distance)`: the squared distance from the block's centre
/// below `distance²`.
fn closer_to_center(block: BlockPos, pos: Vec3, distance: f64) -> bool {
    let dx = f64::from(block.x) + 0.5 - pos.x;
    let dy = f64::from(block.y) + 0.5 - pos.y;
    let dz = f64::from(block.z) + 0.5 - pos.z;
    dx * dx + dy * dy + dz * dz < distance * distance
}

/// The block the patrol walks to next from `pos` towards `target` (see the module
/// documentation).
pub fn step_towards(world: &dyn BlockWorld, pos: Vec3, target: BlockPos) -> BlockPos {
    let goal = Vec3::new(
        f64::from(target.x) + 0.5,
        f64::from(target.y),
        f64::from(target.z) + 0.5,
    );
    let offset = Vec3::new(pos.x - goal.x, pos.y - goal.y, pos.z - goal.z);
    // `Vec3.yRot(90.0F)`: the angle is radians.
    let (cos, sin) = (f64::from(cos(90.0_f32)), f64::from(sin(90.0_f32)));
    let turned = Vec3::new(
        offset.x * cos + offset.z * sin,
        offset.y,
        offset.z * cos - offset.x * sin,
    );
    let swung = Vec3::new(
        turned.x * 0.4 + goal.x,
        turned.y * 0.4 + goal.y,
        turned.z * 0.4 + goal.z,
    );
    let towards = normalize(Vec3::new(swung.x - pos.x, swung.y - pos.y, swung.z - pos.z));
    let at = Vec3::new(
        towards.x * 10.0 + pos.x,
        towards.y * 10.0 + pos.y,
        towards.z * 10.0 + pos.z,
    );
    #[allow(
        clippy::cast_possible_truncation,
        reason = "Mth.floor of a block coordinate"
    )]
    let (x, z) = (at.x.floor() as i32, at.z.floor() as i32);
    BlockPos::new(x, motion_blocking_no_leaves(world, x, z), z)
}

/// `Vec3.normalize`: zero below a length of 1.0E-5.
fn normalize(v: Vec3) -> Vec3 {
    let length = (v.x * v.x + v.y * v.y + v.z * v.z).sqrt();
    if length < 1.0e-5 {
        Vec3::ZERO
    } else {
        Vec3::new(v.x / length, v.y / length, v.z / length)
    }
}

/// `getHeight(MOTION_BLOCKING_NO_LEAVES, x, z)` (`getHeightmapPos`'s Y): the Y above the
/// column's highest motion-blocking block that is not leaves; the sea level plus one outside
/// the world border, the bottom of the world in a missing chunk.
pub fn motion_blocking_no_leaves(world: &dyn BlockWorld, x: i32, z: i32) -> i32 {
    if !world
        .world_border()
        .is_within_bounds(f64::from(x), f64::from(z))
    {
        return world.context_ref().environment.sea_level + 1;
    }
    let Some(chunk) = world.chunk_at(ChunkPos::new(x >> 4, z >> 4)) else {
        return world.min_y();
    };
    #[allow(clippy::cast_sign_loss, reason = "masked to 0..256")]
    let index = ((x & 15) | ((z & 15) << 4)) as usize;
    let kind = HeightmapKind::MotionBlockingNoLeaves;
    let stored = match chunk.heightmaps().get(kind) {
        Some(map) if !chunk.heightmaps_stale() => map.get(index),
        _ => chunk.primed_heightmap(kind).get(index),
    };
    chunk.min_y() + i32::try_from(stored).unwrap_or(0)
}
