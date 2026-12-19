//! The villager's job behaviors (M11e BJ): the core `VillagerGoalPackages` job package and
//! the work package's job behaviors, from `AcquirePoi` to `YieldJobSite`.
//!
//! **Core job priority** (source order): `ValidateNearbyPoi` of the held job site and of the
//! potential job site, the move sink, `PoiCompetitorScan`, acquire a potential job site,
//! `GoToPotentialJobSite`, `YieldJobSite`, then the home and meeting acquisitions, the
//! profession assignment and reset. A potential job site becomes the held job site only after
//! the villager arrived (within two blocks) and the profession is assigned (with Paper's
//! career-change hook able to cancel or replace it).
//!
//! **Tickets.** Every claim goes through the level's [`PoiManager`](crate::village::poi::PoiManager):
//! `AcquirePoi` takes one for the memory it fills, `ValidateNearbyPoi` releases one of an
//! occupied bed, `GoToPotentialJobSite` releases its potential job site when it stops, and the
//! competitor scan drops only the loser's memory (the source does not release the ticket).
//!
//! **Work.** `WorkAtPoi` checks its 300-tick cooldown and `L.nextInt(2)`, requires the job
//! site within 1.73 blocks, then records the work time, looks at the site, plays the
//! profession's work sound and restocks the offers (with the source's lazy offer generation
//! and special-price update).
//!
//! **State.** The behaviors with per-instance fields carry them in their `VillagerBehavior`
//! variant ([`AcquirePoi`], [`WorkAtPoi`], [`StrollToPoiList`]); the structs are `Copy` so the
//! shared enum stays `Copy` for the neutral stubs of the other packages.

use plank_types::{BlockPos, Vec3};

use super::villager::VillagerBehavior;
use super::{closer_than, set_walk_and_look};
use crate::entity::EntityKind;
use crate::entity::ai::brain::memory::{
    Access, Memories, MemoryId, MemoryValue, PositionTracker, WalkTarget,
};
use crate::entity::ai::{AiCx, MobAi, Navigator};
use crate::entity::mob::MobCtx;
use crate::entity::mob::kinds::villager::{self, data, state as villager_state};
use crate::entity::mob::sounds;
use crate::hooks::{CareerChangeReason, Decision, VillagerCareerChange};
use crate::loot::random::{LegacyRandom, RandomSource};
use crate::village::offers::MerchantOffers;
use crate::village::poi::{Occupancy, PoiKind};
use crate::village::trade_tables::{self, MerchantInfo};

/// `AcquirePoi.SCAN_RANGE`: the radius the job, home and meeting points are searched in.
const SCAN_RANGE: i32 = 48;

/// `AcquirePoi`'s batch size: how many closest points are path-tested at once.
const BATCH_SIZE: usize = 5;

/// `ValidateNearbyPoi.MAX_DISTANCE`.
const MAX_VALIDATE_DISTANCE: f64 = 16.0;

/// `WorkAtPoi.CHECK_COOLDOWN`.
const WORK_CHECK_COOLDOWN: i64 = 300;

/// `WorkAtPoi.DISTANCE`: how close to the job site the villager must stand.
const WORK_DISTANCE: f64 = 1.73;

/// `StrollToPoiList`'s pause between walks.
const STROLL_TO_POI_LIST_INTERVAL: i64 = 100;

/// The speed of `GoToPotentialJobSite` and `YieldJobSite` (`VillagerGoalPackages` builds
/// both with the package's 0.5).
const SPEED: f32 = 0.5;

/// `AssignProfessionFromJobSite`: how close the potential job site must be.
const PROFESSION_DISTANCE: f64 = 2.0;

/// `JitteredLinearRetry`'s bounds.
const RETRY_MIN_INCREASE: i32 = 40;
/// `JitteredLinearRetry`'s extra draw bound.
const RETRY_RANDOM_BOUND: i32 = 40;
/// `JitteredLinearRetry.MAX_RETRY_PATHFINDING_INTERVAL`.
const RETRY_MAX_DELAY: i32 = 400;
/// `JitteredLinearRetry` validity: markers older than this are dropped.
const RETRY_VALIDITY: i64 = 400;
/// How many retry markers a [`PoiRetryCache`] keeps. The source map is unbounded; this bound
/// exists so the shared behavior enum stays `Copy` (the parallel packages' neutral stubs take
/// it by value). Markers live 400 ticks and mostly repeat the same nearby points, so a full
/// cache only evicts in a village with many unreachable POIs, where the retry timing can
/// differ from the source.
const RETRY_CAPACITY: usize = 6;

/// The Paper default of `stuck-entity-poi-retry-delay` (enabled, 200 ticks).
const STUCK_RETRY_DELAY: i64 = 200;

// =============================================================================================
// Shared helpers
// =============================================================================================

/// The dimension and block of a `GlobalPos` memory.
fn global_pos(memories: &Memories, memory: MemoryId) -> Option<(String, BlockPos)> {
    match memories.get(memory) {
        Some(MemoryValue::GlobalPos { dimension, pos }) => Some((dimension.clone(), *pos)),
        _ => None,
    }
}

/// Sets a `GlobalPos` memory.
fn set_global_pos(memories: &mut Memories, memory: MemoryId, dimension: &str, pos: BlockPos) {
    memories.set(
        memory,
        MemoryValue::GlobalPos {
            dimension: dimension.to_owned(),
            pos,
        },
    );
}

/// `Vec3.atCenterOf(pos).closerThan(point, distance)`: the block's centre strictly closer
/// than `distance` (squared comparison, like `Vec3.closerThan`).
fn closer_to_center_than(pos: BlockPos, point: Vec3, distance: f64) -> bool {
    let center = Vec3::new(
        f64::from(pos.x) + 0.5,
        f64::from(pos.y) + 0.5,
        f64::from(pos.z) + 0.5,
    );
    closer_than(center, point, distance)
}

/// The dimension of the level the body is in.
fn dimension(cx: &AiCx<'_, '_>) -> &'static str {
    cx.mob.environment().dimension
}

/// The villager's profession id.
fn profession(cx: &AiCx<'_, '_>) -> u32 {
    villager_state(cx.mob.mob()).map_or(0, |state| state.data.profession)
}

/// The villager's `minecraft:villager_profession` registry name.
fn profession_name(profession: u32) -> &'static str {
    data::registry_name(data::PROFESSIONS, profession)
}

/// The villager profession index, `None` for an unknown one.
fn profession_of_name(name: &str) -> Option<u32> {
    plank_data::registry::static_registry(data::PROFESSIONS)?.id_of(name)
}

/// Whether a villager of `profession` may hold a POI of `kind` as its job site
/// (`heldJobSite().test`).
fn is_held_job_site(profession: u32, kind: PoiKind) -> bool {
    data::profession_metadata(profession).held_matches(kind)
}

