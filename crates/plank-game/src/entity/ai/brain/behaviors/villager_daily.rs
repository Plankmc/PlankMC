//! BA: the villager's daily life (M11e). The behaviors `VillagerGoalPackages` puts in the
//! daily packages and that this package owns: waking up, the schedule, village strolls,
//! baby play, bed jumping, sleeping, the trading-player follow, block-memory walking and the
//! home/closest-village fallbacks.
//!
//! Each behavior follows the 26.3 source (see `dev-notes/m11e/notes/ba.md`): the same
//! entry conditions, the same draws from the same random source, and the same memory
//! effects. Per-instance state lives in the behavior's struct (carried by its
//! `VillagerBehavior` variant), never reconstructed from memories.
//!
//! One-shot behaviors run from `trigger`; timed ones (a duration drawn from `L` at start)
//! run through `check_extra`, `start`, `can_still_use`, `tick` and `stop`.

use plank_types::{BlockPos, SectionPos, Vec3};

use super::super::activity::Activity;
use super::super::memory::{
    Memories, MemoryId, MemoryStatus, MemoryValue, PositionTracker, WalkTarget,
};
use super::{
    block_distance_manhattan, block_distance_sqr, bottom_center, containing, walk_to_point,
    with_other_memories,
};
use crate::entity::EntityRef;
use crate::entity::ai::AiCx;
use crate::entity::ai::random_pos;
use crate::entity::mob::kinds::villager;
use crate::loot::random::RandomSource;
use crate::util::java_random::JavaRandom;
use crate::village::poi::{Occupancy, PoiKind};

// =============================================================================================
// Per-instance state
// =============================================================================================

/// The source's `Long2LongMap` batch cache (the bed sensor's and the closest-home search's):
/// block position keys with their expiry time. A bounded array, linearly searched; the
/// source's map and this cache hold the same entries while at most [`Self::CAPACITY`] are
/// live (five new positions per scan and a forty-tick expiry rarely keep more).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PoiBatchCache {
    /// The position key and its expiry; an expiry of 0 marks an empty slot (a real expiry is
    /// `gameTime + 40` or more, never 0).
    entries: [(i64, i64); Self::CAPACITY],
}

impl Default for PoiBatchCache {
    fn default() -> Self {
        Self {
            entries: [(0, 0); Self::CAPACITY],
        }
    }
}

impl PoiBatchCache {
    /// How many entries fit.
    pub const CAPACITY: usize = 8;

    /// An empty cache.
    pub const fn new() -> Self {
        Self {
            entries: [(0, 0); Self::CAPACITY],
        }
    }

    /// Whether `key` is cached (whatever its expiry: the source test does not check it).
    pub fn contains(&self, key: i64) -> bool {
        self.entries
            .iter()
            .any(|&(cached, expiry)| expiry != 0 && cached == key)
    }

    /// Puts `key` with `expiry` (the source's `put`).
    pub fn insert(&mut self, key: i64, expiry: i64) {
        for entry in &mut self.entries {
            if entry.1 != 0 && entry.0 == key {
                entry.1 = expiry;
                return;
            }
        }
        for entry in &mut self.entries {
            if entry.1 == 0 {
                *entry = (key, expiry);
                return;
            }
        }
        // Full: drop the entry expiring first (the source's map would have grown instead).
        let mut oldest = 0;
        for index in 1..Self::CAPACITY {
            if self.entries[index].1 < self.entries[oldest].1 {
                oldest = index;
            }
        }
        self.entries[oldest] = (key, expiry);
    }

    /// `long2LongEntrySet().removeIf(entry -> entry.getLongValue() < lastUpdate)`.
    pub fn remove_expired(&mut self, now: i64) {
        for entry in &mut self.entries {
            if entry.1 != 0 && entry.1 < now {
                *entry = (0, 0);
            }
        }
    }
}

/// `SetWalkTargetFromBlockMemory`: the parameters of its call site (memory, speed, the
/// close-enough distance, the too-far distance and the unreachable timeout).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SetWalkTargetFromBlockMemory {
    memory: MemoryId,
    speed: f32,
    close_enough: i32,
    too_far: i32,
    too_long_unreachable: i32,
}

impl SetWalkTargetFromBlockMemory {
    /// The behavior with its parameters.
    pub const fn new(
        memory: MemoryId,
        speed: f32,
        close_enough: i32,
        too_far: i32,
        too_long_unreachable: i32,
    ) -> Self {
        Self {
            memory,
            speed,
            close_enough,
            too_far,
            too_long_unreachable,
        }
    }

    /// The work package's call: the job site, 0.5, 9, 100, 1200.
    pub const fn job_site() -> Self {
        Self::new(MemoryId::JobSite, 0.5, 9, 100, 1200)
    }

    /// The rest package's call: the home, 0.5, 1, 150, 1200.
    pub const fn home() -> Self {
        Self::new(MemoryId::Home, 0.5, 1, 150, 1200)
    }

    /// The meet package's call: the meeting point, 0.5, 6, 100, 200.
    pub const fn meeting_point() -> Self {
        Self::new(MemoryId::MeetingPoint, 0.5, 6, 100, 200)
    }

    /// The pre-raid package's call: the meeting point, 0.75, 2, 150, 200.
    pub const fn pre_raid_meeting_point() -> Self {
        Self::new(MemoryId::MeetingPoint, 0.75, 2, 150, 200)
    }

    /// The memory the behavior walks to.
    pub const fn memory(&self) -> MemoryId {
        self.memory
    }
}

/// `JumpOnBed`: the speed and the per-instance progress.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct JumpOnBed {
    speed: f32,
    target_bed: Option<BlockPos>,
    remaining_time_to_reach_bed: i32,
    remaining_jumps: i32,
    remaining_cooldown_until_next_jump: i32,
}

impl JumpOnBed {
    /// The value `ALL` carries (no run yet).
    pub const INITIAL: Self = Self {
        speed: 0.5,
        target_bed: None,
        remaining_time_to_reach_bed: 0,
        remaining_jumps: 0,
        remaining_cooldown_until_next_jump: 0,
    };
}

/// `SleepInBed`: the cooldown before it may start again after being woken.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SleepInBed {
    next_ok_start_time: i64,
}

impl SleepInBed {
    /// The value `ALL` carries.
    pub const INITIAL: Self = Self {
        next_ok_start_time: 0,
    };
}

/// `SetClosestHomeAsWalkTarget`: the speed, the last attempt time and its batch cache.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClosestHomeAsWalkTarget {
    speed: f32,
    last_update: i64,
    cache: PoiBatchCache,
}

impl ClosestHomeAsWalkTarget {
    /// The behavior with its speed.
    pub const fn new(speed: f32) -> Self {
        Self {
            speed,
            last_update: 0,
            cache: PoiBatchCache::new(),
        }
    }
}

/// `VillageBoundRandomStroll`'s parameters: the speed and the horizontal and vertical
/// distances of its random position draws.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VillageStroll {
    speed: f32,
    max_xz: i32,
    max_y: i32,
}

impl VillageStroll {
    /// The daily call sites: speed 0.5, 10 by 7.
    pub const INITIAL: Self = Self {
        speed: 0.5,
        max_xz: 10,
        max_y: 7,
    };

    /// The `PRE_RAID` package's call: `speedModifier * 1.5` (0.75), 10 by 7.
    pub const PRE_RAID: Self = Self {
        speed: 0.5 * 1.5,
        max_xz: 10,
        max_y: 7,
    };

    /// The `RAID` package's call: `speedModifier * 1.1`, 10 by 7.
    pub const RAID: Self = Self {
        speed: 0.5 * 1.1,
        max_xz: 10,
        max_y: 7,
    };

    /// The panic package's call: speed 0.75, 2 by 2.
    pub const PANIC: Self = Self {
        speed: 0.75,
        max_xz: 2,
        max_y: 2,
    };

    /// The speed modifier.
    pub const fn speed(&self) -> f32 {
        self.speed
    }

    /// The maximum horizontal distance.
    pub const fn max_xz(&self) -> i32 {
        self.max_xz
    }

    /// The maximum vertical distance.
    pub const fn max_y(&self) -> i32 {
        self.max_y
    }
}

// =============================================================================================
// One-shot behaviors
// =============================================================================================

/// `WakeUp`: stops sleeping when the brain is not in the rest activity. The wake stamps
/// `LAST_WOKEN` (`Villager.stopSleeping`), which makes `SleepInBed` wait 100 ticks.
pub fn wake_up(cx: &mut AiCx<'_, '_>, memories: &mut Memories) -> bool {
    if !memories.is_active(Activity::Rest) && cx.mob.is_sleeping() {
        cx.mob.stop_sleeping();
        let now = cx.mob.game_time();
        memories.set(MemoryId::LastWoken, MemoryValue::Long(now));
        true
    } else {
        false
    }
}

/// `UpdateActivityFromSchedule`: asks the brain for the schedule update (the brain applies
/// it right after this behavior, throttled to every twenty ticks and sampling the day time).
pub fn update_activity_from_schedule(memories: &mut Memories) -> bool {
    memories.request_schedule_update();
    true
}

