//! What the four M11b fish share (FI): `WaterAnimal`, `AbstractFish`, `AbstractSchoolingFish`
//! and `Bucketable`. The species files ([`super::cod`], [`super::salmon`],
//! [`super::pufferfish`], [`super::tropical_fish`]) add their sounds, finalize draws and own
//! mechanics.
//!
//! **Goals** (insertion order): panic 1.25 (0), avoid players within 8 at 1.6 / 1.4 (2), the
//! fish swim (4: a random swimmable position every `E.nextInt(20) == 0` when idle for less
//! than 100 ticks and not following a leader), then for schooling fish the flock follow (5).
//! The flock follow draws its first start delay in the constructor
//! (`reducedTickDelay(200 + E.nextInt(200) % 20)`, [`constructor_draws`]).
//!
//! **Schooling** (`AbstractSchoolingFish`): a fish leads a school (`schoolSize`, itself
//! included) or follows a live leader. A fish with no followers that is not following counts
//! its start delay down; at 0 it draws a new delay and takes the fish of its type within 8
//! blocks that may be followed or follow nobody: the first that may be followed (followers,
//! room left) leads, else itself, and the non-followers in query order join it up to the
//! school's maximum (the leader counts toward the limit when it is in the list). A follower
//! paths to its leader every 5 ticks while within 11 blocks; leaving the range or the goal
//! stops following. After its tick a leader with followers draws `L.nextInt(200)` and on 1
//! resets its school to 1 when no other fish of its type is within 8 blocks. A natural group's
//! first fish leads the rest (`SchoolSpawnGroupData`).
//!
//! **Movement**: `FishMoveControl` (a lift of 0.005 with the eyes in water; with a wanted
//! position and a running navigation the speed eases toward `speedModifier × speed` by
//! 0.125, the vertical motion gains `speed × dy / d × 0.1` and the yaw turns by at most 90°,
//! the body following; otherwise the speed is 0), `travelInWater` (0.01 of the input, the
//! move, ×0.9, and −0.005 a tick without a target; no water drag rules, no climb out), and
//! the flop: out of water on the ground after a vertical collision, `aiStep` first adds
//! `((E.f × 2 − 1) × 0.05, 0.4, (E.f × 2 − 1) × 0.05)`, leaves the ground, syncs the motion
//! and plays the species' flop sound (`makeSound`: two more `E` draws for the pitch).
//!
//! **Air** (`WaterAnimal.handleAirSupply`, after the base tick): out of water a live fish
//! has one less air than before the tick, and at −20 the air resets to 0 with 2 `drown`
//! damage (Paper's `DRYOUT` cause; no drown particles); in water the air is full. Fish are not
//! pushed by flowing water, their ambient interval is 120 and they give 1 to 3 experience.
//!
//! **Buckets** (`Bucketable`): a water bucket on a live fish asks Paper's
//! `player.bucket_entity` hook (a cancel fails and keeps everything), then plays the pickup
//! sound, and the fish leaves the level (cause `PICKUP`); the hand takes
//! [`bucket_stack`]: the bucket item with `bucket_entity_data` (`NoAI`, `Silent`, `NoGravity`,
//! `Glowing`, `Invulnerable`, `PersistenceRequired` when set, and `Health`), the custom name
//! and the species' components. Emptying a fish bucket spawns the fish with
//! [`load_from_bucket`] and `FromBucket` set. A fish from a bucket never despawns and is
//! persistent; a named fish never despawns far away.
//!
//! Known difference: Paper's `PlayerBucketEntityEvent` cannot replace the bucket item.

use plank_data::shapes::Aabb;
use std::sync::Arc;

use plank_items::components::nbt::CustomData;
use plank_items::components::text::{Text, decode_component, text_to_nbt};
use plank_items::components::{ComponentType, ComponentValue};
use plank_items::ops::NbtOps;
use plank_items::{ItemId, ItemStack};
use plank_nbt::Compound;
use plank_types::{BlockPos, Vec3};

use super::super::spawn::{SchoolGroup, SpawnGroupData};
use super::super::species::{School, Species};
use super::super::{Mob, MobCtx};
use crate::entity::ai::control::{MoveControl, MoveOperation, rotlerp};
use crate::entity::ai::goal::animal::PanicGoal;
use crate::entity::ai::goal::movement::AvoidEntityGoal;
use crate::entity::ai::goal::target::EntityClass;
use crate::entity::ai::goal::{Flags, GoalKind, MOVE, adjusted_tick_delay, reduced_tick_delay};
use crate::entity::ai::path::types::{PathMode, is_pathfindable};
use crate::entity::ai::{AiCx, MobAi, Navigator, random_pos};
use crate::entity::data::{DataValue, SynchedData, index};
use crate::entity::{Entity, EntityKind, EntityRef, RemovalReason};
use crate::hooks::{BucketEntity, Decision, ItemRef, UnleashReason};
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::{InteractionResult, SwingSource};
use crate::loot::random::RandomSource;
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;