/// The POI type predicate `VillagerGoalPackages` builds the acquire and validate behaviors
/// from: the held job site for `JOB_SITE`, the profession's acquirable job sites for
/// `POTENTIAL_JOB_SITE` (every acquirable site when unemployed, only its own when employed,
/// and none for a nitwit, whose `acquirableJobSite` is `PoiType.NONE`), beds for `HOME` and
/// bells for `MEETING_POINT`.
pub(crate) fn poi_matches(memory: MemoryId, kind: PoiKind, profession: u32) -> bool {
    match memory {
        MemoryId::JobSite => is_held_job_site(profession, kind),
        MemoryId::PotentialJobSite => {
            data::profession_metadata(profession).acquirable_matches(kind)
        }
        MemoryId::Home => kind == PoiKind::Home,
        MemoryId::MeetingPoint => kind == PoiKind::Meeting,
        _ => false,
    }
}

/// The POI type predicate of a memory in `Villager.POI_MEMORIES`, which `releasePoi` (death,
/// conversion and the walk-target release) tests before freeing a ticket: the held job site
/// for `JOB_SITE`, every acquirable job site for `POTENTIAL_JOB_SITE` whatever the
/// profession, beds for `HOME` and bells for `MEETING_POINT`.
pub(crate) fn poi_releasable(memory: MemoryId, kind: PoiKind, profession: u32) -> bool {
    match memory {
        MemoryId::JobSite => is_held_job_site(profession, kind),
        MemoryId::PotentialJobSite => kind.is_job_site(),
        MemoryId::Home => kind == PoiKind::Home,
        MemoryId::MeetingPoint => kind == PoiKind::Meeting,
        _ => false,
    }
}

/// The memory a `POTENTIAL_JOB_SITE` acquisition also validates (`AcquirePoi.create`'s
/// memory-to-validate argument); the others validate themselves.
const fn validated_memory(memory: MemoryId) -> MemoryId {
    match memory {
        MemoryId::PotentialJobSite => MemoryId::JobSite,
        other => other,
    }
}

/// Whether `state` is a block of the block tag `tag`.
fn in_block_tag(state: u16, tag: &str) -> bool {
    let Some(index) = plank_data::blocks::block_index(state) else {
        return false;
    };
    plank_data::tags::registry_tag("minecraft:block", tag)
        .is_some_and(|tag| tag.contains(u32::try_from(index).unwrap_or(u32::MAX)))
}

/// `BlockTags.VILLAGERS_CAN_SLEEP_ON_BED` and an unoccupied bed (`VillagerGoalPackages
/// .validateBedPoi`).
fn valid_bed(cx: &mut AiCx<'_, '_>, pos: BlockPos) -> bool {
    let state = cx.mob.world.state(pos);
    in_block_tag(state, "minecraft:villagers_can_sleep_on_bed")
        && plank_data::blocks::property_of(state, "occupied") != Some("true")
}

/// Whether the body is sleeping (`SleepInBed`'s state, read through the mob).
fn is_sleeping(cx: &AiCx<'_, '_>) -> bool {
    cx.mob.is_sleeping()
}

/// `ValidateNearbyPoi.bedIsOccupied`: a sleepable bed with the occupied property, while the
/// body is awake.
fn bed_is_occupied(cx: &mut AiCx<'_, '_>, pos: BlockPos) -> bool {
    let state = cx.mob.world.state(pos);
    in_block_tag(state, "minecraft:villagers_can_sleep_on_bed")
        && plank_data::blocks::property_of(state, "occupied") == Some("true")
        && !is_sleeping(cx)
}

/// `ValidateNearbyPoi.bedIsOccupiedByVillager`: a sleeping villager in the bed's block box.
/// While one sleeps there its claim must stay, or the freed ticket lets others take the bed.
fn bed_is_occupied_by_villager(cx: &mut AiCx<'_, '_>, pos: BlockPos) -> bool {
    let (x, y, z) = (f64::from(pos.x), f64::from(pos.y), f64::from(pos.z));
    let aabb = [x, y, z, x + 1.0, y + 1.0, z + 1.0];
    !cx.mob
        .world
        .context_ref()
        .entities
        .entities_in(&aabb, |entity| {
            matches!(
                &entity.kind,
                EntityKind::Mob(mob)
                    if mob.mob.sleeping_pos.is_some()
                        && matches!(mob.species, crate::entity::mob::species::Species::Villager(_))
            )
        })
        .is_empty()
}

/// `PoiAccess.dist` as an unsigned long: Java's wrapping long arithmetic compared unsigned.
fn distance_sqr_unsigned(a: BlockPos, b: BlockPos) -> u64 {
    let dx = i64::from(a.x) - i64::from(b.x);
    let dy = i64::from(a.y) - i64::from(b.y);
    let dz = i64::from(a.z) - i64::from(b.z);
    dx.wrapping_mul(dx)
        .wrapping_add(dy.wrapping_mul(dy))
        .wrapping_add(dz.wrapping_mul(dz))
        .cast_unsigned()
}

/// The `minecraft:villager` entity type id, if the registry knows it.
fn villager_type() -> Option<i32> {
    crate::entity::types::type_id("minecraft:villager")
}

/// Runs `f` on another villager's brain memories (and its record), if it is a mob with a
/// brain. The other mob is not ticking, so its AI is in its record.
fn with_other_villager<R>(
    cx: &mut AiCx<'_, '_>,
    entity: crate::entity::EntityRef,
    f: impl FnOnce(&mut Memories, &villager::VillagerState) -> R,
) -> Option<R> {
    let crate::entity::EntityRef::Stored(id) = entity else {
        return None;
    };
    cx.mob
        .with_other_ai(id, |ai, mob| {
            let state = villager_state(mob)?;
            let brain = ai.brain.as_deref_mut()?;
            Some(f(&mut brain.memories, state))
        })
        .flatten()
}

/// Runs `f` on another villager's brain memories.
fn with_other_memories(
    cx: &mut AiCx<'_, '_>,
    entity: crate::entity::EntityRef,
    f: impl FnOnce(&mut Memories),
) {
    let crate::entity::EntityRef::Stored(id) = entity else {
        return;
    };
    cx.mob.with_other_ai(id, |ai, _| {
        if let Some(brain) = ai.brain.as_deref_mut() {
            f(&mut brain.memories);
        }
    });
}

/// Takes another mob's attached AI out of its record.
fn take_other_ai(cx: &mut AiCx<'_, '_>, id: i32) -> Option<Box<MobAi>> {
    let entity = cx.mob.world.context().entities.get_mut(id)?;
    match &mut entity.kind {
        EntityKind::Mob(mob) => mob.ai.take(),
        _ => None,
    }
}

/// Puts another mob's AI back in its record.
fn give_back_other_ai(cx: &mut AiCx<'_, '_>, id: i32, ai: Box<MobAi>) {
    if let Some(EntityKind::Mob(mob)) = cx
        .mob
        .world
        .context()
        .entities
        .get_mut(id)
        .map(|entity| &mut entity.kind)
    {
        mob.ai = Some(ai);
    }
}