/// `VillageBoundRandomStroll.create(speed[, maxXz, maxY])`: a stroll that stays around the
/// village (or heads towards the closest village section).
pub fn village_bound_random_stroll(
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
    speed: f32,
    max_xz: i32,
    max_y: i32,
) -> bool {
    if memories.check(MemoryId::WalkTarget, MemoryStatus::ValuePresent) {
        return false;
    }
    let body_pos = cx.mob.base().block_pos();
    let land_pos = if is_village(cx, body_pos) {
        random_pos::land_pos(cx.mob, &*cx.nav, max_xz, max_y)
    } else {
        let section = body_pos.section();
        let optimal = section_closest_to_village(&*cx.mob.world, section, 2);
        if optimal == section {
            random_pos::land_pos(cx.mob, &*cx.nav, max_xz, max_y)
        } else {
            let center = section_center(optimal);
            // `DefaultRandomPos`, not the in-village `LandRandomPos`: a candidate inside a
            // block is refused, so on open ground the stroll often finds nothing.
            random_pos::default_pos_towards(
                cx.mob,
                &*cx.nav,
                max_xz,
                max_y,
                Vec3::new(
                    f64::from(center.x) + 0.5,
                    f64::from(center.y),
                    f64::from(center.z) + 0.5,
                ),
                std::f64::consts::FRAC_PI_2,
            )
        }
    };
    memories.set_optional(
        MemoryId::WalkTarget,
        land_pos.map(|pos| walk_to_point(pos, speed, 0)),
    );
    true
}

/// `PlayTagWithOtherKids`: a baby chases another baby, or flees when chased, after a
/// one-in-ten level-random gate.
pub fn play_tag_with_other_kids(cx: &mut AiCx<'_, '_>, memories: &mut Memories) -> bool {
    if !memories.check(MemoryId::VisibleVillagerBabies, MemoryStatus::ValuePresent)
        || memories.check(MemoryId::WalkTarget, MemoryStatus::ValuePresent)
        || !memories.is_registered(MemoryId::LookTarget)
        || !memories.is_registered(MemoryId::InteractionTarget)
    {
        return false;
    }
    let roll = cx.mob.world.context().random.next_int_bounded(10);
    if roll != 0 {
        return false;
    }
    let friends: Vec<EntityRef> = memories.entities(MemoryId::VisibleVillagerBabies).to_vec();
    let me = EntityRef::Stored(cx.mob.id);
    let being_chased_by: Option<EntityRef> = friends
        .iter()
        .copied()
        .find(|&friend| interaction_target(cx, friend) == Some(me));
    if being_chased_by.is_some() {
        run_from_chaser(cx, memories);
        return true;
    }
    let chased = someone_being_chased(cx, &friends);
    if let Some(kid) = chased.or_else(|| friends.first().copied()) {
        chase_kid(cx, memories, kid);
    }
    true
}

/// A chased kid's escape: up to ten random land positions, walking to the first one that is
/// in the village. With none there, the walk target stays unset.
fn run_from_chaser(cx: &mut AiCx<'_, '_>, memories: &mut Memories) {
    for _ in 0..10 {
        let Some(pos) = random_pos::land_pos(cx.mob, &*cx.nav, 20, 8) else {
            continue;
        };
        if is_village(cx, containing(pos)) {
            memories.set(MemoryId::WalkTarget, walk_to_point(pos, 0.6, 0));
            return;
        }
    }
}

/// `SetClosestHomeAsWalkTarget.create(speed)`: walks to a reachable home when the villager
/// has none, at most every twenty ticks.
pub fn set_closest_home_as_walk_target(
    state: &mut ClosestHomeAsWalkTarget,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
) -> bool {
    if !memories.check(MemoryId::WalkTarget, MemoryStatus::ValueAbsent)
        || !memories.check(MemoryId::Home, MemoryStatus::ValueAbsent)
    {
        return false;
    }
    let time = cx.mob.game_time();
    if time - state.last_update < 20 {
        return false;
    }
    let body_pos = cx.mob.base().block_pos();
    let Some((_, closest)) =
        cx.mob
            .world
            .poi_find_closest(&|kind| kind == PoiKind::Home, body_pos, 48, Occupancy::Any)
    else {
        return false;
    };
    if block_distance_sqr(closest, body_pos) <= 4.0 {
        return false;
    }
    let jitter = cx.mob.world.context().random.next_int_bounded(20);
    state.last_update = time + i64::from(jitter);
    let mut tried = 0;
    let mut cache = state.cache;
    let last_update = state.last_update;
    let pois = cx.mob.world.poi_find_all_with_type(
        PoiKind::Home,
        &mut |pos| {
            let key = pos.pack();
            if cache.contains(key) {
                return false;
            }
            tried += 1;
            if tried >= 5 {
                return false;
            }
            cache.insert(key, last_update + 40);
            true
        },
        body_pos,
        48,
        Occupancy::Any,
    );
    state.cache = cache;
    let path = find_path_to_pois(cx, PoiKind::Home, &pois);
    if let Some(path) = path
        && path.reached
        && cx.mob.world.poi_type(path.target).is_some()
    {
        memories.set(
            MemoryId::WalkTarget,
            MemoryValue::WalkTarget(WalkTarget {
                target: PositionTracker::Block(path.target),
                speed: state.speed,
                close_enough: 1,
            }),
        );
        return true;
    }
    if tried < 5 {
        state.cache.remove_expired(state.last_update);
    }
    true
}

/// `InsideBrownianWalk.create(speed)`: walks to a nearby standable block that cannot see
/// the sky, only while the mob itself cannot.
pub fn inside_brownian_walk(cx: &mut AiCx<'_, '_>, memories: &mut Memories, speed: f32) -> bool {
    if memories.check(MemoryId::WalkTarget, MemoryStatus::ValuePresent) {
        return false;
    }
    let body_pos = cx.mob.base().block_pos();
    if crate::entity::ai::navigation::ground::can_see_sky(cx.mob.world, body_pos) {
        return false;
    }
    // `BlockPos.betweenClosedStream(pos.offset(-1, -1, -1), pos.offset(1, 1, 1))` (x fastest)
    // shuffled by `Collections.shuffle`: the same algorithm drawn from the level's
    // `jvm_shuffle_random` stand-in (the source shuffles with a static JVM `Random`, which is
    // seeded nondeterministically; it must not shift the entity random) and filtered.
    let mut positions = Vec::with_capacity(27);
    for z in -1..=1 {
        for y in -1..=1 {
            for x in -1..=1 {
                positions.push(BlockPos::new(
                    body_pos.x + x,
                    body_pos.y + y,
                    body_pos.z + z,
                ));
            }
        }
    }
    shuffle_positions(
        &mut positions,
        &mut cx.mob.world.context().jvm_shuffle_random,
    );
    let found = positions.into_iter().find(|&pos| {
        !crate::entity::ai::navigation::ground::can_see_sky(cx.mob.world, pos)
            && cx.nav.is_stable_destination(cx.mob, pos)
            && can_stand_without_collision(cx, pos)
    });
    if let Some(pos) = found {
        memories.set(
            MemoryId::WalkTarget,
            walk_to_point(bottom_center(pos), speed, 0),
        );
    }
    true
}

/// `GoToClosestVillage.create(speed, closeEnough)`: outside a village, draws up to five land
/// positions and walks to one closer to a village.
pub fn go_to_closest_village(
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
    speed: f32,
    close_enough: i32,
) -> bool {
    if memories.check(MemoryId::WalkTarget, MemoryStatus::ValuePresent) {
        return false;
    }
    let body_pos = cx.mob.base().block_pos();
    if is_village(cx, body_pos) {
        return false;
    }
    let sections = cx.mob.world.poi_sections_to_village(body_pos.section());
    let mut target: Option<Vec3> = None;
    for _ in 0..5 {
        let land_pos = random_pos::land_pos_with_weight(cx.mob, &*cx.nav, 15, 7, |mob, pos| {
            -f64::from(mob.world.poi_sections_to_village(pos.section()))
        });
        if let Some(land_pos) = land_pos {
            let land_distance = cx
                .mob
                .world
                .poi_sections_to_village(containing(land_pos).section());
            if land_distance < sections {
                target = Some(land_pos);
                break;
            }
            if land_distance == sections {
                target = Some(land_pos);
            }
        }
    }
    if let Some(pos) = target {
        memories.set(
            MemoryId::WalkTarget,
            walk_to_point(pos, speed, close_enough),
        );
    }
    true
}

// =============================================================================================
// Timed behaviors
// =============================================================================================

/// `SetWalkTargetFromBlockMemory`'s one-shot: walks to the memory's block, releasing the
/// point of interest when it is unreachable for too long.
pub fn set_walk_target_from_block_memory(
    state: &mut SetWalkTargetFromBlockMemory,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
) -> bool {
    if !memories.check(MemoryId::CantReachWalkTargetSince, MemoryStatus::Registered)
        || !memories.check(MemoryId::WalkTarget, MemoryStatus::ValueAbsent)
        || !memories.check(state.memory, MemoryStatus::ValuePresent)
    {
        return false;
    }
    let Some((dimension, target)) = global_pos(memories, state.memory) else {
        return false;
    };
    let time = cx.mob.game_time();
    let cant_reach = memories.long(MemoryId::CantReachWalkTargetSince);
    let same_dimension = dimension == cx.mob.world.context_ref().environment.dimension;
    let recently_unreachable =
        cant_reach.is_some_and(|stamp| time - stamp > i64::from(state.too_long_unreachable));
    if !same_dimension || recently_unreachable {
        release_poi(cx, memories, state.memory, time);
        return true;
    }
    let body_pos = cx.mob.base().block_pos();
    if block_distance_manhattan(target, body_pos) > state.too_far {
        let mut towards: Option<Vec3> = None;
        let mut tries = 0;
        loop {
            let far = towards.is_none_or(|pos: Vec3| {
                block_distance_manhattan(containing(pos), body_pos) > state.too_far
            });
            if !far {
                break;
            }
            towards = random_pos::default_pos_towards(
                cx.mob,
                &*cx.nav,
                15,
                7,
                bottom_center(target),
                f64::from(std::f32::consts::FRAC_PI_2),
            );
            tries += 1;
            if tries == 1000 {
                release_poi(cx, memories, state.memory, time);
                return true;
            }
        }
        if let Some(towards) = towards {
            memories.set(
                MemoryId::WalkTarget,
                walk_to_point(towards, state.speed, state.close_enough),
            );
        }
    } else if block_distance_manhattan(target, body_pos) > state.close_enough {
        memories.set(
            MemoryId::WalkTarget,
            MemoryValue::WalkTarget(WalkTarget {
                target: PositionTracker::Block(target),
                speed: state.speed,
                close_enough: state.close_enough,
            }),
        );
    }
    true
}