/// `AbstractFish.getMaxSpawnClusterSize`.
pub const MAX_SPAWN_CLUSTER: i32 = 8;
/// `FollowFlockLeaderGoal`'s range to the leader, squared.
const LEADER_RANGE_SQR: f64 = 121.0;

// =============================================================================================
// Species facts
// =============================================================================================

/// One of the four fish.
pub const fn is_fish(species: &Species) -> bool {
    matches!(
        species,
        Species::Cod(_) | Species::Salmon(_) | Species::Pufferfish(_) | Species::TropicalFish(_)
    )
}

/// Whether the species' `travelInWater` is the fish's (`AbstractFish`): the four fish and
/// the tadpole, which extends `AbstractFish` and keeps its travel (its move control is the
/// smooth swimming one instead of `FishMoveControl`).
pub const fn travels_like_fish(species: &Species) -> bool {
    matches!(species, Species::Tadpole(_)) || is_fish(species)
}

/// The species' scale of its type's box: the salmon's size, the pufferfish's puff (0.5, 0.7,
/// else 1); 1 for anything else.
pub fn dimension_scale(species: &Species) -> f32 {
    match species {
        Species::Salmon(salmon) => salmon.size.scale(),
        Species::Pufferfish(puffer) => super::pufferfish::scale(puffer.puff_state),
        _ => 1.0,
    }
}

/// `getMaxSchoolSize`: 5 for a salmon, 8 for the other schooling fish.
pub const fn max_school_size(species: &Species) -> i32 {
    match species {
        Species::Salmon(_) => 5,
        _ => MAX_SPAWN_CLUSTER,
    }
}

/// `getMaxSpawnClusterSize` of a fish (`None` for another species: the mob's 4): a schooling
/// fish's school maximum, a pufferfish's 8.
pub const fn max_spawn_cluster_size(species: &Species) -> Option<i32> {
    match species {
        Species::Cod(_) | Species::Salmon(_) | Species::TropicalFish(_) => {
            Some(max_school_size(species))
        }
        Species::Pufferfish(_) => Some(MAX_SPAWN_CLUSTER),
        _ => None,
    }
}

/// `isMaxGroupSizeReached`: a rare tropical fish (no school) ends its group.
pub const fn is_max_group_size_reached(species: &Species) -> bool {
    matches!(species, Species::TropicalFish(data) if !data.is_school)
}

/// Whether the stored mob `id` is alive (`isAlive`: in the level, health above 0).
fn alive(world: &dyn BlockWorld, id: i32) -> bool {
    world.context_ref().entities.get(id).is_some_and(|entity| {
        entity.base.is_alive()
            && matches!(&entity.kind, EntityKind::Mob(mob) if mob.living.health > 0.0)
    })
}

/// The species of the stored mob `id`.
fn species_of(world: &dyn BlockWorld, id: i32) -> Option<&Species> {
    match &world.context_ref().entities.get(id)?.kind {
        EntityKind::Mob(mob) => Some(&mob.species),
        _ => None,
    }
}

/// The school of the stored mob `id`, mutable.
fn school_mut(world: &mut dyn BlockWorld, id: i32) -> Option<&mut School> {
    match &mut world.context().entities.get_mut(id)?.kind {
        EntityKind::Mob(mob) => mob.species.school_mut(),
        _ => None,
    }
}

/// `isFollower` of `school`: it has a leader and the leader is alive.
pub fn is_follower(world: &dyn BlockWorld, school: &School) -> bool {
    school.leader.is_some_and(|leader| alive(world, leader))
}

/// `isFollower` of the stored fish `id`.
fn follows(world: &dyn BlockWorld, id: i32) -> bool {
    species_of(world, id)
        .and_then(Species::school)
        .is_some_and(|school| is_follower(world, school))
}

/// `canBeFollowed` of the stored fish `id`: followers and room left.
fn can_be_followed(world: &dyn BlockWorld, id: i32) -> bool {
    species_of(world, id).is_some_and(|species| {
        species
            .school()
            .is_some_and(|school| school.size > 1 && school.size < max_school_size(species))
    })
}

/// `startFollowing(leader)`: the fish `id` follows `leader`, whose school grows by one.
pub fn start_following(world: &mut dyn BlockWorld, id: i32, leader: i32) {
    if let Some(school) = school_mut(world, id) {
        school.leader = Some(leader);
    }
    if let Some(school) = school_mut(world, leader) {
        school.size += 1;
    }
}

/// `stopFollowing` (Paper: nothing without a leader): the leader's school shrinks by one.
pub fn stop_following(world: &mut dyn BlockWorld, id: i32) {
    let Some(leader) = school_mut(world, id).and_then(|school| school.leader.take()) else {
        return;
    };
    if let Some(school) = school_mut(world, leader) {
        school.size -= 1;
    }
}

/// `canRandomSwim`: a schooling fish only when it follows nobody.
fn can_random_swim(cx: &MobCtx<'_>) -> bool {
    cx.mob()
        .species
        .school()
        .is_none_or(|school| !is_follower(cx.world.as_dyn(), school))
}