/// `nearbyVillager.getNavigation().createPath(pos, reach) != null && path.canReach()`: a
/// path check run on another villager's navigation (its AI is lent for the call).
fn other_can_reach(cx: &mut AiCx<'_, '_>, id: i32, pos: BlockPos, reach: i32) -> bool {
    let Some(mut ai) = take_other_ai(cx, id) else {
        return false;
    };
    let path = {
        let mut other = MobCtx {
            world: &mut *cx.mob.world,
            players: &mut *cx.mob.players,
            id,
        };
        ai.navigation.create_path_to_pos(&mut other, pos, reach)
    };
    give_back_other_ai(cx, id, ai);
    path.is_some_and(|path| path.reached)
}

// =============================================================================================
// AcquirePoi
// =============================================================================================

/// One `JitteredLinearRetry`: a POI position's retry marker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PoiRetry {
    /// The POI position (`BlockPos::pack`, keeping the marker small).
    pos: i64,
    /// `previousAttemptTimestamp`.
    previous_attempt: i64,
    /// `currentDelay`.
    current_delay: i32,
}

impl PoiRetry {
    /// `nextScheduledAttemptTimestamp`.
    fn next_attempt(self) -> i64 {
        self.previous_attempt + i64::from(self.current_delay)
    }

    /// `isStillValid`: the last attempt is younger than 400 ticks.
    fn is_still_valid(self, now: i64) -> bool {
        now - self.previous_attempt < RETRY_VALIDITY
    }

    /// `shouldRetry`.
    fn should_retry(self, now: i64) -> bool {
        now >= self.next_attempt()
    }

    /// `markAttempt`: the next delay grows by `L.nextInt(40) + 40` up to 400.
    fn mark_attempt(&mut self, now: i64, l: &mut LegacyRandom) {
        self.previous_attempt = now;
        let suggested = self
            .current_delay
            .saturating_add(l.next_int_bounded(RETRY_RANDOM_BOUND))
            .saturating_add(RETRY_MIN_INCREASE);
        self.current_delay = suggested.min(RETRY_MAX_DELAY);
    }
}

/// `AcquirePoi`'s `Long2ObjectMap<JitteredLinearRetry>`, as a bounded copyable array (see
/// `RETRY_CAPACITY`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PoiRetryCache {
    entries: [Option<PoiRetry>; RETRY_CAPACITY],
}

impl PoiRetryCache {
    /// No marker.
    const EMPTY: Self = Self {
        entries: [None; RETRY_CAPACITY],
    };

    /// The index of the marker at `pos`.
    fn find(&self, pos: BlockPos) -> Option<usize> {
        self.entries
            .iter()
            .position(|entry| entry.is_some_and(|marker| marker.pos == pos.pack()))
    }

    /// Drops the markers older than the validity window (`removeIf(!isStillValid)`).
    fn remove_invalid(&mut self, now: i64) {
        for entry in &mut self.entries {
            if entry.is_some_and(|marker| !marker.is_still_valid(now)) {
                *entry = None;
            }
        }
    }

    /// `cacheTest`: a position without a marker passes; a marker past its delay is marked
    /// (drawing `L.nextInt(40)`) and passes; one before it is refused.
    fn test_and_mark(&mut self, pos: BlockPos, now: i64, l: &mut LegacyRandom) -> bool {
        let Some(index) = self.find(pos) else {
            return true;
        };
        let Some(mut marker) = self.entries[index] else {
            return true;
        };
        if !marker.should_retry(now) {
            return false;
        }
        marker.mark_attempt(now, l);
        self.entries[index] = Some(marker);
        true
    }

    /// `computeIfAbsent`: a new marker for a failed batch position (drawing `L.nextInt(40)`);
    /// when full, the marker closest to its retry is dropped.
    fn insert(&mut self, pos: BlockPos, now: i64, l: &mut LegacyRandom) {
        if self.find(pos).is_some() {
            return;
        }
        let mut marker = PoiRetry {
            pos: pos.pack(),
            previous_attempt: now,
            current_delay: 0,
        };
        marker.mark_attempt(now, l);
        if let Some(slot) = self.entries.iter_mut().find(|entry| entry.is_none()) {
            *slot = Some(marker);
            return;
        }
        let victim = self
            .entries
            .iter()
            .enumerate()
            .min_by_key(|(_, entry)| entry.map_or(i64::MAX, PoiRetry::next_attempt))
            .map_or(0, |(index, _)| index);
        self.entries[victim] = Some(marker);
    }

    /// `batchCache.clear()`.
    fn clear(&mut self) {
        *self = Self::EMPTY;
    }

    /// Whether a marker is stored at `pos` (tests).
    pub fn contains(&self, pos: BlockPos) -> bool {
        self.find(pos).is_some()
    }

    /// The number of markers (tests).
    pub fn len(&self) -> usize {
        self.entries.iter().filter(|entry| entry.is_some()).count()
    }

    /// Whether no marker is stored (tests).
    pub fn is_empty(&self) -> bool {
        self.entries.iter().all(Option::is_none)
    }
}

impl Default for PoiRetryCache {
    fn default() -> Self {
        Self::EMPTY
    }
}

/// `AcquirePoi.create(poiType, memoryToAcquire[, memoryToValidate], onlyIfAdult,
/// onPoiAcquisitionEvent, validPoi)`: every 20 ticks (± jitter), claim the closest free POI
/// of the memory's type the villager can path to, and set the memory to it.
///
/// The retry cache backs off the points that had no reachable path (40 to 400 ticks), and is
/// cleared on success.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AcquirePoi {
    /// The memory acquired (`POTENTIAL_JOB_SITE`, `HOME` or `MEETING_POINT` in the spec).
    memory: MemoryId,
    /// `nextScheduledStart`: 0 before the first run.
    next_scheduled_start: i64,
    /// `batchCache`.
    cache: PoiRetryCache,
}

impl AcquirePoi {
    /// The behavior acquiring `memory`, with an empty retry cache.
    pub const fn new(memory: MemoryId) -> Self {
        Self {
            memory,
            next_scheduled_start: 0,
            cache: PoiRetryCache::EMPTY,
        }
    }

    /// The memory it acquires.
    pub const fn memory(self) -> MemoryId {
        self.memory
    }

    /// The retry cache (tests).
    pub const fn cache(self) -> PoiRetryCache {
        self.cache
    }

    /// Registers the memories its accessors read, in the source's order (the validated one
    /// first when it is another memory).
    pub fn register(&self, register: &mut dyn FnMut(MemoryId)) {
        let validated = validated_memory(self.memory);
        if validated != self.memory {
            register(validated);
        }
        register(self.memory);
    }

    /// `onlyIfAdult` of the source's call sites: the job-site and meeting acquisitions, not
    /// the home one.
    const fn only_if_adult(&self) -> bool {
        !matches!(self.memory, MemoryId::Home)
    }