/// `JumpOnBed`'s `checkExtraStartConditions`: a baby with a nearby jumpable bed.
pub fn jump_on_bed_check(
    _state: &mut JumpOnBed,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
) -> bool {
    if !memories.check(MemoryId::NearestBed, MemoryStatus::ValuePresent)
        || !memories.check(MemoryId::WalkTarget, MemoryStatus::ValueAbsent)
    {
        return false;
    }
    cx.mob.mob().is_baby() && (on_or_over_bed(cx) || nearest_bed(memories).is_some())
}

/// `JumpOnBed.start`: remembers the bed, the walk time budget and the jump count (a level
/// random draw) and walks to it.
pub fn jump_on_bed_start(state: &mut JumpOnBed, cx: &mut AiCx<'_, '_>, memories: &mut Memories) {
    if let Some(bed) = nearest_bed(memories) {
        state.target_bed = Some(bed);
        state.remaining_time_to_reach_bed = 100;
        state.remaining_jumps = 3 + cx.mob.world.context().random.next_int_bounded(4);
        state.remaining_cooldown_until_next_jump = 0;
        memories.set(
            MemoryId::WalkTarget,
            MemoryValue::WalkTarget(WalkTarget {
                target: PositionTracker::Block(bed),
                speed: state.speed,
                close_enough: 0,
            }),
        );
    }
}

/// `JumpOnBed.canStillUse`.
pub fn jump_on_bed_can_still_use(
    state: &mut JumpOnBed,
    cx: &mut AiCx<'_, '_>,
    _memories: &mut Memories,
) -> bool {
    let Some(bed) = state.target_bed else {
        return false;
    };
    let over_bed = on_or_over_bed(cx);
    let tired_of_walking = !over_bed && state.remaining_time_to_reach_bed <= 0;
    let tired_of_jumping = over_bed && state.remaining_jumps <= 0;
    cx.mob.mob().is_baby() && is_jumpable(cx, bed) && !tired_of_walking && !tired_of_jumping
}

/// `JumpOnBed.tick`: walk first, then jump on the bed surface with a cooldown.
pub fn jump_on_bed_tick(state: &mut JumpOnBed, cx: &mut AiCx<'_, '_>, _memories: &mut Memories) {
    if !on_or_over_bed(cx) {
        state.remaining_time_to_reach_bed -= 1;
    } else if state.remaining_cooldown_until_next_jump > 0 {
        state.remaining_cooldown_until_next_jump -= 1;
    } else if is_jumpable(cx, cx.mob.base().block_pos()) {
        cx.jump.jump();
        state.remaining_jumps -= 1;
        state.remaining_cooldown_until_next_jump = 5;
    }
}

/// `JumpOnBed.stop`.
pub fn jump_on_bed_stop(state: &mut JumpOnBed, _cx: &mut AiCx<'_, '_>, _memories: &mut Memories) {
    state.target_bed = None;
    state.remaining_time_to_reach_bed = 0;
    state.remaining_jumps = 0;
    state.remaining_cooldown_until_next_jump = 0;
}

/// `SleepInBed`'s `checkExtraStartConditions`: awake, in the home's dimension, no recent
/// wake, on a free sleepable bed within reach.
pub fn sleep_in_bed_check(
    _state: &mut SleepInBed,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
) -> bool {
    if cx.mob.base().vehicle.is_some() {
        return false;
    }
    let Some((dimension, bed)) = global_pos(memories, MemoryId::Home) else {
        return false;
    };
    if dimension != cx.mob.world.context_ref().environment.dimension {
        return false;
    }
    let time = cx.mob.game_time();
    if let Some(last_woken) = memories.long(MemoryId::LastWoken) {
        let since = time - last_woken;
        if since > 0 && since < 100 {
            return false;
        }
    }
    let state = cx.mob.world.state(bed);
    let center = Vec3::new(
        f64::from(bed.x) + 0.5,
        f64::from(bed.y) + 0.5,
        f64::from(bed.z) + 0.5,
    );
    super::closer_than(center, cx.mob.base().pos, 2.0)
        && crate::blocks::families::state::in_static_tag(
            state,
            "minecraft:villagers_can_sleep_on_bed",
        )
        && plank_data::blocks::property_of(state, "occupied") != Some("true")
}

/// `SleepInBed.canStillUse`: still resting, above the bed and close to it.
pub fn sleep_in_bed_can_still_use(
    _state: &mut SleepInBed,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
) -> bool {
    let Some((_, bed)) = global_pos(memories, MemoryId::Home) else {
        return false;
    };
    memories.is_active(Activity::Rest)
        && cx.mob.base().pos.y > f64::from(bed.y) + 0.4
        && super::closer_than(
            Vec3::new(
                f64::from(bed.x) + 0.5,
                f64::from(bed.y) + 0.5,
                f64::from(bed.z) + 0.5,
            ),
            cx.mob.base().pos,
            1.14,
        )
}

/// `SleepInBed.start`: past the cooldown, lies down (remembering when) and forgets its walk.
pub fn sleep_in_bed_start(
    state: &mut SleepInBed,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
    time: i64,
) {
    if time > state.next_ok_start_time {
        super::door::InteractWithDoor::close_doors_in_memory(cx, memories, None, None);
        if let Some((_, bed)) = global_pos(memories, MemoryId::Home)
            && cx.mob.start_sleeping(bed)
        {
            memories.set(MemoryId::LastSlept, MemoryValue::Long(time));
        }
        memories.erase(MemoryId::WalkTarget);
        memories.erase(MemoryId::CantReachWalkTargetSince);
    }
}

/// `SleepInBed.tick`: nothing (its duration never times out).
pub fn sleep_in_bed_tick(
    _state: &mut SleepInBed,
    _cx: &mut AiCx<'_, '_>,
    _memories: &mut Memories,
) {
}

/// `SleepInBed.stop`: wakes up (stamping `LAST_WOKEN`, `Villager.stopSleeping`), with a
/// forty-tick cooldown before sleeping again.
pub fn sleep_in_bed_stop(
    state: &mut SleepInBed,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
    time: i64,
) {
    if cx.mob.is_sleeping() {
        cx.mob.stop_sleeping();
        memories.set(MemoryId::LastWoken, MemoryValue::Long(time));
        state.next_ok_start_time = time + 40;
    }
}

/// `LookAndFollowTradingPlayerSink`'s `checkExtraStartConditions` (also its `canStillUse`):
/// alive, a trading player close by, not in water nor recently hurt.
pub fn look_and_follow_trading_player_check(
    cx: &mut AiCx<'_, '_>,
    _memories: &mut Memories,
) -> bool {
    let Some(player) = trading_player(cx) else {
        return false;
    };
    let Some(facts) = cx.mob.living(player) else {
        return false;
    };
    cx.mob.is_alive()
        && !cx.mob.base().physics.in_water
        && cx.mob.mob().living.hurt_time == 0
        && super::distance_sqr(cx.mob.base().pos, facts.pos) <= 16.0
}

/// `LookAndFollowTradingPlayerSink.start`: looks at and walks to the trading player.
pub fn look_and_follow_trading_player_start(cx: &mut AiCx<'_, '_>, memories: &mut Memories) {
    follow_trading_player(cx, memories);
}

/// `LookAndFollowTradingPlayerSink.tick`: the same as its start.
pub fn look_and_follow_trading_player_tick(cx: &mut AiCx<'_, '_>, memories: &mut Memories) {
    follow_trading_player(cx, memories);
}

/// `LookAndFollowTradingPlayerSink.stop`: forgets the walk and look targets.
pub fn look_and_follow_trading_player_stop(memories: &mut Memories) {
    memories.erase(MemoryId::WalkTarget);
    memories.erase(MemoryId::LookTarget);
}

fn follow_trading_player(cx: &mut AiCx<'_, '_>, memories: &mut Memories) {
    let Some(player) = trading_player(cx) else {
        return;
    };
    memories.set(
        MemoryId::WalkTarget,
        MemoryValue::WalkTarget(WalkTarget {
            target: PositionTracker::Entity(player, false),
            speed: 0.5,
            close_enough: 2,
        }),
    );
    memories.set(
        MemoryId::LookTarget,
        MemoryValue::Look(PositionTracker::Entity(player, true)),
    );
}

/// The villager's trading customer, as an [`EntityRef`].
fn trading_player(cx: &AiCx<'_, '_>) -> Option<EntityRef> {
    let id = crate::entity::mob::kinds::villager::state(cx.mob.mob())?
        .trading_player
        .filter(|&id| id >= 0)?;
    Some(EntityRef::Player(id))
}

// =============================================================================================
// Helpers
// =============================================================================================

/// `ServerLevel.isVillage(pos)`: within one section of a village center.
fn is_village(cx: &AiCx<'_, '_>, pos: BlockPos) -> bool {
    cx.mob.world.poi_sections_to_village(pos.section()) <= 1
}

/// `SectionPos.center()`.
pub(crate) fn section_center(section: SectionPos) -> BlockPos {
    BlockPos::new(
        (section.x << 4) + 8,
        (section.y << 4) + 8,
        (section.z << 4) + 8,
    )
}

/// `BehaviorUtils.findSectionClosestToVillage(level, center, radius)`: the section of the
/// cube with the smallest village distance below the center's (the first in cube order on a
/// tie), or the center itself.
pub(crate) fn section_closest_to_village(
    world: &dyn crate::world::BlockWorld,
    center: SectionPos,
    radius: i32,
) -> SectionPos {
    let distance = world.poi_sections_to_village(center);
    let mut best: Option<(i32, SectionPos)> = None;
    for z in (center.z - radius)..=(center.z + radius) {
        for y in (center.y - radius)..=(center.y + radius) {
            for x in (center.x - radius)..=(center.x + radius) {
                let section = SectionPos::new(x, y, z);
                let found = world.poi_sections_to_village(section);
                if found < distance && best.is_none_or(|(best_distance, _)| found < best_distance) {
                    best = Some((found, section));
                }
            }
        }
    }
    best.map_or(center, |(_, section)| section)
}