/// `aabb.inflate(by)` on every axis.
fn inflate(aabb: &Aabb, by: f64) -> Aabb {
    [
        aabb[0] - by,
        aabb[1] - by,
        aabb[2] - by,
        aabb[3] + by,
        aabb[4] + by,
        aabb[5] + by,
    ]
}

/// The stored mobs of type `type_id` whose box meets `aabb`, in query order
/// (`getEntitiesOfClass` of the fish's class).
fn same_type_in(world: &dyn BlockWorld, aabb: &Aabb, type_id: i32) -> Vec<i32> {
    world.context_ref().entities.entities_in(aabb, |entity| {
        entity.base.type_id == type_id && matches!(entity.kind, EntityKind::Mob(_))
    })
}

// =============================================================================================
// Goals
// =============================================================================================

/// `registerGoals` of `AbstractFish` (and `AbstractSchoolingFish` when `schooling`).
pub fn register_goals(ai: &mut MobAi, schooling: bool) {
    let goals = &mut ai.goals;
    goals.add(0, GoalKind::Panic(PanicGoal::new(1.25)));
    goals.add(
        2,
        GoalKind::AvoidEntity(AvoidEntityGoal::new(EntityClass::Player, 8.0, 1.6, 1.4)),
    );
    goals.add(4, GoalKind::Fish(FishGoal::Swim(FishSwimGoal::default())));
    if schooling {
        goals.add(
            5,
            GoalKind::Fish(FishGoal::FollowLeader(FollowFlockLeaderGoal::default())),
        );
    }
}

/// The constructor's draws of a fish from `E`, after its goals: a schooling fish's flock
/// follow start delay.
pub fn constructor_draws(ai: &mut MobAi, e: &mut JavaRandom) {
    for wrapped in &mut ai.goals.goals {
        if let GoalKind::Fish(FishGoal::FollowLeader(goal)) = &mut wrapped.goal {
            goal.next_start_tick = FollowFlockLeaderGoal::next_start_tick(e);
        }
    }
}

/// The fish goals: the swim, the flock follow, the pufferfish's puff.
#[derive(Debug, Clone, PartialEq)]
pub enum FishGoal {
    /// `AbstractFish.FishSwimGoal`.
    Swim(FishSwimGoal),
    /// `FollowFlockLeaderGoal`.
    FollowLeader(FollowFlockLeaderGoal),
    /// `Pufferfish.PufferfishPuffGoal`.
    Puff(super::pufferfish::PuffGoal),
}

impl FishGoal {
    /// The goal's flags.
    pub const fn flags(&self) -> Flags {
        match self {
            Self::Swim(_) => MOVE,
            Self::FollowLeader(_) | Self::Puff(_) => 0,
        }
    }

    /// The Java class name (trace lines).
    pub const fn java_name(&self) -> &'static str {
        match self {
            Self::Swim(_) => "FishSwimGoal",
            Self::FollowLeader(_) => "FollowFlockLeaderGoal",
            Self::Puff(_) => "PufferfishPuffGoal",
        }
    }

    /// `canUse`.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::Swim(goal) => goal.can_use(cx),
            Self::FollowLeader(goal) => goal.can_use(cx),
            Self::Puff(_) => super::pufferfish::PuffGoal::can_use(cx),
        }
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::Swim(_) => !cx.nav.is_done(),
            Self::FollowLeader(_) => FollowFlockLeaderGoal::can_continue(cx),
            Self::Puff(_) => super::pufferfish::PuffGoal::can_use(cx),
        }
    }

    /// `isInterruptable`.
    pub const fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::Swim(goal) => {
                let Vec3 { x, y, z } = goal.wanted;
                cx.nav.move_to_pos(cx.mob, x, y, z, 1.0);
            }
            Self::FollowLeader(goal) => goal.time_to_recalc_path = 0,
            Self::Puff(_) => super::pufferfish::PuffGoal::start(cx),
        }
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::Swim(_) => cx.nav.stop(),
            Self::FollowLeader(_) => stop_following(cx.mob.world, cx.mob.id),
            Self::Puff(_) => super::pufferfish::PuffGoal::stop(cx),
        }
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        if let Self::FollowLeader(goal) = self {
            goal.tick(cx);
        }
    }

    /// `requiresUpdateEveryTick`.
    pub const fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// `AbstractFish.FishSwimGoal`: a `RandomSwimmingGoal` at speed 1 every 40 ticks, for a fish
/// that may swim on its own (`can_random_swim`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FishSwimGoal {
    /// `wantedX`, `wantedY`, `wantedZ`.
    pub wanted: Vec3,
    /// `forceTrigger`.
    pub force_trigger: bool,
}

impl FishSwimGoal {
    /// `interval`.
    const INTERVAL: i32 = 40;