    /// `onPoiAcquisitionEvent`: the home and meeting acquisitions broadcast the happy event.
    const fn acquisition_event(&self) -> Option<i8> {
        match self.memory {
            MemoryId::Home | MemoryId::MeetingPoint => Some(14),
            _ => None,
        }
    }

    /// `validPoi`: a bed must be sleepable and unoccupied; the job sites have none.
    fn valid_poi(&self, cx: &mut AiCx<'_, '_>, pos: BlockPos) -> bool {
        if self.memory == MemoryId::Home {
            valid_bed(cx, pos)
        } else {
            true
        }
    }

    /// `findPathToPois`: no POIs is no path; otherwise a path to any of them, with the
    /// largest valid range of their types.
    fn find_path_to_pois(
        cx: &mut AiCx<'_, '_>,
        pois: &[(PoiKind, BlockPos)],
    ) -> Option<crate::entity::ai::path::path::Path> {
        if pois.is_empty() {
            return None;
        }
        let mut max_range = 1;
        let mut targets = Vec::with_capacity(pois.len());
        for (kind, pos) in pois {
            max_range = max_range.max(kind.valid_range());
            targets.push(*pos);
        }
        cx.nav.create_path_to_positions(cx.mob, &targets, max_range)
    }

    /// The one-shot's trigger: whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) -> bool {
        let validated = validated_memory(self.memory);
        let accessors_hold = memories.accessors(&[Access::Absent(self.memory)])
            && (validated == self.memory || memories.accessors(&[Access::Absent(validated)]));
        if !accessors_hold {
            return false;
        }
        if self.only_if_adult() && cx.mob.mob().is_baby() {
            return false;
        }
        // RandomSource random = level.getRandom().
        if self.next_scheduled_start == 0 {
            let draw = cx.mob.l().next_int_bounded(20);
            self.next_scheduled_start = time + i64::from(draw);
            return false;
        }
        if time < self.next_scheduled_start {
            return false;
        }
        let draw = cx.mob.l().next_int_bounded(20);
        self.next_scheduled_start = time + 20 + i64::from(draw);
        if cx.nav.is_stuck() {
            self.next_scheduled_start += STUCK_RETRY_DELAY;
        }
        self.cache.remove_invalid(time);
        let center = cx.mob.base().block_pos();
        let profession = profession(cx);
        // The POI scan first (the world borrow), the retry filter after, in the same scan
        // order, then the source's stable sort by distance: same order as
        // findAllClosestFirstWithType(cacheTest).
        let mut candidates: Vec<(PoiKind, BlockPos)> = match cx.mob.world.poi_manager() {
            Some(pois) => pois.find_all_with_type(
                |kind| poi_matches(self.memory, kind, profession),
                |_| true,
                center,
                SCAN_RANGE,
                Occupancy::HasSpace,
            ),
            None => Vec::new(),
        };
        candidates.retain(|(_, pos)| self.cache.test_and_mark(*pos, time, cx.mob.l()));
        candidates.sort_by_key(|(_, pos)| distance_sqr_unsigned(*pos, center));
        let chosen: Vec<(PoiKind, BlockPos)> = candidates
            .into_iter()
            .take(BATCH_SIZE)
            .filter(|(_, pos)| self.valid_poi(cx, *pos))
            .collect();
        let path = Self::find_path_to_pois(cx, &chosen);
        if let Some(path) = path.filter(|path| path.reached) {
            let target = path.target;
            let registered = cx
                .mob
                .world
                .poi_manager()
                .and_then(|pois| pois.get_type(target))
                .is_some();
            if registered {
                let entity = cx.mob.id;
                if let Some(pois) = cx.mob.world.poi_manager() {
                    let _ = pois.take(
                        |candidate| poi_matches(self.memory, candidate, profession),
                        |_, pos| pos == target,
                        target,
                        1,
                        entity,
                    );
                }
                let dimension = dimension(cx).to_owned();
                set_global_pos(memories, self.memory, &dimension, target);
                if let Some(event) = self.acquisition_event() {
                    cx.mob.entity_event(event);
                }
                self.cache.clear();
            }
            return true;
        }
        for (_, pos) in &chosen {
            self.cache.insert(*pos, time, cx.mob.l());
        }
        true
    }
}

// =============================================================================================
// ValidateNearbyPoi
// =============================================================================================

/// `ValidateNearbyPoi.create(poiType, memoryType)`: within 16 blocks of the memory's POI in
/// this dimension, erase the memory when the POI is gone (or the bed occupied, releasing it
/// when no villager sleeps there); otherwise do nothing.
fn validate_nearby_poi(cx: &mut AiCx<'_, '_>, memories: &mut Memories, memory: MemoryId) -> bool {
    if !memories.accessors(&[Access::Present(memory)]) {
        return false;
    }
    let Some((stored_dimension, pos)) = global_pos(memories, memory) else {
        return false;
    };
    if stored_dimension != dimension(cx)
        || !closer_to_center_than(pos, cx.mob.base().pos, MAX_VALIDATE_DISTANCE)
    {
        return false;
    }
    let profession = profession(cx);
    let Some(pois) = cx.mob.world.poi_manager() else {
        // No POI index is wired: keep the memory rather than erase a saved claim.
        return true;
    };
    match pois.exists(pos, |kind| poi_matches(memory, kind, profession)) {
        Some(true) => {}
        Some(false) => {
            memories.erase(memory);
            return true;
        }
        // Not loaded: nobody can tell, so the claim stays.
        None => return true,
    }
    if !bed_is_occupied(cx, pos) {
        return true;
    }
    memories.erase(memory);
    if !bed_is_occupied_by_villager(cx, pos) {
        let entity = cx.mob.id;
        if let Some(pois) = cx.mob.world.poi_manager() {
            let _ = pois.release(pos, entity);
        }
    }
    true
}

// =============================================================================================
// PoiCompetitorScan
// =============================================================================================

/// `PoiCompetitorScan.create()`: of the nearby villagers competing for the same job site,
/// only the one with the most XP keeps its `JOB_SITE` memory (the source erases the memory
/// of the loser without releasing the ticket).
fn poi_competitor_scan(cx: &mut AiCx<'_, '_>, memories: &mut Memories) -> bool {
    if !memories.accessors(&[
        Access::Present(MemoryId::JobSite),
        Access::Present(MemoryId::NearestLivingEntities),
    ]) {
        return false;
    }
    let Some((stored_dimension, pos)) = global_pos(memories, MemoryId::JobSite) else {
        return false;
    };
    let nearby: Vec<crate::entity::EntityRef> =
        memories.entities(MemoryId::NearestLivingEntities).to_vec();
    let Some(poi_kind) = cx
        .mob
        .world
        .poi_manager()
        .and_then(|pois| pois.get_type(pos))
    else {
        return true;
    };
    let me = cx.mob.id;
    let mut winner_xp = villager_state(cx.mob.mob()).map_or(0, |state| state.xp);
    for entity in nearby {
        let crate::entity::EntityRef::Stored(other) = entity else {
            continue;
        };
        if other == me {
            continue;
        }
        let Some(facts) = cx.mob.living(entity) else {
            continue;
        };
        if !facts.alive || Some(facts.type_id) != villager_type() {
            continue;
        }
        let Some((other_job, other_profession, other_xp)) =
            with_other_villager(cx, entity, |other_memories, state| {
                (
                    global_pos(other_memories, MemoryId::JobSite),
                    state.data.profession,
                    state.xp,
                )
            })
        else {
            continue;
        };
        let Some((other_dimension, other_pos)) = other_job else {
            continue;
        };
        if other_dimension != stored_dimension || other_pos != pos {
            continue;
        }
        if !is_held_job_site(other_profession, poi_kind) {
            continue;
        }
        if winner_xp > other_xp {
            with_other_memories(cx, entity, |other| other.erase(MemoryId::JobSite));
        } else {
            memories.erase(MemoryId::JobSite);
            winner_xp = other_xp;
        }
    }
    true
}