/// `AcquirePoi.findPathToPois(body, pois)`: a path to any of the positions, with the largest
/// valid range of their type (the navigator's multi-target search).
pub fn find_path_to_pois(
    cx: &mut AiCx<'_, '_>,
    kind: PoiKind,
    pois: &[BlockPos],
) -> Option<crate::entity::ai::path::path::Path> {
    if pois.is_empty() {
        return None;
    }
    let max_range = kind.valid_range().max(1);
    cx.nav.create_path_to_positions(cx.mob, pois, max_range)
}

/// `Collections.shuffle(list, random)`: from the end, swap each entry with a draw in `0..=i`.
pub fn shuffle_positions(positions: &mut [BlockPos], e: &mut JavaRandom) {
    for i in (1..positions.len()).rev() {
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_possible_wrap,
            reason = "i fits an i32"
        )]
        let bound = i as i32 + 1;
        #[allow(clippy::cast_sign_loss, reason = "nextInt returns 0..bound")]
        let j = e.next_int(bound) as usize;
        positions.swap(i, j);
    }
}

/// `WalkTarget` targeting the memory's block: the global position's block.
fn global_pos(memories: &Memories, memory: MemoryId) -> Option<(String, BlockPos)> {
    match memories.get(memory) {
        Some(MemoryValue::GlobalPos { dimension, pos }) => Some((dimension.clone(), *pos)),
        _ => None,
    }
}

/// `body.releasePoi(memoryType); memory.erase(); cantReachSince.set(timestamp)`.
fn release_poi(cx: &mut AiCx<'_, '_>, memories: &mut Memories, memory: MemoryId, time: i64) {
    if let Some((dimension, pos)) = global_pos(memories, memory) {
        let claim = villager::PoiClaim {
            pos,
            memory,
            profession: villager::state(cx.mob.mob()).map_or(0, |state| state.data.profession),
            villager: cx.mob.id,
        };
        villager::release_poi(&mut *cx.mob.world, &dimension, claim);
    }
    memories.erase(memory);
    memories.set(MemoryId::CantReachWalkTargetSince, MemoryValue::Long(time));
}

/// The nearest bed memory.
fn nearest_bed(memories: &Memories) -> Option<BlockPos> {
    match memories.get(MemoryId::NearestBed) {
        Some(MemoryValue::Pos(pos)) => Some(*pos),
        _ => None,
    }
}

/// `isJumpable`: the state is in `#minecraft:villager_babies_can_jump_on_bed`.
fn is_jumpable(cx: &AiCx<'_, '_>, pos: BlockPos) -> bool {
    crate::blocks::families::state::in_static_tag(
        cx.mob.world.state(pos),
        "minecraft:villager_babies_can_jump_on_bed",
    )
}

/// `onOrOverBed`: the mob's block or the one below is a jumpable bed.
fn on_or_over_bed(cx: &AiCx<'_, '_>) -> bool {
    let pos = cx.mob.base().block_pos();
    is_jumpable(cx, pos) || is_jumpable(cx, BlockPos::new(pos.x, pos.y - 1, pos.z))
}

/// `noCollision(body)` at `pos`: the mob's box moved there collides with nothing.
fn can_stand_without_collision(cx: &mut AiCx<'_, '_>, pos: BlockPos) -> bool {
    let base = cx.mob.base();
    let current = base.bounding_box();
    let offset = Vec3::new(
        f64::from(pos.x) - base.pos.x,
        f64::from(pos.y) - base.pos.y,
        f64::from(pos.z) - base.pos.z,
    );
    let moved = [
        current[0] + offset.x,
        current[1] + offset.y,
        current[2] + offset.z,
        current[3] + offset.x,
        current[4] + offset.y,
        current[5] + offset.z,
    ];
    crate::entity::physics::collide::no_collision(
        cx.mob.world,
        &moved,
        &crate::entity::physics::shapes::CollisionContext::empty(),
    )
}

/// Another mob's interaction target memory.
fn interaction_target(cx: &mut AiCx<'_, '_>, friend: EntityRef) -> Option<EntityRef> {
    let mut found = None;
    with_other_memories(cx, friend, |memories| {
        found = memories.entity(MemoryId::InteractionTarget);
    });
    found
}

/// `findSomeoneBeingChased`: the baby most chased (a stable sort by chaser count keeps the
/// source's hash order out; a documented difference), the first with 1..=5 chasers.
fn someone_being_chased(cx: &mut AiCx<'_, '_>, friends: &[EntityRef]) -> Option<EntityRef> {
    let mut chased: Vec<(EntityRef, i32)> = Vec::new();
    for &friend in friends {
        if let Some(target) = interaction_target(cx, friend) {
            if let Some(entry) = chased.iter_mut().find(|(kid, _)| *kid == target) {
                entry.1 += 1;
            } else {
                chased.push((target, 1));
            }
        }
    }
    chased.sort_by_key(|&(_, count)| count);
    chased
        .into_iter()
        .find(|&(_, count)| count > 0 && count <= 5)
        .map(|(kid, _)| kid)
}