    /// `canUse`: [`can_random_swim`], then `RandomStrollGoal.canUse` (unless forced: idle for
    /// less than 100 ticks and `E.nextInt(20) == 0`) with a swimmable position.
    fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        if !can_random_swim(cx.mob) {
            return false;
        }
        // A forced stroll skips the timing gate entirely.
        if !self.force_trigger && !stroll_timing_open(cx) {
            return false;
        }
        let Some(destination) = swimmable_pos(cx.mob, &*cx.nav, 10, 7) else {
            return false;
        };
        self.wanted = destination;
        self.force_trigger = false;
        true
    }
}

/// The stroll timing gate: the idle time is judged first, and the interval draw
/// (a single `E` draw) is spent only by a fish idle for less than 100 ticks.
fn stroll_timing_open(cx: &mut AiCx<'_, '_>) -> bool {
    if cx.mob.mob().mob.body.no_action_time >= 100 {
        return false;
    }
    cx.mob
        .e()
        .next_int(reduced_tick_delay(FishSwimGoal::INTERVAL))
        == 0
}

/// `BehaviorUtils.getRandomSwimmablePos(mob, h, v)`: a default random position, drawn again
/// (at most 10 more times) while its block is not pathfindable for water.
pub fn swimmable_pos(cx: &mut MobCtx<'_>, nav: &dyn Navigator, h: i32, v: i32) -> Option<Vec3> {
    let mut pos = random_pos::default_pos(cx, nav, h, v);
    let mut count = 0;
    while let Some(at) = pos {
        #[allow(clippy::cast_possible_truncation, reason = "BlockPos.containing")]
        let block = BlockPos::new(
            at.x.floor() as i32,
            at.y.floor() as i32,
            at.z.floor() as i32,
        );
        if is_pathfindable(cx.world.state(block), PathMode::Water) {
            break;
        }
        let retry = count < 10;
        count += 1;
        if !retry {
            break;
        }
        pos = random_pos::default_pos(cx, nav, h, v);
    }
    pos
}

/// `FollowFlockLeaderGoal` (see the module documentation).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FollowFlockLeaderGoal {
    /// `timeToRecalcPath`.
    pub time_to_recalc_path: i32,
    /// `nextStartTick`.
    pub next_start_tick: i32,
}

impl FollowFlockLeaderGoal {
    /// `nextStartTick(mob)`: `reducedTickDelay(200 + E.nextInt(200) % 20)`.
    pub fn next_start_tick(e: &mut JavaRandom) -> i32 {
        reduced_tick_delay(200 + e.next_int(200) % 20)
    }

    /// `canUse` (see the module documentation).
    fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let id = cx.mob.id;
        let Some(school) = cx.mob.mob().species.school().copied() else {
            return false;
        };
        if school.size > 1 {
            return false;
        }
        if is_follower(cx.mob.world.as_dyn(), &school) {
            return true;
        }
        if self.next_start_tick > 0 {
            self.next_start_tick -= 1;
            return false;
        }
        self.next_start_tick = Self::next_start_tick(cx.mob.e());
        let type_id = cx.mob.type_id();
        let area = inflate(&cx.mob.base().bounding_box(), 8.0);
        let world = cx.mob.world.as_dyn();
        let candidates: Vec<i32> = same_type_in(world, &area, type_id)
            .into_iter()
            .filter(|&fish| can_be_followed(world, fish) || !follows(world, fish))
            .collect();
        let leader = candidates
            .iter()
            .copied()
            .find(|&fish| can_be_followed(world, fish))
            .unwrap_or(id);
        add_followers(cx.mob.world, leader, &candidates);
        follows(cx.mob.world.as_dyn(), id)
    }

    /// `canContinueToUse`: following a live leader within 11 blocks.
    fn can_continue(cx: &mut AiCx<'_, '_>) -> bool {
        let world = cx.mob.world.as_dyn();
        let Some(school) = cx.mob.mob().species.school() else {
            return false;
        };
        if !is_follower(world, school) {
            return false;
        }
        let pos = cx.mob.base().pos;
        school
            .leader
            .and_then(|leader| world.context_ref().entities.get(leader))
            .is_some_and(|leader| dist_sqr(pos, leader.base.pos) <= LEADER_RANGE_SQR)
    }

    /// `tick`: every `adjustedTickDelay(10)` ticks, `pathToLeader` (a follower moves to its
    /// leader at speed 1).
    fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        self.time_to_recalc_path -= 1;
        if self.time_to_recalc_path > 0 {
            return;
        }
        self.time_to_recalc_path = adjusted_tick_delay(false, 10);
        let world = cx.mob.world.as_dyn();
        let leader = cx
            .mob
            .mob()
            .species
            .school()
            .filter(|school| is_follower(world, school))
            .and_then(|school| school.leader);
        if let Some(leader) = leader {
            cx.nav
                .move_to_entity(cx.mob, EntityRef::Stored(leader), 1.0);
        }
    }
}