// =============================================================================================
// YieldJobSite
// =============================================================================================

/// Whether `nearby` wants the potential job site at `pos` of `kind` (`nearbyWantsJobsite`):
/// no potential job site of its own, a profession holding that POI type, and (without a job
/// site) a reachable position.
fn nearby_wants_jobsite(
    cx: &mut AiCx<'_, '_>,
    nearby: crate::entity::EntityRef,
    id: i32,
    kind: PoiKind,
    pos: BlockPos,
) -> bool {
    let Some((has_potential, job_site, nearby_profession)) =
        with_other_villager(cx, nearby, |other_memories, state| {
            (
                other_memories.has(MemoryId::PotentialJobSite),
                global_pos(other_memories, MemoryId::JobSite),
                state.data.profession,
            )
        })
    else {
        return false;
    };
    if has_potential {
        return false;
    }
    if !is_held_job_site(nearby_profession, kind) {
        return false;
    }
    match job_site {
        Some((_, job_pos)) => job_pos == pos,
        None => other_can_reach(cx, id, pos, kind.valid_range()),
    }
}

/// `YieldJobSite.create(speed)`: an unemployed adult with a potential job site hands it to
/// the nearest nearby villager that wants it (walk and look targets, potential job site),
/// then forgets its own.
fn yield_job_site(cx: &mut AiCx<'_, '_>, memories: &mut Memories) -> bool {
    if !memories.accessors(&[
        Access::Present(MemoryId::PotentialJobSite),
        Access::Absent(MemoryId::JobSite),
        Access::Present(MemoryId::NearestLivingEntities),
        Access::Registered(MemoryId::WalkTarget),
        Access::Registered(MemoryId::LookTarget),
    ]) {
        return false;
    }
    if cx.mob.mob().is_baby() {
        return false;
    }
    if profession_name(profession(cx)) != "minecraft:none" {
        return false;
    }
    let Some((stored_dimension, poi_pos)) = global_pos(memories, MemoryId::PotentialJobSite) else {
        return false;
    };
    let Some(poi_kind) = cx
        .mob
        .world
        .poi_manager()
        .and_then(|pois| pois.get_type(poi_pos))
    else {
        return true;
    };
    let nearby: Vec<crate::entity::EntityRef> =
        memories.entities(MemoryId::NearestLivingEntities).to_vec();
    for entity in nearby {
        let crate::entity::EntityRef::Stored(id) = entity else {
            continue;
        };
        if id == cx.mob.id {
            continue;
        }
        let Some(facts) = cx.mob.living(entity) else {
            continue;
        };
        if !facts.alive || Some(facts.type_id) != villager_type() {
            continue;
        }
        if !nearby_wants_jobsite(cx, entity, id, poi_kind, poi_pos) {
            continue;
        }
        memories.erase(MemoryId::WalkTarget);
        memories.erase(MemoryId::LookTarget);
        memories.erase(MemoryId::PotentialJobSite);
        let other_has_no_job = with_other_villager(cx, entity, |other_memories, _| {
            !other_memories.has(MemoryId::JobSite)
        })
        .unwrap_or(false);
        if other_has_no_job {
            with_other_memories(cx, entity, |other| {
                set_walk_and_look(other, PositionTracker::Block(poi_pos), SPEED, 1);
                set_global_pos(
                    other,
                    MemoryId::PotentialJobSite,
                    &stored_dimension,
                    poi_pos,
                );
            });
        }
        break;
    }
    true
}

// =============================================================================================
// AssignProfessionFromJobSite and ResetProfession
// =============================================================================================

/// The first profession (registry order) whose held job site is `kind`.
fn profession_for_poi(kind: PoiKind) -> Option<u32> {
    data::PROFESSION_METADATA
        .iter()
        .position(|metadata| metadata.held_job_site == Some(kind))
        .and_then(|index| u32::try_from(index).ok())
}

/// `Villager.refreshBrain(level)` after a profession change: the source stops every behavior
/// and rebuilds the brain from the profession's provider. A behavior runs inside the brain
/// it would replace, so this only asks for the rebuild: the next AI step stops the brain and
/// rebuilds it ([`villager::refresh_needed`] and [`villager::refresh_brain`]).
fn refresh_brain(cx: &mut AiCx<'_, '_>) {
    if let Some(state) = villager::state_mut(cx.mob.mob_mut()) {
        state.brain_refresh = true;
    }
}

/// `Villager.setVillagerData`: the record change (a profession change drops the offers).
fn set_profession(cx: &mut AiCx<'_, '_>, profession: u32) {
    if let Some(state) = villager::state_mut(cx.mob.mob_mut()) {
        let data = state.data.with_profession(profession);
        state.set_data(data);
    }
}

/// Asks the career-change hook; `None` when it was cancelled.
fn career_change(
    cx: &mut AiCx<'_, '_>,
    new_profession: u32,
    reason: CareerChangeReason,
) -> Option<u32> {
    let event = VillagerCareerChange {
        villager: cx.mob.id,
        profession: i32::try_from(new_profession).unwrap_or(i32::MAX),
        reason,
    };
    let hooks = cx.mob.hooks();
    let scope = cx.mob.world.context_ref().hook_scope();
    match hooks.ask(|hooks| hooks.villager_career_change(scope, &event)) {
        Decision::Cancel => None,
        Decision::Allow => Some(new_profession),
        Decision::Modify(profession) => Some(u32::try_from(profession).unwrap_or(new_profession)),
    }
}