/// `chaseKid`: targets, looks at and walks to the kid.
fn chase_kid(_cx: &mut AiCx<'_, '_>, memories: &mut Memories, kid: EntityRef) {
    memories.set(MemoryId::InteractionTarget, MemoryValue::Entity(kid));
    memories.set(
        MemoryId::LookTarget,
        MemoryValue::Look(PositionTracker::Entity(kid, true)),
    );
    memories.set(
        MemoryId::WalkTarget,
        MemoryValue::WalkTarget(WalkTarget {
            target: PositionTracker::Entity(kid, false),
            speed: 0.6,
            close_enough: 1,
        }),
    );
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::super::walk_target;
    use super::*;
    use crate::entity::EntityKind;
    use crate::entity::ai::brain::activity::ActivitySpec;
    use crate::entity::ai::brain::villager::{ADULT_SCHEDULE, BABY_SCHEDULE};
    use crate::entity::ai::brain::{Brain, BrainSpec};
    use crate::entity::ai::test_support::Harness;
    use crate::util::java_random::JavaRandom;
    use crate::world::BlockWorld;

    const PLAYER: i32 = 900;

    fn harness() -> Harness {
        let mut h = Harness::new("minecraft:villager", Vec3::new(0.5, 64.0, 0.5));
        h.world.seed_randoms(11, 22, 33);
        h
    }

    fn bed(occupied: bool) -> u16 {
        let value = if occupied { "true" } else { "false" };
        plank_data::blocks::block("minecraft:red_bed")
            .unwrap()
            .state_with(&[("part", "head"), ("occupied", value)])
            .unwrap()
    }

    fn floor(h: &mut Harness) {
        for x in -16..16 {
            for z in -16..16 {
                h.world.put(
                    BlockPos::new(x, 63, z),
                    plank_data::blocks::default_state("minecraft:stone").unwrap(),
                );
            }
        }
    }

    fn with_villager(h: &mut Harness, f: impl FnOnce(&mut villager::VillagerState)) {
        let id = h.id;
        let Some(crate::entity::EntityKind::Mob(mob)) =
            h.world.context().entities.get_mut(id).map(|e| &mut e.kind)
        else {
            panic!("not a mob");
        };
        f(villager::state_mut(mob).unwrap());
    }

    fn memories(ids: &[MemoryId]) -> Memories {
        let mut memories = Memories::default();
        for &id in ids {
            memories.register(id);
        }
        memories
    }

    fn home(pos: BlockPos) -> MemoryValue {
        MemoryValue::GlobalPos {
            dimension: "minecraft:overworld".to_owned(),
            pos,
        }
    }

    /// `Villager.releasePoi` looks in the level of the memory and at the type of the place: a
    /// villager that changed dimension, or whose bed became something else, frees nobody's
    /// place here.
    #[test]
    fn an_unreachable_place_is_released_in_its_level_and_by_its_type() {
        let place = BlockPos::new(3, 64, 0);
        let mut left = Vec::new();
        for (dimension, kind) in [
            ("minecraft:overworld", PoiKind::Home),
            ("minecraft:overworld", PoiKind::Farmer),
            ("minecraft:the_nether", PoiKind::Home),
        ] {
            let mut h = harness();
            h.world.poi_mut().add(place, kind);
            h.world
                .poi_mut()
                .take(|k| k == kind, |_, _| true, place, 1, 7)
                .unwrap();
            let mut memories = memories(&[MemoryId::Home, MemoryId::CantReachWalkTargetSince]);
            memories.set(
                MemoryId::Home,
                MemoryValue::GlobalPos {
                    dimension: dimension.to_owned(),
                    pos: place,
                },
            );
            h.run(|cx| release_poi(cx, &mut memories, MemoryId::Home, 5));
            let asked = h
                .world
                .context()
                .events
                .entities
                .events()
                .iter()
                .filter(|event| {
                    matches!(event, crate::entity::events::EntityEvent::ReleasePoi { .. })
                })
                .count();
            left.push((
                h.world.poi().unwrap().free_tickets(place).unwrap(),
                asked,
                memories.has(MemoryId::Home),
            ));
        }
        assert_eq!(
            left,
            [(1, 0, false), (0, 0, false), (0, 1, false)],
            "free tickets here, releases for another level, memory: a bed, another place, a bed \
             of the nether"
        );
    }

    #[test]
    fn m11e_ba_villager_spawns_with_the_brain_and_sensors() {
        use crate::entity::ai::brain::sensor::SensorKind;
        let mut h = harness();
        h.mob(|mob| {
            let brain = mob
                .mob()
                .ai
                .as_deref()
                .and_then(|ai| ai.brain.as_deref())
                .expect("the villager brain");
            let kinds: Vec<SensorKind> = brain.sensors().iter().map(|sensor| sensor.kind).collect();
            assert_eq!(
                kinds,
                crate::entity::ai::brain::villager::SENSORS.to_vec(),
                "the source sensor order"
            );
            assert!(brain.has_activity(Activity::Work));
            assert!(!brain.has_activity(Activity::Play));
        });
    }

    #[test]
    fn m11e_ba_refresh_swaps_baby_and_adult_packages() {
        let mut h = harness();
        let mut brain = h.mob(|mob| {
            mob.mob_mut()
                .ai
                .as_deref_mut()
                .and_then(|ai| ai.brain.take())
                .expect("the villager brain")
        });
        // An adult's first refresh keeps the work package and sets the schedule.
        h.run(|cx| villager::refresh_brain(cx.mob, &mut brain));
        assert!(brain.has_activity(Activity::Work));
        assert!(brain.has_schedule());
        // A baby's swaps to play.
        h.mob(|mob| mob.mob_mut().mob.ageable.as_mut().unwrap().age = -24000);
        h.run(|cx| villager::refresh_brain(cx.mob, &mut brain));
        assert!(brain.has_activity(Activity::Play));
        assert!(!brain.has_activity(Activity::Work));
    }
    #[test]
    fn m11e_ba_schedule_samples_the_timeline_with_the_midnight_wrap() {
        let cases: &[(i64, Activity)] = &[
            (0, Activity::Rest),
            (9, Activity::Rest),
            (10, Activity::Idle),
            (1999, Activity::Idle),
            (2000, Activity::Work),
            (8999, Activity::Work),
            (9000, Activity::Meet),
            (10999, Activity::Meet),
            (11000, Activity::Idle),
            (11999, Activity::Idle),
            (12000, Activity::Rest),
            (23999, Activity::Rest),
            (24000, Activity::Rest),
            (24010, Activity::Idle),
            (26000, Activity::Work),
            (-1, Activity::Rest),
        ];
        for &(time, expected) in cases {
            assert_eq!(
                crate::entity::ai::brain::activity::schedule_activity(ADULT_SCHEDULE, time),
                expected,
                "adult at {time}"
            );
        }
        assert_eq!(
            crate::entity::ai::brain::activity::schedule_activity(BABY_SCHEDULE, 3000),
            Activity::Play
        );
        assert_eq!(
            crate::entity::ai::brain::activity::schedule_activity(BABY_SCHEDULE, 12000),
            Activity::Rest
        );
    }

    fn schedule_spec() -> BrainSpec {
        BrainSpec {
            sensors: &[],
            activities: vec![
                ActivitySpec::new(Activity::Work, vec![]),
                ActivitySpec::new(Activity::Rest, vec![]),
                ActivitySpec::new(Activity::Meet, vec![]),
                ActivitySpec::new(Activity::Idle, vec![]),
            ],
            core: Activity::Core,
            default: Activity::Idle,
        }
    }

    #[test]
    fn m11e_ba_schedule_update_is_throttled_to_twenty_ticks() {
        let mut brain = Brain::new(&schedule_spec(), &mut JavaRandom::new(0));
        brain.set_schedule(ADULT_SCHEDULE);
        assert!(brain.has_schedule());
        brain.update_activity_from_schedule(100, 2000);
        assert!(brain.is_active(Activity::Work), "first update runs");
        brain.update_activity_from_schedule(120, 12000);
        assert!(
            brain.is_active(Activity::Work),
            "20 ticks is not more than 20"
        );
        brain.update_activity_from_schedule(121, 12000);
        assert!(brain.is_active(Activity::Rest), "21 ticks later");
        // A requirement the activity does not meet falls back to the default.
        let mut spec = schedule_spec();
        spec.activities[0].requirements = vec![(MemoryId::Home, MemoryStatus::ValuePresent)];
        let mut brain = Brain::new(&spec, &mut JavaRandom::new(0));
        brain.set_schedule(ADULT_SCHEDULE);
        brain.update_activity_from_schedule(100, 2000);
        assert!(brain.is_active(Activity::Idle));
        assert!(!brain.is_active(Activity::Work));
    }

    #[test]
    fn m11e_ba_brain_applies_the_schedule_update_from_the_behavior() {
        let mut h = harness();
        // Every activity carries the update one-shot at 99, as the source packages do.
        let package = |activity| {
            ActivitySpec::new(
                activity,
                vec![(
                    99,
                    super::super::villager::VillagerBehavior::UpdateActivityFromSchedule.node(),
                )],
            )
        };
        let spec = BrainSpec {
            sensors: &[],
            activities: vec![
                package(Activity::Idle),
                package(Activity::Rest),
                package(Activity::Work),
            ],
            core: Activity::Core,
            default: Activity::Idle,
        };
        let mut brain = Brain::new(&spec, &mut JavaRandom::new(0));
        brain.set_schedule(ADULT_SCHEDULE);
        h.world.set_game_time(21);
        h.world.context().environment.day_time = 12000;
        h.run(|cx| brain.tick(cx));
        assert!(
            brain.is_active(Activity::Rest),
            "the behavior applied at 21"
        );
        // The twenty-tick throttle: another tick at 30 does not update.
        h.world.context().environment.day_time = 2000;
        h.world.set_game_time(30);
        h.run(|cx| brain.tick(cx));
        assert!(brain.is_active(Activity::Rest), "still throttled at 30");
        h.world.set_game_time(42);
        h.run(|cx| brain.tick(cx));
        assert!(brain.is_active(Activity::Work), "updated at 42");
    }

    #[test]
    fn m11e_ba_update_activity_from_schedule_requests_the_brain() {
        let mut m = Memories::default();
        assert!(update_activity_from_schedule(&mut m));
        assert!(m.take_schedule_update());
        assert!(!m.take_schedule_update(), "taken once");
    }

    #[test]
    fn sleeping_pose_and_bed_position_reach_the_clients() {
        use crate::entity::data::{DataValue, index};
        let mut h = harness();
        let bed_pos = BlockPos::new(0, 64, 0);
        h.world.put(bed_pos, bed(false));
        let type_id = h.mob(|mob| mob.base().type_id);
        let pose = index(type_id, "DATA_POSE").unwrap();
        let sleeping = index(type_id, "SLEEPING_POS_ID").unwrap();
        // Off-centre, as a villager arriving at the bed is.
        h.run(|cx| cx.mob.base_mut().pos = Vec3::new(0.9, 64.0, 0.2));
        h.run(|cx| {
            let _ = cx.mob.base_mut().data.pack_dirty();
            assert!(cx.mob.start_sleeping(bed_pos));
        });
        let pos = h.mob(|mob| mob.base().pos);
        assert_eq!((pos.x, pos.z), (0.5, 0.5), "centred on the bed");
        assert!((pos.y - 64.6875).abs() < 1e-9, "lying height: {}", pos.y);
        let size = h.mob(|mob| (mob.base().width, mob.base().height));
        assert_eq!(size, (0.2, 0.2), "the sleeping box");
        let packed = h.mob(|mob| mob.base().data.clone().pack_dirty());
        assert!(packed.contains(&(pose, DataValue::Int(2))), "pose sleeping");
        let mut expected = vec![1];
        expected.extend_from_slice(&(64_i64).to_be_bytes());
        assert!(packed.contains(&(sleeping, DataValue::Encoded(expected))));
        // Waking sends the standing pose and the empty position, not nothing.
        h.run(|cx| {
            let _ = cx.mob.base_mut().data.pack_dirty();
            cx.mob.stop_sleeping();
        });
        let packed = h.mob(|mob| mob.base().data.clone().pack_dirty());
        assert!(packed.contains(&(pose, DataValue::Int(0))), "pose standing");
        assert!(packed.contains(&(sleeping, DataValue::Encoded(vec![0]))));
        let size = h.mob(|mob| (mob.base().width, mob.base().height));
        assert_eq!(size, (0.6, 1.95), "the standing box again");
    }

    #[test]
    fn m11e_ba_wake_up_stops_sleeping_only_outside_rest() {
        let mut h = harness();
        h.world.put(BlockPos::new(0, 64, 0), bed(false));
        h.run(|cx| assert!(cx.mob.start_sleeping(BlockPos::new(0, 64, 0))));
        let mut m = Memories::default();
        m.set_active_activities(Activity::Rest.bit());
        h.run(|cx| assert!(!wake_up(cx, &mut m)));
        assert!(h.mob(|mob| mob.is_sleeping()), "still resting");
        m.set_active_activities(Activity::Idle.bit());
        h.run(|cx| assert!(wake_up(cx, &mut m)));
        assert!(!h.mob(|mob| mob.is_sleeping()));
        assert_eq!(
            plank_data::blocks::property_of(h.world.state(BlockPos::new(0, 64, 0)), "occupied"),
            Some("false"),
            "the bed is free again"
        );
        h.run(|cx| assert!(!wake_up(cx, &mut m), "awake: nothing to do"));
    }

    /// A sleeping villager does not set out for a wanted item beside the bed (Paper's
    /// not-sleeping predicate on `GoToWantedItem`); awake, the same item draws a walk target.
    #[test]
    fn a_sleeping_villager_does_not_go_for_a_wanted_item() {
        let mut h = harness();
        floor(&mut h);
        let bed_pos = BlockPos::new(0, 64, 0);
        h.world.put(bed_pos, bed(false));
        // Rest time of day, settled while awake so the schedule is in Rest before bed.
        h.world.set_game_time(13_000);
        h.world.context().environment.day_time = 13_000;
        h.world.step(21);
        // The bed is the villager's home (as it is for a villager sleeping in it).
        let Some(crate::entity::EntityKind::Mob(record)) = h
            .world
            .context()
            .entities
            .get_mut(h.id)
            .map(|entity| &mut entity.kind)
        else {
            panic!("the villager");
        };
        let brain = record
            .ai
            .as_deref_mut()
            .and_then(|ai| ai.brain.as_deref_mut())
            .expect("the villager brain");
        brain.memories.set(MemoryId::Home, home(bed_pos));
        h.run(|cx| cx.mob.base_mut().pos = Vec3::new(0.9, 64.0, 0.2));
        h.run(|cx| assert!(cx.mob.start_sleeping(bed_pos)));
        // A bread item on the floor, a few blocks from the bed: food a villager wants.
        let item_id = h.world.context().entity_ids.next();
        let stack = plank_items::ItemStack::of(
            plank_items::ItemId::from_name("minecraft:bread").unwrap(),
            1,
        );
        let spawn = crate::entity::item::SpawnSpec {
            pos: [4.5, 64.0, 0.5],
            motion: [0.0; 3],
            pickup_delay: 10,
            thrower: None,
        };
        let item = crate::entity::item::new_entity(
            item_id,
            0x6000 + u128::from(item_id.unsigned_abs()),
            stack,
            &spawn,
            0.0,
        );
        crate::entity::add_fresh_entity(&mut h.world, item);
        let has_walk_target = |h: &mut Harness| {
            h.mob(|mob| {
                mob.mob()
                    .ai
                    .as_deref()
                    .and_then(|ai| ai.brain.as_deref())
                    .is_some_and(|brain| brain.memories.has(MemoryId::WalkTarget))
            })
        };
        h.world.step(25);
        assert!(h.mob(|mob| mob.is_sleeping()), "still resting");
        let pos = h.mob(|mob| mob.base().pos);
        assert_eq!(
            (pos.x, pos.z),
            (0.5, 0.5),
            "still lying in the bed: {pos:?}"
        );
        assert!(
            pos.y > 64.4 && pos.y <= 64.6875,
            "on the bed, not the floor: {pos:?}"
        );
        assert!(
            !has_walk_target(&mut h),
            "no walk to the wanted item while sleeping"
        );
        assert!(
            h.world.context_ref().entities.get(item_id).is_some(),
            "the bread was not picked up"
        );
        // Awake in the morning (the schedule leaves Rest within twenty ticks), the same
        // item draws the walk (polled: the sink consumes the target once it is reached).
        h.run(|cx| cx.mob.stop_sleeping());
        // It stands east of the bed: the pickup box (half width 0.3, inflated by 1) then
        // reaches x 2.8, so an item at 2.5 (from 2.375) would be taken without a walk.
        assert_eq!(h.mob(|mob| mob.base().pos.x), 1.5);
        h.world.set_game_time(25_000);
        h.world.context().environment.day_time = 1_000;
        let mut drawn = false;
        for _ in 0..45 {
            h.world.step(1);
            if has_walk_target(&mut h) {
                drawn = true;
                break;
            }
        }
        assert!(drawn, "the awake villager goes for the item");
    }

    /// `Villager.stopSleeping`: waking stamps `LAST_WOKEN` with the game time, and
    /// `SleepInBed.checkExtraStartConditions` then refuses a new sleep for 100 ticks.
    #[test]
    fn waking_stamps_last_woken_and_blocks_sleep_for_100_ticks() {
        let mut h = harness();
        let bed_pos = BlockPos::new(0, 64, 0);
        h.world.put(bed_pos, bed(false));
        let mut m = memories(&[
            MemoryId::Home,
            MemoryId::LastWoken,
            MemoryId::LastSlept,
            MemoryId::WalkTarget,
            MemoryId::CantReachWalkTargetSince,
        ]);
        m.set(MemoryId::Home, home(bed_pos));
        m.set_active_activities(Activity::Rest.bit());
        h.world.set_game_time(1000);
        h.run(|cx| assert!(cx.mob.start_sleeping(bed_pos)));
        // `WakeUp` outside REST stamps the wake time.
        m.set_active_activities(Activity::Idle.bit());
        h.run(|cx| assert!(wake_up(cx, &mut m)));
        assert_eq!(
            m.long(MemoryId::LastWoken),
            Some(1000),
            "WakeUp stamps LAST_WOKEN"
        );
        // `SleepInBed.stop` stamps it too (its timestamp is the game time).
        h.run(|cx| assert!(cx.mob.start_sleeping(bed_pos)));
        let mut state = SleepInBed::INITIAL;
        h.run(|cx| sleep_in_bed_stop(&mut state, cx, &mut m, 2000));
        assert_eq!(
            m.long(MemoryId::LastWoken),
            Some(2000),
            "the stop stamps LAST_WOKEN"
        );
        // The 100-tick refusal reads the stamp: still refused at +99, allowed at +100.
        h.world.context().entities.get_mut(h.id).unwrap().base.pos = Vec3::new(0.5, 64.6, 0.5);
        h.world.set_game_time(2099);
        h.run(|cx| {
            assert!(
                !sleep_in_bed_check(&mut state, cx, &mut m),
                "99 ticks after waking"
            );
        });
        h.world.set_game_time(2100);
        h.run(|cx| {
            assert!(
                sleep_in_bed_check(&mut state, cx, &mut m),
                "100 ticks after waking"
            );
        });
    }

    #[test]
    fn m11e_ba_sleep_in_bed_checks_starts_and_stops() {
        let mut h = harness();
        let bed_pos = BlockPos::new(0, 64, 0);
        h.world.put(bed_pos, bed(false));
        let mut m = memories(&[
            MemoryId::Home,
            MemoryId::LastWoken,
            MemoryId::LastSlept,
            MemoryId::WalkTarget,
            MemoryId::CantReachWalkTargetSince,
        ]);
        m.set(MemoryId::Home, home(bed_pos));
        // Above the bed, as a villager standing on it.
        let id = h.id;
        h.world.context().entities.get_mut(id).unwrap().base.pos = Vec3::new(0.5, 64.6, 0.5);
        m.set_active_activities(Activity::Rest.bit());
        let mut state = SleepInBed::INITIAL;
        h.run(|cx| assert!(sleep_in_bed_check(&mut state, cx, &mut m)));
        // Recently woken: refused.
        m.set(MemoryId::LastWoken, MemoryValue::Long(90));
        h.world.set_game_time(100);
        h.run(|cx| assert!(!sleep_in_bed_check(&mut state, cx, &mut m)));
        m.set(MemoryId::LastWoken, MemoryValue::Long(0));
        h.run(|cx| assert!(sleep_in_bed_check(&mut state, cx, &mut m)));
        // Still resting and on the bed: can still use.
        h.run(|cx| assert!(sleep_in_bed_can_still_use(&mut state, cx, &mut m)));
        h.run(|cx| {
            sleep_in_bed_start(&mut state, cx, &mut m, 101);
        });
        assert_eq!(m.long(MemoryId::LastSlept), Some(101));
        assert!(h.mob(|mob| mob.is_sleeping()));
        assert_eq!(
            plank_data::blocks::property_of(h.world.state(bed_pos), "occupied"),
            Some("true")
        );
        h.run(|cx| {
            sleep_in_bed_stop(&mut state, cx, &mut m, 200);
        });
        assert!(!h.mob(|mob| mob.is_sleeping()));
        // The forty-tick cooldown: no start before 240.
        h.run(|cx| {
            sleep_in_bed_start(&mut state, cx, &mut m, 220);
        });
        assert!(!h.mob(|mob| mob.is_sleeping()));
        h.run(|cx| {
            sleep_in_bed_start(&mut state, cx, &mut m, 241);
        });
        assert!(h.mob(|mob| mob.is_sleeping()));
    }

    #[test]
    fn m11e_ba_sleep_in_bed_refuses_an_occupied_bed() {
        let mut h = harness();
        let bed_pos = BlockPos::new(0, 64, 0);
        h.world.put(bed_pos, bed(true));
        let mut m = memories(&[
            MemoryId::Home,
            MemoryId::LastWoken,
            MemoryId::LastSlept,
            MemoryId::WalkTarget,
            MemoryId::CantReachWalkTargetSince,
        ]);
        m.set(MemoryId::Home, home(bed_pos));
        m.set_active_activities(Activity::Rest.bit());
        let mut state = SleepInBed::INITIAL;
        h.run(|cx| assert!(!sleep_in_bed_check(&mut state, cx, &mut m)));
    }

    #[test]
    fn m11e_ba_jump_on_bed_counts_jumps_on_the_bed_surface() {
        let mut h = harness();
        h.world.put(BlockPos::new(0, 64, 0), bed(false));
        h.mob(|mob| mob.mob_mut().mob.ageable.as_mut().unwrap().age = -24000);
        let mut m = memories(&[MemoryId::NearestBed, MemoryId::WalkTarget]);
        m.set(
            MemoryId::NearestBed,
            MemoryValue::Pos(BlockPos::new(0, 64, 0)),
        );
        let mut state = JumpOnBed::INITIAL;
        h.run(|cx| assert!(jump_on_bed_check(&mut state, cx, &mut m)));
        h.run(|cx| jump_on_bed_start(&mut state, cx, &mut m));
        assert_eq!(walk_target(&m).unwrap().close_enough, 0);
        assert_eq!(walk_target(&m).unwrap().speed, 0.5);
        // The jump count is 3 + a level random draw in 0..4.
        let jumps = state.remaining_jumps;
        assert!((3..7).contains(&jumps));
        h.run(|cx| assert!(jump_on_bed_can_still_use(&mut state, cx, &mut m)));
        // Standing on the bed: the first tick jumps and starts a five-tick cooldown.
        h.run(|cx| jump_on_bed_tick(&mut state, cx, &mut m));
        assert_eq!(state.remaining_jumps, jumps - 1);
        assert_eq!(state.remaining_cooldown_until_next_jump, 5);
        for _ in 0..5 {
            h.run(|cx| jump_on_bed_tick(&mut state, cx, &mut m));
        }
        assert_eq!(state.remaining_cooldown_until_next_jump, 0);
        h.run(|cx| jump_on_bed_stop(&mut state, cx, &mut m));
        assert_eq!(state.target_bed, None);
    }

    #[test]
    fn m11e_ba_village_bound_random_stroll_walks_within_the_village() {
        let mut h = harness();
        floor(&mut h);
        h.nav.stable = true;
        let mut m = memories(&[MemoryId::WalkTarget]);
        h.run(|cx| assert!(village_bound_random_stroll(cx, &mut m, 0.5, 10, 7)));
        let walk = walk_target(&m).expect("a walk target");
        assert_eq!(walk.speed, 0.5);
        assert_eq!(walk.close_enough, 0);
        // With a walk target the one-shot refuses.
        h.run(|cx| assert!(!village_bound_random_stroll(cx, &mut m, 0.5, 10, 7)));
    }

    /// Outside a village the stroll heads for the closest village section with
    /// `DefaultRandomPos.getPosTowards`, which leaves a candidate where it was drawn;
    /// `LandRandomPos`, the in-village choice, lifts one inside a block up out of it. In solid
    /// stone from y 57 to 71 that separates them: lifted targets stand on top, at 72.
    #[test]
    fn a_stroll_towards_a_village_does_not_lift_a_position_out_of_blocks() {
        let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
        for (village, lifted) in [
            (BlockPos::new(56, 64, 0), false),
            (BlockPos::new(0, 64, 0), true),
        ] {
            let mut h = harness();
            h.nav.stable = true;
            for x in -16..=16 {
                for y in 57..=71 {
                    for z in -16..=16 {
                        h.world.put(BlockPos::new(x, y, z), stone);
                    }
                }
            }
            h.world.poi_mut().add(village, PoiKind::Home);
            h.world
                .poi_mut()
                .take(|k| k == PoiKind::Home, |_, _| true, village, 1, 7)
                .unwrap();
            let mut m = memories(&[MemoryId::WalkTarget]);
            h.run(|cx| assert!(village_bound_random_stroll(cx, &mut m, 0.5, 10, 7)));
            let Some(PositionTracker::Block(target)) = walk_target(&m).map(|walk| walk.target)
            else {
                panic!("a block walk target, village at {village:?}");
            };
            assert_eq!(target.y == 72, lifted, "{target:?}, village at {village:?}");
        }
    }

    #[test]
    fn m11e_ba_inside_brownian_walk_needs_a_covered_spot() {
        let mut h = harness();
        floor(&mut h);
        h.nav.stable = true;
        let mut m = memories(&[MemoryId::WalkTarget]);
        // Open sky: nothing.
        h.run(|cx| assert!(!inside_brownian_walk(cx, &mut m, 0.5)));
        assert!(!m.has(MemoryId::WalkTarget));
        // Cover the 3x3x3 box: the first standable position is chosen.
        let pos = h.mob(|mob| mob.base().block_pos());
        for y in -1..=1 {
            for z in -1..=1 {
                for x in -1..=1 {
                    h.world
                        .set_sky_light(BlockPos::new(pos.x + x, pos.y + y, pos.z + z), 0);
                }
            }
        }
        h.run(|cx| assert!(inside_brownian_walk(cx, &mut m, 0.5)));
        let walk = walk_target(&m).expect("a walk target");
        assert_eq!(walk.speed, 0.5);
        assert_eq!(walk.close_enough, 0);
    }

    #[test]
    fn m11e_ba_set_walk_target_from_block_memory_walks_to_the_home() {
        let mut h = harness();
        floor(&mut h);
        let mut m = memories(&[
            MemoryId::CantReachWalkTargetSince,
            MemoryId::WalkTarget,
            MemoryId::Home,
        ]);
        let bed_pos = BlockPos::new(5, 64, 5);
        m.set(MemoryId::Home, home(bed_pos));
        let mut state = SetWalkTargetFromBlockMemory::home();
        h.run(|cx| assert!(set_walk_target_from_block_memory(&mut state, cx, &mut m)));
        let walk = walk_target(&m).unwrap();
        assert_eq!(walk.target, PositionTracker::Block(bed_pos));
        assert_eq!(walk.close_enough, 1);
        assert_eq!(walk.speed, 0.5);
        // Unreachable for too long: the memory is released and forgotten.
        m.erase(MemoryId::WalkTarget);
        m.set(MemoryId::CantReachWalkTargetSince, MemoryValue::Long(-2000));
        h.run(|cx| assert!(set_walk_target_from_block_memory(&mut state, cx, &mut m)));
        assert!(!m.has(MemoryId::Home));
        assert!(m.has(MemoryId::CantReachWalkTargetSince));
        assert!(!m.has(MemoryId::WalkTarget));
    }

    #[test]
    fn m11e_ba_look_and_follow_trading_player_targets_the_customer() {
        let mut h = harness();
        h.world.add_player(crate::world::PlayerFacts::standing(
            PLAYER,
            Vec3::new(1.0, 64.0, 1.0),
        ));
        with_villager(&mut h, |state| state.trading_player = Some(PLAYER));
        let mut m = memories(&[MemoryId::WalkTarget, MemoryId::LookTarget]);
        h.run(|cx| assert!(look_and_follow_trading_player_check(cx, &mut m)));
        h.run(|cx| look_and_follow_trading_player_start(cx, &mut m));
        let walk = walk_target(&m).unwrap();
        assert_eq!(
            walk.target,
            PositionTracker::Entity(EntityRef::Player(PLAYER), false)
        );
        assert_eq!(walk.speed, 0.5);
        assert_eq!(walk.close_enough, 2);
        assert_eq!(
            m.get(MemoryId::LookTarget),
            Some(&MemoryValue::Look(PositionTracker::Entity(
                EntityRef::Player(PLAYER),
                true
            )))
        );
        look_and_follow_trading_player_stop(&mut m);
        assert!(!m.has(MemoryId::WalkTarget));
        assert!(!m.has(MemoryId::LookTarget));
        // Without a customer it refuses.
        with_villager(&mut h, |state| state.trading_player = None);
        h.run(|cx| assert!(!look_and_follow_trading_player_check(cx, &mut m)));
    }

    #[test]
    fn m11e_ba_set_closest_home_as_walk_target_takes_a_reachable_poi() {
        let mut h = harness();
        floor(&mut h);
        h.world.set_game_time(20);
        h.world.add_poi(BlockPos::new(6, 64, 6), PoiKind::Home);
        h.nav.path = Some(crate::entity::ai::path::path::Path::new(
            Vec::new(),
            BlockPos::new(6, 64, 6),
            true,
        ));
        let mut m = memories(&[MemoryId::WalkTarget, MemoryId::Home]);
        let mut state = ClosestHomeAsWalkTarget::new(0.5);
        h.run(|cx| assert!(set_closest_home_as_walk_target(&mut state, cx, &mut m)));
        let walk = walk_target(&m).unwrap();
        assert_eq!(walk.target, PositionTracker::Block(BlockPos::new(6, 64, 6)));
        assert_eq!(walk.close_enough, 1);
        // Twenty ticks must pass before the next attempt.
        let before = state.last_update;
        h.run(|cx| assert!(!set_closest_home_as_walk_target(&mut state, cx, &mut m)));
        assert_eq!(state.last_update, before);
    }

    #[test]
    fn m11e_ba_play_tag_chases_a_friend_on_a_zero_roll() {
        let mut h = harness();
        h.mob(|mob| mob.mob_mut().mob.ageable.as_mut().unwrap().age = -24000);
        let friend = h
            .world
            .add_mob("minecraft:villager", Vec3::new(1.5, 64.0, 0.5));
        // The first level-random draw must be 0 for the one-shot to act.
        let seed = (0..1000)
            .find(|seed| {
                let mut random = crate::loot::random::LegacyRandom::new(*seed);
                crate::loot::random::RandomSource::next_int_bounded(&mut random, 10) == 0
            })
            .unwrap();
        h.world.context().random = crate::loot::random::LegacyRandom::new(seed);
        let mut m = memories(&[
            MemoryId::VisibleVillagerBabies,
            MemoryId::WalkTarget,
            MemoryId::LookTarget,
            MemoryId::InteractionTarget,
        ]);
        m.set(
            MemoryId::VisibleVillagerBabies,
            MemoryValue::Entities(vec![EntityRef::Stored(friend)]),
        );
        h.run(|cx| assert!(play_tag_with_other_kids(cx, &mut m)));
        assert_eq!(
            m.entity(MemoryId::InteractionTarget),
            Some(EntityRef::Stored(friend))
        );
        assert!(m.has(MemoryId::WalkTarget));
        assert!(m.has(MemoryId::LookTarget));
    }

    #[test]
    fn m11e_ba_play_tag_ties_keep_the_insertion_order() {
        // The source's HashMap of chased kids iterates by identity hash, which no run can
        // reproduce; Plank keeps insertion order and the stable sort by chaser count.
        let mut h = harness();
        h.mob(|mob| mob.mob_mut().mob.ageable.as_mut().unwrap().age = -24000);
        let first = h
            .world
            .add_mob("minecraft:villager", Vec3::new(1.5, 64.0, 0.5));
        let second = h
            .world
            .add_mob("minecraft:villager", Vec3::new(2.5, 64.0, 0.5));
        let chaser_one = h
            .world
            .add_mob("minecraft:villager", Vec3::new(-1.5, 64.0, 0.5));
        let chaser_two = h
            .world
            .add_mob("minecraft:villager", Vec3::new(-2.5, 64.0, 0.5));
        // The first chaser chases the second kid, the second chaser the first kid.
        for (chaser, target) in [(chaser_one, second), (chaser_two, first)] {
            let Some(crate::entity::EntityKind::Mob(mob)) = h
                .world
                .context()
                .entities
                .get_mut(chaser)
                .map(|e| &mut e.kind)
            else {
                panic!("not a mob");
            };
            let brain = mob
                .ai
                .as_deref_mut()
                .and_then(|ai| ai.brain.as_deref_mut())
                .unwrap();
            brain.memories.register(MemoryId::InteractionTarget);
            brain.memories.set(
                MemoryId::InteractionTarget,
                MemoryValue::Entity(EntityRef::Stored(target)),
            );
        }
        let friends = vec![EntityRef::Stored(chaser_one), EntityRef::Stored(chaser_two)];
        let mut chosen = None;
        h.run(|cx| chosen = someone_being_chased(cx, &friends));
        assert_eq!(
            chosen,
            Some(EntityRef::Stored(second)),
            "one chaser each, first kid first"
        );
    }

    #[test]
    fn m11e_ba_shuffle_is_the_source_swap_sequence() {
        // `Collections.shuffle(list)` draws from the JVM's static `Random`, an internal
        // stream no run can reproduce: the world's `jvm_shuffle_random` is the stand-in and
        // the entity random must not be touched by these shuffles.
        let mut h = harness();
        h.world.context().jvm_shuffle_random = JavaRandom::new(5);
        let mut positions: Vec<BlockPos> = (0..27).map(|i| BlockPos::new(i, 0, 0)).collect();
        let mut reference = JavaRandom::new(5);
        shuffle_positions(&mut positions, &mut h.world.context().jvm_shuffle_random);
        let mut expected: Vec<BlockPos> = (0..27).map(|i| BlockPos::new(i, 0, 0)).collect();
        for i in (1..27).rev() {
            let bound = i32::try_from(i).unwrap() + 1;
            let j = usize::try_from(reference.next_int(bound)).unwrap();
            expected.swap(i, j);
        }
        assert_eq!(positions, expected);
        // Exactly the descending bounds, no other draw.
        assert_eq!(
            h.world.context().jvm_shuffle_random.next_int(1000),
            reference.next_int(1000)
        );
        // The entity random kept its own stream (the harness seeds it with 11).
        assert_eq!(
            h.world.context().entity_random.next_int(1000),
            JavaRandom::new(11).next_int(1000)
        );
    }

    #[test]
    fn m11e_ba_set_closest_home_asks_for_every_poi_at_once() {
        let mut h = harness();
        floor(&mut h);
        h.world.set_game_time(20);
        h.world.add_poi(BlockPos::new(6, 64, 6), PoiKind::Home);
        h.world.add_poi(BlockPos::new(-6, 64, -6), PoiKind::Home);
        h.nav.path = Some(crate::entity::ai::path::path::Path::new(
            Vec::new(),
            BlockPos::new(6, 64, 6),
            true,
        ));
        let mut m = memories(&[MemoryId::WalkTarget, MemoryId::Home]);
        let mut state = ClosestHomeAsWalkTarget::new(0.5);
        h.run(|cx| assert!(set_closest_home_as_walk_target(&mut state, cx, &mut m)));
        let crate::entity::ai::NavRequest::CreatePathToPositions { targets, reach } =
            h.nav.requests.last().unwrap()
        else {
            panic!("a multi-target path request");
        };
        assert_eq!(targets.len(), 2, "the whole POI list in one search");
        assert_eq!(*reach, 1, "the home's valid range");
    }

    #[test]
    fn m11e_ba_sleep_in_bed_snaps_stands_up_and_saves() {
        let mut h = harness();
        let bed_pos = BlockPos::new(0, 64, 0);
        h.world.put(bed_pos, bed(false));
        h.run(|cx| assert!(cx.mob.start_sleeping(bed_pos)));
        assert!(h.mob(|mob| mob.is_sleeping()));
        assert_eq!(
            plank_data::blocks::property_of(h.world.state(bed_pos), "part"),
            Some("head"),
            "occupying the bed keeps its head half"
        );
        // The position snapped onto the bed's sleep height (the bed shape's top).
        let y = h.mob(|mob| mob.base().pos.y);
        assert!(y > 64.4 && y < 65.0, "snapped: {y}");
        // The sleeping position is saved and read back.
        let saved =
            crate::entity::nbt::encode(h.world.context_ref().entities.get(h.id).unwrap()).unwrap();
        assert_eq!(saved.int_array("sleeping_pos"), Some(&[0, 64, 0][..]));
        let crate::entity::nbt::Decoded::Record(loaded) = crate::entity::nbt::decode(&saved) else {
            panic!("the villager decodes");
        };
        let EntityKind::Mob(mob) = &loaded.kind else {
            panic!("a mob");
        };
        assert_eq!(mob.mob.sleeping_pos, Some(bed_pos));
        // Waking frees the bed; with no floor around it, the only stand-up spot is on the
        // bed itself.
        h.run(|cx| cx.mob.stop_sleeping());
        assert!(!h.mob(|mob| mob.is_sleeping()));
        let pos = h.mob(|mob| mob.base().pos);
        assert_eq!(pos, Vec3::new(0.5, 64.5625, 0.5));
        assert_eq!(
            plank_data::blocks::property_of(h.world.state(bed_pos), "occupied"),
            Some("false")
        );
        assert_eq!(
            plank_data::blocks::property_of(h.world.state(bed_pos), "part"),
            Some("head"),
            "waking keeps the bed's head half"
        );
    }

    #[test]
    fn m11e_ba_sleep_in_bed_closes_the_doors_memory() {
        let mut h = harness();
        let bed_pos = BlockPos::new(0, 64, 0);
        h.world.put(bed_pos, bed(false));
        let door = BlockPos::new(1, 64, 0);
        let open_door = plank_data::blocks::block("minecraft:oak_door")
            .unwrap()
            .state_with(&[("open", "true")])
            .unwrap();
        h.world.put(door, open_door);
        let mut m = memories(&[
            MemoryId::Home,
            MemoryId::LastWoken,
            MemoryId::LastSlept,
            MemoryId::WalkTarget,
            MemoryId::CantReachWalkTargetSince,
            MemoryId::DoorsToClose,
            MemoryId::NearestLivingEntities,
        ]);
        m.set(MemoryId::Home, home(bed_pos));
        m.set(
            MemoryId::DoorsToClose,
            MemoryValue::GlobalPosList(vec![("minecraft:overworld".to_owned(), door)]),
        );
        m.set_active_activities(Activity::Rest.bit());
        let mut state = SleepInBed::INITIAL;
        h.run(|cx| sleep_in_bed_start(&mut state, cx, &mut m, 1));
        assert!(h.mob(|mob| mob.is_sleeping()));
        assert_eq!(
            plank_data::blocks::property_of(h.world.state(door), "open"),
            Some("false"),
            "the door was closed"
        );
        assert!(!m.has(MemoryId::DoorsToClose), "and left the memory");
    }

    fn tag_memories(friend: i32) -> Memories {
        let mut memories = memories(&[
            MemoryId::VisibleVillagerBabies,
            MemoryId::WalkTarget,
            MemoryId::LookTarget,
            MemoryId::InteractionTarget,
        ]);
        memories.set(
            MemoryId::VisibleVillagerBabies,
            MemoryValue::Entities(vec![EntityRef::Stored(friend)]),
        );
        memories
    }

    /// A level seed whose first `nextInt(10)` draw is, or is not, the passing zero.
    fn tag_seed(passes: bool) -> i64 {
        use crate::loot::random::{LegacyRandom, RandomSource};
        (0..100_000)
            .find(|&seed| (LegacyRandom::new(seed).next_int_bounded(10) == 0) == passes)
            .unwrap()
    }

    /// `PlayTagWithOtherKids`: the one-in-ten draw comes first; then a chaser means running
    /// away (no new target), and no chaser means going after a kid.
    #[test]
    fn tag_draws_once_then_flees_or_chases() {
        for (passes, chased) in [(false, false), (true, false), (true, true)] {
            let mut h = harness();
            let friend = h
                .world
                .add_mob("minecraft:villager", Vec3::new(3.5, 64.0, 0.5));
            floor(&mut h);
            h.nav.stable = true;
            h.world
                .poi_mut()
                .add(BlockPos::new(2, 64, 2), PoiKind::Home);
            h.world
                .poi_mut()
                .take(|_| true, |_, _| true, BlockPos::new(2, 64, 2), 1, 7)
                .unwrap();
            let seed = tag_seed(passes);
            h.world.seed_randoms(11, seed, 33);
            if chased {
                let me = EntityRef::Stored(h.id);
                let mut set = false;
                h.run(|cx| {
                    with_other_memories(cx, EntityRef::Stored(friend), |other| {
                        other.register(MemoryId::InteractionTarget);
                        other.set(MemoryId::InteractionTarget, MemoryValue::Entity(me));
                        set = true;
                    });
                });
                assert!(set, "the friend has a brain");
            }
            let mut expected = h.world.context().random.clone();
            expected.next_int_bounded(10);
            let mut memories = tag_memories(friend);
            let ran = h.run(|cx| play_tag_with_other_kids(cx, &mut memories));
            assert_eq!(ran, passes);
            assert_eq!(h.world.context().random, expected, "one level draw");
            let target = memories.entity(MemoryId::InteractionTarget);
            assert_eq!(
                target,
                (passes && !chased).then_some(EntityRef::Stored(friend))
            );
            match memories.get(MemoryId::WalkTarget) {
                Some(MemoryValue::WalkTarget(walk)) => {
                    assert!(passes);
                    assert_eq!(walk.speed, 0.6);
                    assert_eq!(walk.close_enough, i32::from(!chased));
                    assert_eq!(matches!(walk.target, PositionTracker::Block(_)), chased);
                }
                other => assert!(!passes, "no walk target: {other:?}"),
            }
        }
    }
}