/// `addFollowers(stream)` of `leader` over `candidates`: the non-followers, limited to the
/// room the school had before (the leader itself counts toward the limit), except the leader,
/// start following it.
fn add_followers(world: &mut dyn BlockWorld, leader: i32, candidates: &[i32]) {
    let Some(species) = species_of(world.as_dyn(), leader) else {
        return;
    };
    let room = species
        .school()
        .map_or(0, |school| max_school_size(species) - school.size);
    let mut taken = 0;
    for &fish in candidates {
        if taken >= room {
            break;
        }
        if follows(world.as_dyn(), fish) {
            continue;
        }
        taken += 1;
        if fish != leader {
            start_following(world, fish, leader);
        }
    }
}

fn dist_sqr(a: Vec3, b: Vec3) -> f64 {
    let (dx, dy, dz) = (a.x - b.x, a.y - b.y, a.z - b.z);
    dx * dx + dy * dy + dz * dz
}

// =============================================================================================
// finalizeSpawn
// =============================================================================================

/// The schooling fish's part of `finalizeSpawn` for `entity` (after the mob's draws): the
/// group's first fish leads it, the others start following the leader (which is in the level
/// by then); then the tropical fish's variant (see [`super::tropical_fish`]) from `level` (a
/// generation region's random), else the level random.
pub fn finalize(
    world: &mut dyn BlockWorld,
    entity: &mut Entity,
    group: &mut SpawnGroupData,
    level: Option<&mut (dyn RandomSource + '_)>,
) {
    let id = entity.base.id;
    let EntityKind::Mob(mob) = &mut entity.kind else {
        return;
    };
    let Some(school) = mob.species.school_mut() else {
        return;
    };
    match group.school {
        None => {
            group.school = Some(SchoolGroup {
                leader: id,
                variant: None,
            });
        }
        Some(SchoolGroup { leader, .. }) => {
            school.leader = Some(leader);
            if let Some(leader_school) = school_mut(world, leader) {
                leader_school.size += 1;
            }
        }
    }
    let Species::TropicalFish(fish) = &mut mob.species else {
        return;
    };
    if let Some(variant) = group.school.and_then(|school| school.variant) {
        fish.variant = variant;
        return;
    }
    let (variant, common) = match level {
        Some(level) => super::tropical_fish::draw_variant(level),
        None => super::tropical_fish::draw_variant(&mut world.context().random),
    };
    fish.variant = variant;
    if common {
        group.school = Some(SchoolGroup {
            leader: id,
            variant: Some(variant),
        });
    } else {
        fish.is_school = false;
    }
}

// =============================================================================================
// The tick
// =============================================================================================

/// `AbstractSchoolingFish.tick`'s tail for the stored fish `id` (see the module
/// documentation): a leader with followers draws `L.nextInt(200)`.
pub fn post_tick(world: &mut dyn BlockWorld, id: i32) {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return;
    };
    let EntityKind::Mob(mob) = &entity.kind else {
        return;
    };
    if mob.species.school().is_none_or(|school| school.size <= 1) {
        return;
    }
    let area = inflate(&entity.base.bounding_box(), 8.0);
    let type_id = entity.base.type_id;
    if world.context().random.next_int_bounded(200) != 1 {
        return;
    }
    if same_type_in(world.as_dyn(), &area, type_id).len() <= 1
        && let Some(school) = school_mut(world, id)
    {
        school.size = 1;
    }
}

/// `AbstractFish.aiStep`'s flop, before the living `aiStep` (see the module documentation).
pub fn flop(cx: &mut MobCtx<'_>) {
    let Some(launch) = flop_impulse(cx) else {
        return;
    };
    let base = cx.base_mut();
    let current = base.motion;
    base.motion = Vec3::new(
        current.x + launch.x,
        current.y + launch.y,
        current.z + launch.z,
    );
    base.on_ground = false;
    base.needs_sync = true;
    let sound = flop_sound(&cx.mob().species);
    make_sound(cx, sound);
}

/// The launch velocity of a stranded fish's flop, or `None` when the fish is not
/// stranded (in the water, airborne, or without a vertical collision) and so
/// keeps its motion and spends no draws. Draw order matters: the sideways drift
/// is drawn before the forward one.
fn flop_impulse(cx: &mut MobCtx<'_>) -> Option<Vec3> {
    let base = cx.base();
    if base.physics.in_water || !base.on_ground || !base.vertical_collision {
        return None;
    }
    let sideways = (cx.e().next_float() * 2.0 - 1.0) * 0.05;
    let forward = (cx.e().next_float() * 2.0 - 1.0) * 0.05;
    Some(Vec3::new(
        f64::from(sideways),
        f64::from(0.4_f32),
        f64::from(forward),
    ))
}

/// `makeSound(sound)`: the voice pitch is drawn first, then the sound plays at volume 1
/// (nothing for a silent fish, but the pitch is drawn).
pub fn make_sound(cx: &mut MobCtx<'_>, name: &str) {
    let pitch = super::super::sounds::voice_pitch(cx);
    if let Some(sound) = super::super::sounds::sound_id(name) {
        cx.sound(sound, 1.0, pitch);
    }
}