/// `AssignProfessionFromJobSite.create()`: within two blocks of the potential job site, take
/// it as the held job site and, when unemployed, pick the profession holding that POI type
/// (through the career-change hook). The source broadcasts entity event 14 either way.
fn assign_profession_from_job_site(cx: &mut AiCx<'_, '_>, memories: &mut Memories) -> bool {
    if !memories.accessors(&[
        Access::Present(MemoryId::PotentialJobSite),
        Access::Registered(MemoryId::JobSite),
    ]) {
        return false;
    }
    let Some((stored_dimension, pos)) = global_pos(memories, MemoryId::PotentialJobSite) else {
        return false;
    };
    if !closer_to_center_than(pos, cx.mob.base().pos, PROFESSION_DISTANCE) {
        return false;
    }
    memories.erase(MemoryId::PotentialJobSite);
    set_global_pos(memories, MemoryId::JobSite, &stored_dimension, pos);
    cx.mob.entity_event(14);
    if profession_name(profession(cx)) != "minecraft:none" {
        return true;
    }
    if stored_dimension != dimension(cx) {
        return true;
    }
    let Some(poi_kind) = cx
        .mob
        .world
        .poi_manager()
        .and_then(|pois| pois.get_type(pos))
    else {
        return true;
    };
    let Some(found) = profession_for_poi(poi_kind) else {
        return true;
    };
    let Some(chosen) = career_change(cx, found, CareerChangeReason::Employed) else {
        return true;
    };
    set_profession(cx, chosen);
    refresh_brain(cx);
    true
}

/// `ResetProfession.create()`: an unemployed villager without XP or levels loses its
/// profession (through the career-change hook, which may cancel or replace it).
fn reset_profession(cx: &mut AiCx<'_, '_>, memories: &mut Memories) -> bool {
    if !memories.accessors(&[Access::Absent(MemoryId::JobSite)]) {
        return false;
    }
    let Some(state) = villager_state(cx.mob.mob()) else {
        return false;
    };
    let current = state.data.profession;
    let name = profession_name(current);
    let can_be_fired = !matches!(name, "minecraft:none" | "minecraft:nitwit");
    if !(can_be_fired && state.xp == 0 && state.data.level <= 1) {
        return false;
    }
    let none = profession_of_name("minecraft:none").unwrap_or(0);
    let Some(chosen) = career_change(cx, none, CareerChangeReason::LosingJob) else {
        return false;
    };
    set_profession(cx, chosen);
    refresh_brain(cx);
    true
}

// =============================================================================================
// GoToPotentialJobSite
// =============================================================================================

/// `GoToPotentialJobSite(speed)` (timed 1200): walk to the potential job site every tick it
/// runs; when it ends, release the site's ticket and forget it.
mod go_to_potential_job_site {
    use super::{Memories, MemoryId, PositionTracker, set_walk_and_look};
    use crate::entity::ai::AiCx;
    use crate::entity::mob::kinds::villager::{PoiClaim, release_poi};

    /// `checkExtraStartConditions`: the active non-core activity is idle, work or play (or
    /// none). A behavior cannot read the brain's activity: the schedule is BA's and the check
    /// is not available here, so it answers true (the source's `orElse(true)`).
    pub fn check_extra(_cx: &mut AiCx<'_, '_>, _memories: &mut Memories) -> bool {
        true
    }

    /// `canStillUse`: the potential job site is still there.
    pub fn can_still_use(_cx: &mut AiCx<'_, '_>, memories: &mut Memories, _time: i64) -> bool {
        memories.has(MemoryId::PotentialJobSite)
    }

    /// `tick`: walk and look to the potential job site.
    pub fn tick(cx: &mut AiCx<'_, '_>, memories: &mut Memories, _time: i64) {
        let _ = cx;
        if let Some((_, pos)) = super::global_pos(memories, MemoryId::PotentialJobSite) {
            set_walk_and_look(memories, PositionTracker::Block(pos), super::SPEED, 1);
        }
    }

    /// `stop`: release the ticket (in this level) and erase the memory.
    pub fn stop(cx: &mut AiCx<'_, '_>, memories: &mut Memories, _time: i64) {
        if let Some((stored_dimension, pos)) =
            super::global_pos(memories, MemoryId::PotentialJobSite)
            && stored_dimension == super::dimension(cx)
        {
            let entity = cx.mob.id;
            match cx.mob.world.poi_manager() {
                Some(pois) if pois.is_loaded(pos) => {
                    let _ = pois.release(pos, entity);
                }
                Some(_) => {
                    let claim = PoiClaim {
                        pos,
                        memory: MemoryId::PotentialJobSite,
                        profession: super::profession(cx),
                        villager: entity,
                    };
                    release_poi(&mut *cx.mob.world, &stored_dimension, claim);
                }
                None => {}
            }
        }
        memories.erase(MemoryId::PotentialJobSite);
    }
}

// =============================================================================================
// WorkAtPoi
// =============================================================================================

/// The work sound of a profession (`VillagerProfession.workSound`), `None` for the
/// unemployed and the nitwit.
fn work_sound(profession: u32) -> Option<u32> {
    let name = profession_name(profession);
    let path = name.strip_prefix("minecraft:")?;
    if matches!(path, "none" | "nitwit") {
        return None;
    }
    sounds::sound_id(&format!("minecraft:entity.villager.work_{path}"))
}

/// The hero-of-the-village price modifier of a player (`0.3F + 0.0625F * amplifier`).
fn hero_modifier(living: &crate::entity::players::PlayerLiving) -> f32 {
    let Some(hero) = plank_data::effects::mob_effect_id("minecraft:hero_of_the_village") else {
        return 0.0;
    };
    let hero = u32::from(hero);
    let Some(amplifier) = living
        .effect_levels
        .iter()
        .find(|(effect, _, _)| *effect == hero)
        .map(|(_, amplifier, _)| *amplifier)
    else {
        return 0.0;
    };
    #[allow(clippy::cast_precision_loss, reason = "vanilla's int to float")]
    {
        0.3 + 0.0625 * amplifier as f32
    }
}

/// `Villager.updateSpecialPrices`: reset every special price, then apply the player's
/// reputation and hero effect. The merchant menu refresh and the offer packet are the
/// merchant package's (ME), driven by the resend flag set here for the trading player.
/// `pub(crate)` for the cure's oracle replay (ZC), which needs the same private update
/// the capture invoked, and for the hurt path, which has no brain context.
pub(crate) fn update_special_prices(cx: &mut AiCx<'_, '_>, player: i32) {
    update_special_prices_mob(cx.mob, player);
}

/// [`update_special_prices`] over a bare mob context (the reputation events outside a
/// brain tick: TRADE in `customServerAiStep` has an `AiCx`, `VILLAGER_HURT` does not).
pub(crate) fn update_special_prices_mob(mob: &mut MobCtx<'_>, player: i32) {
    let Some(living) = mob.players.living(player) else {
        return;
    };
    let uuid = living.uuid;
    let hero = hero_modifier(&living);
    let reputation = villager_state(mob.mob()).map_or(0, |state| state.player_reputation(uuid));
    let Some(state) = villager::state_mut(mob.mob_mut()) else {
        return;
    };
    if state.trading_player == Some(player) {
        state.resend_offers = true;
    }
    let Some(offers) = state.offers.as_mut() else {
        return;
    };
    for offer in offers.offers_mut() {
        offer.special_price_diff = 0;
        if reputation != 0 {
            #[allow(
                clippy::cast_precision_loss,
                clippy::cast_possible_truncation,
                reason = "Java's int to float and (int) Mth.floor"
            )]
            {
                let reduction = (reputation as f32 * offer.price_multiplier).floor() as i32;
                offer.special_price_diff -= reduction;
            }
        }
        if hero > 0.0 {
            #[allow(
                clippy::cast_precision_loss,
                clippy::cast_possible_truncation,
                reason = "Java's int to float and (int) Math.floor"
            )]
            {
                let reduction = (hero * offer.base_cost_a.stack.count() as f32).floor() as i32;
                offer.special_price_diff -= reduction.max(1);
            }
        }
    }
}

/// `AbstractVillager.getOffers`'s lazy generation: the first read of a villager without offers
/// makes the empty list and adds the current profession and level's trade set, drawing from
/// the set's own random sequence (the level random when it names none) through the same
/// selection the merchant screen uses — never the entity random. The sequences and the
/// level random are taken out of the context while the map seam borrows the world, then
/// put back.
pub(crate) fn ensure_offers(cx: &mut AiCx<'_, '_>) {
    let Some(state) = villager_state(cx.mob.mob()) else {
        return;
    };
    if state.offers.is_some() {
        return;
    }
    let profession = state.data.profession;
    let level = state.data.level;
    let villager_type = data::registry_name(data::TYPES, state.data.villager_type);
    let profession_name = profession_name(profession);
    let entity = cx.mob.id;
    let hooks = cx.mob.hooks();
    let scope = cx.mob.world.context_ref().hook_scope();
    let set_id = trade_tables::trade_data()
        .profession_trade_set(profession_name, level)
        .map(ToOwned::to_owned);
    let mut offers = MerchantOffers::new();
    if let Some(set_id) = set_id {
        let origin = cx
            .mob
            .entity()
            .map_or(plank_types::BlockPos::new(0, 0, 0), |held| {
                held.base.block_pos()
            });
        let info = MerchantInfo {
            entity,
            profession: i32::try_from(profession).unwrap_or(i32::MAX),
            level,
            villager_type,
            origin,
        };
        let mut sequences = std::mem::replace(
            &mut cx.mob.world.context().loot_sequences,
            crate::loot::random::RandomSequences::new(0),
        );
        let mut level_random =
            std::mem::replace(&mut cx.mob.world.context().random, LegacyRandom::new(0));
        let generated = {
            let maps = cx.mob.world.exploration_maps();
            let random = trade_tables::trade_set_random(
                &set_id,
                &mut sequences,
                &mut level_random as &mut dyn RandomSource,
            );
            trade_tables::add_offers_from_trade_set(
                &set_id,
                &info,
                random,
                &*hooks,
                scope,
                maps.unwrap_or(&crate::exploration::NoExplorationMaps),
            )
        };
        cx.mob.world.context().loot_sequences = sequences;
        cx.mob.world.context().random = level_random;
        for offer in generated {
            offers.push(offer);
        }
    }
    if let Some(state) = villager::state_mut(cx.mob.mob_mut()) {
        state.offers = Some(offers);
    }
}

/// `Villager.shouldRestock`: the day's clock bookkeeping (VC) and whether an offer needs it.
/// A new day first runs `resetNumberOfRestocks`'s `catchUpDemand` for the missed restocks
/// (the count captured before the reset), including the trading player's special prices;
/// `getOffers`' lazy generation happens where the source reads the offers: inside the
/// catch-up when a restock was missed (or prices update for a trading player), and inside
/// `needsToRestock` only when restocking is allowed — never when it is not.
fn should_restock(cx: &mut AiCx<'_, '_>) -> bool {
    let game_time = cx.mob.game_time();
    // `Timelines.OVERWORLD_DAY.getPeriodCount(clockManager)`: the overworld day timeline
    // runs on the overworld clock (the level's day time), period 24000 — sleeping and
    // `/time set` advance it without advancing game time.
    let current_day = cx
        .mob
        .world
        .context_ref()
        .environment
        .day_time
        .div_euclid(24_000);
    let hooks = cx.mob.hooks();
    let scope = cx.mob.world.context_ref().hook_scope();
    let entity = cx.mob.id;
    let (missed, trading) = villager_state(cx.mob.mob()).map_or((0, None), |state| {
        (state.missed_restock_updates(), state.trading_player)
    });
    let Some(state) = villager::state_mut(cx.mob.mob_mut()) else {
        return false;
    };
    let (allowed, new_day) = state.restock_clock_advance(game_time, current_day);
    if new_day && missed > 0 {
        // `catchUpDemand` reads the offers (generating them) before the demand updates.
        ensure_offers(cx);
    }
    if new_day && let Some(state) = villager::state_mut(cx.mob.mob_mut()) {
        state.catch_up_demand(missed, &*hooks, scope, entity);
    }
    if new_day && let Some(player) = trading {
        // `updateSpecialPrices` also reads the offers before applying the prices.
        ensure_offers(cx);
        update_special_prices(cx, player);
    }
    if !allowed {
        return false;
    }
    // `needsToRestock` reads the offers only once restocking is allowed.
    ensure_offers(cx);
    villager_state(cx.mob.mob())
        .and_then(|state| state.offers.as_ref())
        .is_some_and(MerchantOffers::needs_restock)
}

/// `Villager.restock`: refresh every offer through the replenish hook (demand first), update
/// the trading player's prices, then the restock clock.
fn restock(cx: &mut AiCx<'_, '_>) {
    let hooks = cx.mob.hooks();
    let scope = cx.mob.world.context_ref().hook_scope();
    let entity = cx.mob.id;
    let game_time = cx.mob.game_time();
    let trading = villager_state(cx.mob.mob()).and_then(|state| state.trading_player);
    if let Some(state) = villager::state_mut(cx.mob.mob_mut())
        && let Some(offers) = state.offers.as_mut()
    {
        offers.restock(&*hooks, scope, entity);
    }
    if let Some(player) = trading {
        update_special_prices(cx, player);
    }
    if let Some(state) = villager::state_mut(cx.mob.mob_mut()) {
        state.note_restock(game_time);
    }
}

/// `Villager.playWorkSound`: the profession's work sound at the voice pitch (two `E` draws),
/// nothing for a profession without one.
fn play_work_sound(cx: &mut AiCx<'_, '_>) {
    let Some(sound) = work_sound(profession(cx)) else {
        return;
    };
    let pitch = sounds::voice_pitch(cx.mob);
    cx.mob.sound(sound, 1.0, pitch);
}

/// `WorkAtPoi()` (timed 60): every 300 ticks at most, with a one-in-two roll, if the job site
/// is within 1.73 blocks, work there: record the time, look at the site, play the work sound,
/// and restock the offers when due.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WorkAtPoi {
    /// `lastCheck`.
    last_check: i64,
}