/// The species' flop sound.
fn flop_sound(species: &Species) -> &'static str {
    match species {
        Species::Salmon(_) => "minecraft:entity.salmon.flop",
        Species::Pufferfish(_) => "minecraft:entity.puffer_fish.flop",
        Species::TropicalFish(_) => "minecraft:entity.tropical_fish.flop",
        _ => "minecraft:entity.cod.flop",
    }
}

/// `WaterAnimal.handleAirSupply` after the base tick of the stored fish `id` whose air was
/// `pre_air` before it (see the module documentation).
pub fn handle_air_supply(world: &mut dyn BlockWorld, id: i32, pre_air: i32) {
    let live = alive(world.as_dyn(), id);
    let Some(entity) = world.context().entities.get_mut(id) else {
        return;
    };
    let base = &mut entity.base;
    let old = base.air;
    let mut dried = false;
    if !live || base.physics.in_water {
        base.air = super::super::tick::MAX_AIR;
    } else {
        base.air = pre_air - 1;
        if base.air <= -20 {
            base.air = 0;
            dried = true;
        }
    }
    if base.air != old
        && let Some(slot) = index(base.type_id, "DATA_AIR_SUPPLY_ID")
    {
        base.data.set(slot, DataValue::Int(base.air));
    }
    if dried {
        super::super::living::hurt_stored(
            world,
            id,
            &crate::living::damage::DamageSource::of("minecraft:drown"),
            2.0,
        );
    }
}

/// `FishMoveControl.tick` (see the module documentation), with the navigation's
/// `isDone()`.
pub fn move_control_tick(moves: &mut MoveControl, cx: &mut MobCtx<'_>, nav_done: bool) {
    buoyed_by_eye_water(cx);
    if moves.operation != MoveOperation::MoveTo || nav_done {
        set_speed(cx, 0.0);
        return;
    }
    #[allow(clippy::cast_possible_truncation, reason = "vanilla's (float) cast")]
    let aimed_speed = (moves.speed_modifier * cx.attribute("minecraft:movement_speed")) as f32;
    let held_speed = cx.mob().mob.body.speed;
    let eased_speed = held_speed + 0.125 * (aimed_speed - held_speed);
    set_speed(cx, eased_speed);
    let pos = cx.base().pos;
    let (aside, rise, ahead) = (
        moves.wanted.x - pos.x,
        moves.wanted.y - pos.y,
        moves.wanted.z - pos.z,
    );
    raise_toward_wanted(cx, aside, rise, ahead, eased_speed);
    turn_toward_wanted(cx, aside, ahead);
}

/// The small upward drift while the eyes are in water, applied before the gates.
fn buoyed_by_eye_water(cx: &mut MobCtx<'_>) {
    let eyes = cx.eye_pos();
    if crate::entity::physics::fluid::eyes_in_water_at(cx.world.as_dyn(), eyes) {
        let base = cx.base_mut();
        base.motion = Vec3::new(base.motion.x, base.motion.y + 0.005, base.motion.z);
    }
}

/// The vertical part of the chase: a tenth of the eased speed along the rise.
fn raise_toward_wanted(cx: &mut MobCtx<'_>, aside: f64, rise: f64, ahead: f64, eased_speed: f32) {
    if rise == 0.0 {
        return;
    }
    let distance = (aside * aside + rise * rise + ahead * ahead).sqrt();
    let base = cx.base_mut();
    let lift = f64::from(eased_speed) * (rise / distance) * 0.1;
    base.motion = Vec3::new(base.motion.x, base.motion.y + lift, base.motion.z);
}

/// The heading part of the chase: turn toward the wanted bearing, rotlerp-clamped.
fn turn_toward_wanted(cx: &mut MobCtx<'_>, aside: f64, ahead: f64) {
    if aside == 0.0 && ahead == 0.0 {
        return;
    }
    #[allow(clippy::cast_possible_truncation, reason = "vanilla's (float) cast")]
    let bearing = (crate::util::mth::atan2(ahead, aside) * 180.0 / f64::from(std::f32::consts::PI))
        as f32
        - 90.0;
    let yaw = rotlerp(cx.base().yaw, bearing, 90.0);
    cx.base_mut().yaw = yaw;
    cx.mob_mut().mob.body.body_yaw = yaw;
}

/// `Mob.setSpeed`: the speed and the forward input.
fn set_speed(cx: &mut MobCtx<'_>, speed: f32) {
    let body = &mut cx.mob_mut().mob.body;
    body.speed = speed;
    body.zza = speed;
}

// =============================================================================================
// Synched data
// =============================================================================================