impl WorkAtPoi {
    /// The behavior with no check yet.
    pub const fn new() -> Self {
        Self { last_check: 0 }
    }

    /// `lastCheck` (tests).
    pub const fn last_check(self) -> i64 {
        self.last_check
    }

    /// `checkExtraStartConditions`: the 300-tick cooldown (`L.nextInt(2)` after it), then the
    /// job site in this dimension within 1.73 blocks.
    pub fn check_extra(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories) -> bool {
        let now = cx.mob.game_time();
        if now - self.last_check < WORK_CHECK_COOLDOWN {
            return false;
        }
        if cx.mob.l().next_int_bounded(2) != 0 {
            return false;
        }
        self.last_check = now;
        let Some((stored_dimension, pos)) = global_pos(memories, MemoryId::JobSite) else {
            return false;
        };
        stored_dimension == dimension(cx)
            && closer_to_center_than(pos, cx.mob.base().pos, WORK_DISTANCE)
    }

    /// `start`: the work time, the look target, the work sound, the workstation (the
    /// composter is BF's) and the restock.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {
        // The memory is registered by no sensor or behaviour condition of the villager's
        // brain, so `Brain.setMemory` ignores it and it is never kept or saved.
        memories.set(MemoryId::LastWorkedAtPoi, MemoryValue::Long(time));
        if let Some((_, pos)) = global_pos(memories, MemoryId::JobSite) {
            memories.set(
                MemoryId::LookTarget,
                MemoryValue::Look(PositionTracker::Block(pos)),
            );
        }
        play_work_sound(cx);
        // No offer generation here: the source reads the offers only inside
        // `shouldRestock` (the catch-up, or `needsToRestock` when allowed).
        if should_restock(cx) {
            restock(cx);
        }
    }

    /// `canStillUse`: the job site in this dimension within 1.73 blocks.
    pub fn can_still_use(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories) -> bool {
        let Some((stored_dimension, pos)) = global_pos(memories, MemoryId::JobSite) else {
            return false;
        };
        stored_dimension == dimension(cx)
            && closer_to_center_than(pos, cx.mob.base().pos, WORK_DISTANCE)
    }
}

// =============================================================================================
// StrollToPoiList
// =============================================================================================

/// `StrollToPoiList.create(SECONDARY_JOB_SITE, speed, closeEnough, maxDistance, JOB_SITE)`:
/// every 100 ticks, walk to a random secondary job site while the job site is close.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StrollToPoiList {
    /// `nextOkStartTime`.
    next_ok_start: i64,
}

impl StrollToPoiList {
    /// The behavior, never run yet.
    pub const fn new() -> Self {
        Self { next_ok_start: 0 }
    }

    /// `nextOkStartTime` (tests).
    pub const fn next_ok_start(self) -> i64 {
        self.next_ok_start
    }

    /// The trigger: whether it ran (the source returns true when it picked a valid target,
    /// even while the 100-tick pause is not over).
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) -> bool {
        if !memories.accessors(&[
            Access::Registered(MemoryId::WalkTarget),
            Access::Present(MemoryId::SecondaryJobSite),
            Access::Present(MemoryId::JobSite),
        ]) {
            return false;
        }
        let stroll_to = match memories.get(MemoryId::SecondaryJobSite) {
            Some(MemoryValue::GlobalPosList(list)) => list.clone(),
            _ => return false,
        };
        let Some((_, stay_close_to)) = global_pos(memories, MemoryId::JobSite) else {
            return false;
        };
        if stroll_to.is_empty() {
            return false;
        }
        let bound = i32::try_from(stroll_to.len()).unwrap_or(i32::MAX);
        let index = usize::try_from(cx.mob.l().next_int_bounded(bound)).unwrap_or(0);
        let Some((stored_dimension, pos)) = stroll_to.get(index) else {
            return false;
        };
        if *stored_dimension != dimension(cx)
            || !closer_to_center_than(stay_close_to, cx.mob.base().pos, 6.0)
        {
            return false;
        }
        if time > self.next_ok_start {
            memories.set(
                MemoryId::WalkTarget,
                MemoryValue::WalkTarget(WalkTarget {
                    target: PositionTracker::Block(*pos),
                    speed: SPEED,
                    close_enough: 1,
                }),
            );
            self.next_ok_start = time + STROLL_TO_POI_LIST_INTERVAL;
        }
        true
    }
}

// =============================================================================================
// Dispatch
// =============================================================================================

/// The one-shot trigger of the BJ behaviors (the timed ones answer false).
pub fn trigger(
    kind: &mut VillagerBehavior,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
    time: i64,
) -> bool {
    match kind {
        VillagerBehavior::ValidateNearbyPoi(memory) => {
            let memory = *memory;
            validate_nearby_poi(cx, memories, memory)
        }
        VillagerBehavior::PoiCompetitorScan => poi_competitor_scan(cx, memories),
        VillagerBehavior::AcquirePoi(state) => state.trigger(cx, memories, time),
        VillagerBehavior::YieldJobSite => yield_job_site(cx, memories),
        VillagerBehavior::AssignProfessionFromJobSite => {
            assign_profession_from_job_site(cx, memories)
        }
        VillagerBehavior::ResetProfession => reset_profession(cx, memories),
        VillagerBehavior::StrollToPoiList(state) => state.trigger(cx, memories, time),
        _ => false,
    }
}

/// The timed `checkExtraStartConditions`.
pub fn check_extra(
    kind: &mut VillagerBehavior,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
) -> bool {
    match kind {
        VillagerBehavior::GoToPotentialJobSite => {
            go_to_potential_job_site::check_extra(cx, memories)
        }
        VillagerBehavior::WorkAtPoi(state) => state.check_extra(cx, memories),
        _ => false,
    }
}

/// The timed `start`.
pub fn start(
    kind: &mut VillagerBehavior,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
    time: i64,
) {
    if let VillagerBehavior::WorkAtPoi(state) = kind {
        state.start(cx, memories, time);
    }
}

/// The timed `canStillUse`.
pub fn can_still_use(
    kind: &mut VillagerBehavior,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
    time: i64,
) -> bool {
    match kind {
        VillagerBehavior::GoToPotentialJobSite => {
            go_to_potential_job_site::can_still_use(cx, memories, time)
        }
        VillagerBehavior::WorkAtPoi(state) => state.can_still_use(cx, memories),
        _ => false,
    }
}

/// The timed `tick`.
pub fn tick(
    kind: &mut VillagerBehavior,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
    time: i64,
) {
    if let VillagerBehavior::GoToPotentialJobSite = kind {
        go_to_potential_job_site::tick(cx, memories, time);
    }
}

/// The timed `stop`.
pub fn stop(
    kind: &mut VillagerBehavior,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
    time: i64,
) {
    if let VillagerBehavior::GoToPotentialJobSite = kind {
        go_to_potential_job_site::stop(cx, memories, time);
    }
}

#[cfg(test)]
mod tests;