/// Writes a fish's synched values into `data`: `FROM_BUCKET`, the salmon's `DATA_TYPE`, the
/// pufferfish's `PUFF_STATE`, the tropical fish's `DATA_ID_TYPE_VARIANT`; a value equal to the
/// definition's is left unset unless it was set before.
pub fn sync_data(type_id: i32, species: &Species, data: &mut SynchedData) {
    let Some(from_bucket) = species.from_bucket() else {
        return;
    };
    set_or_default(
        type_id,
        data,
        "FROM_BUCKET",
        DataValue::Boolean(from_bucket),
        &DataValue::Boolean(false),
    );
    match species {
        Species::Salmon(salmon) => {
            set_or_default(
                type_id,
                data,
                "DATA_TYPE",
                DataValue::Int(salmon.size.id()),
                &DataValue::Int(1),
            );
        }
        Species::Pufferfish(puffer) => set_or_default(
            type_id,
            data,
            "PUFF_STATE",
            DataValue::Int(puffer.puff_state),
            &DataValue::Int(0),
        ),
        Species::TropicalFish(fish) => set_or_default(
            type_id,
            data,
            "DATA_ID_TYPE_VARIANT",
            DataValue::Int(fish.variant),
            &DataValue::Int(0),
        ),
        _ => {}
    }
}

/// Sets `name` to `value`; the definition's `default` stays unset until a value differs.
fn set_or_default(
    type_id: i32,
    data: &mut SynchedData,
    name: &str,
    value: DataValue,
    default: &DataValue,
) {
    let Some(slot) = index(type_id, name) else {
        return;
    };
    if value == *default && data.get(slot).is_none() {
        return;
    }
    data.set(slot, value);
}

// =============================================================================================
// Buckets
// =============================================================================================

/// `Bucketable.bucketMobPickup` for the fish in `cx` and the player `player`'s `hand` (see the
/// module documentation): `Pass` unless the hand holds a water bucket and the fish is alive.
pub fn bucket_pickup(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    let Some(item) = super::cow::hand_item(cx, player, hand) else {
        return InteractionResult::Pass;
    };
    if item.name() != "minecraft:water_bucket" || !cx.is_alive() {
        return InteractionResult::Pass;
    }
    let Some(entity) = cx.entity() else {
        return InteractionResult::Pass;
    };
    let Some(bucket) = bucket_stack(entity) else {
        return InteractionResult::Pass;
    };
    let event = BucketEntity {
        player: super::cow::player_ref(cx, player),
        entity: cx.id,
        entity_type: crate::entity::types::type_name(cx.type_id()).unwrap_or(""),
        bucket: ItemRef {
            item: "minecraft:water_bucket",
            count: 1,
        },
        result: ItemRef {
            item: bucket.item().name(),
            count: 1,
        },
        main_hand: hand == Hand::Main,
    };
    let hooks = cx.hooks();
    let scope = cx.world.context_ref().hook_scope();
    if matches!(
        hooks.ask(|hooks| hooks.bucket_entity(scope, &event)),
        Decision::Cancel
    ) {
        cx.refuse_held_bucket();
        return InteractionResult::Fail;
    }
    // `getPickupSound`: `item.bucket.fill_fish`, at volume and pitch 1.
    if let Some(sound) = super::super::sounds::sound_id("minecraft:item.bucket.fill_fish") {
        cx.sound(sound, 1.0, 1.0);
    }
    cx.fill_bucket_with_mob(bucket);
    // `Bucketable.bucketMobPickup`: the lead drops before the creature leaves.
    super::super::leash::drop_leash(cx.world, cx.id, true, UnleashReason::Unknown);
    super::super::remove_mob(cx.world, cx.id, RemovalReason::Discarded);
    InteractionResult::Success(SwingSource::Client)
}

/// `getBucketItemStack` filled by `saveToBucketTag` for the fish `entity`: the species'
/// bucket with `bucket_entity_data` and the custom name, plus the salmon's size or the
/// tropical fish's pattern and colours; `None` for anything else.
pub fn bucket_stack(entity: &Entity) -> Option<ItemStack> {
    let EntityKind::Mob(mob) = &entity.kind else {
        return None;
    };
    let name = match &mob.species {
        Species::Cod(_) => "minecraft:cod_bucket",
        Species::Salmon(_) => "minecraft:salmon_bucket",
        Species::Pufferfish(_) => "minecraft:pufferfish_bucket",
        Species::TropicalFish(_) => "minecraft:tropical_fish_bucket",
        _ => return None,
    };
    let mut stack = ItemStack::of(ItemId::from_name(name)?, 1);
    if let Some(custom) = &entity.base.custom_name
        && let Ok(text) = decode_component(&NbtOps, custom, 0)
    {
        stack.set(
            ComponentType::CUSTOM_NAME,
            ComponentValue::Text(Arc::new(Text::Component(text))),
        );
    }
    stack.set(
        ComponentType::BUCKET_ENTITY_DATA,
        ComponentValue::Nbt(Arc::new(CustomData(bucket_data(entity, mob)))),
    );
    match &mob.species {
        Species::Salmon(salmon) => {
            stack.set(
                ComponentType::SALMON_SIZE,
                ComponentValue::Enum(u8::try_from(salmon.size.id()).unwrap_or(1)),
            );
        }
        Species::TropicalFish(fish) => {
            super::tropical_fish::write_components(fish.variant, &mut stack);
        }
        _ => {}
    }
    Some(stack)
}

/// `saveDefaultDataToBucketTag`'s compound.
fn bucket_data(entity: &Entity, mob: &Mob) -> Compound {
    let mut tag = Compound::new();
    super::super::bucket::save_default_data(&entity.base, mob, &mut tag);
    tag
}

/// The bucket `stack`'s custom name and implicit components, `loadDefaultDataFromBucketTag`
/// and `FromBucket` on the new fish `entity` (emptying a bucket).
pub fn load_from_bucket(entity: &mut Entity, stack: &ItemStack) {
    if let Some(ComponentValue::Text(name)) = stack.get(ComponentType::CUSTOM_NAME)
        && let Ok(tag) = text_to_nbt(name)
    {
        entity.base.custom_name = Some(tag);
        crate::entity::data::sync_loaded_name(&mut entity.base);
    }
    let EntityKind::Mob(mob) = &mut entity.kind else {
        return;
    };
    match &mut mob.species {
        Species::Salmon(salmon) => {
            if let Some(ComponentValue::Enum(size)) = stack.get(ComponentType::SALMON_SIZE) {
                salmon.size = super::super::species::SalmonSize::from_id(i32::from(*size));
            }
        }
        Species::TropicalFish(fish) => {
            super::tropical_fish::read_components(&mut fish.variant, stack);
        }
        _ => {}
    }
    match &mut mob.species {
        Species::Cod(data) => data.from_bucket = true,
        Species::Salmon(data) => data.from_bucket = true,
        Species::Pufferfish(data) => data.from_bucket = true,
        Species::TropicalFish(data) => data.from_bucket = true,
        _ => return,
    }
    if let Some(ComponentValue::Nbt(data)) = stack.get(ComponentType::BUCKET_ENTITY_DATA) {
        super::super::bucket::load_default_data(&mut entity.base, mob, &data.0);
    }
}

/// The fish type a fish bucket item holds (`minecraft:cod_bucket` → `minecraft:cod`).
pub fn bucket_fish_type(item: &str) -> Option<&'static str> {
    Some(match item {
        "minecraft:cod_bucket" => "minecraft:cod",
        "minecraft:salmon_bucket" => "minecraft:salmon",
        "minecraft:pufferfish_bucket" => "minecraft:pufferfish",
        "minecraft:tropical_fish_bucket" => "minecraft:tropical_fish",
        _ => return None,
    })
}

/// `MobBucketItem.spawn` of the fish bucket `stack` at `pos` (`EntityType.create` with
/// `tryMoveDown`): the fish's constructor, the yaw from `L`, `finalizeSpawn(BUCKET)` with no
/// group, the bucket's data ([`load_from_bucket`]), the `entity.spawn` hook with reason
/// `BUCKET`, then its ambient sound. The fish stands on the collision top of the block, or at
/// its bottom when it has none (water). `None` when nothing was added.
pub fn spawn_from_bucket(
    world: &mut dyn BlockWorld,
    stack: &ItemStack,
    pos: BlockPos,
) -> Option<i32> {
    let type_id = crate::entity::types::type_id(bucket_fish_type(stack.item().name())?)?;
    let top = crate::blocks::support::collision_shape(world.state(pos))
        .iter()
        .map(|aabb| aabb[4])
        .fold(0.0_f64, f64::max)
        .min(1.0);
    let at = Vec3::new(
        f64::from(pos.x) + 0.5,
        f64::from(pos.y) + top,
        f64::from(pos.z) + 0.5,
    );
    let mut entity = super::super::spawn::create(world, type_id, at);
    let yaw = crate::entity::ai::control::wrap_degrees(world.context().random.next_float() * 360.0);
    entity.base.yaw = yaw;
    entity.base.old_yaw = yaw;
    entity.base.pitch = 0.0;
    if let EntityKind::Mob(mob) = &mut entity.kind {
        mob.mob.body.head_yaw = yaw;
        mob.mob.body.body_yaw = yaw;
    }
    let reason = crate::hooks::SpawnReason::Bucket;
    super::super::spawn::finalize_spawn(world, &mut entity, reason, &mut SpawnGroupData::default());
    load_from_bucket(&mut entity, stack);
    if let EntityKind::Mob(mob) = &entity.kind {
        let (width, height, _) = super::super::scaled_dimensions(
            type_id,
            &mob.species,
            false,
            super::super::scale_of(mob),
        );
        entity.base.width = width;
        entity.base.height = height;
    }
    super::super::spawn::sync_data(&mut entity);
    let id = super::super::spawn::add_mob(world, entity, reason)?;
    super::super::spawn::play_ambient_sound(world, id);
    Some(id)
}

/// `requiresCustomPersistence` of a fish: from a bucket.
pub fn requires_custom_persistence(species: &Species) -> bool {
    species.from_bucket() == Some(true)
}

/// `removeWhenFarAway` of a fish: not from a bucket and not named; `None` for another
/// species.
pub fn remove_when_far_away(species: &Species, named: bool) -> Option<bool> {
    species
        .from_bucket()
        .map(|from_bucket| !from_bucket && !named)
}

#[cfg(test)]
mod tests;
