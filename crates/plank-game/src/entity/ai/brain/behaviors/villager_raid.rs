//! The villager's raid reactions (M11e RB): panic, calming down, the bell, the pre-raid and
//! raid activities, hiding and the post-raid celebration.
//!
//! Every behavior is the source's: `VillagerPanicTrigger` (flee through the panic activity,
//! golem agreement every 100 ticks), `VillagerCalmDown`, `ReactToBell`, `SetRaidStatus`,
//! `ResetRaidStatus`, `RingBell`, `MoveToSkySeeingSpot`, `LocateHidingPlace`,
//! `SetHiddenState` and `CelebrateVillagersSurvivedRaid`, with `VillagerGoalPackages`'
//! priorities already wired in `brain/villager.rs`.
//!
//! The raid at the villager's position is the level's `RaidsStore` reached through
//! `BlockWorld::raid_level` (the seam the raider
//! goals use too): the nearest active raid within 96 blocks, as `ServerLevel.getRaidAt`;
//! the transient `RaidRuntimes` in `WorldContext::raids` give the live raider count.
//! Activity switches go through the brain's pending requests
//! ([`Memories::request_activity`] and [`Memories::request_default_activity`]), applied
//! right after the behavior that asked.
//!
//! Random sources: `SetRaidStatus`, `ResetRaidStatus` and `RingBell` draw from the level
//! random `L`; `MoveToSkySeeingSpot`, `LocateHidingPlace`'s random POI pick and the
//! celebration draw from the entity random `E`.

use plank_items::components::firework::{FireworkExplosion, FireworkShape, Fireworks};
use plank_items::components::scalar::DyeColor;
use plank_items::{ComponentType, ComponentValue, ItemId, ItemStack};
use plank_types::{BlockPos, Vec3};

use super::super::activity::Activity;
use super::super::memory::{
    Memories, MemoryId, MemoryStatus, MemoryValue, PositionTracker, WalkTarget,
};
use super::villager::VillagerBehavior;
use super::{block_distance_sqr, bottom_center, distance_sqr, walk_to_point};
use crate::entity::ai::AiCx;
use crate::entity::ai::navigation::ground::can_see_sky;
use crate::entity::mob::sounds;
use crate::entity::projectile::{firework, shoot::spawn_projectile};
use crate::loot::random::RandomSource;
use crate::village::poi::{Occupancy, PoiKind};
use crate::village::raid::{RaidData, VALID_RAID_RADIUS_SQR};
use crate::world::BlockWorld;
use crate::world::weather::motion_blocking_height;

/// `VillagerCalmDown.SAFE_DISTANCE_FROM_DANGER` squared: 36.0 is the squared distance.
const SAFE_DISTANCE_SQR: f64 = 36.0;
/// `RingBell.BELL_RING_CHANCE`: it rings when the level random float is above it.
const BELL_RING_CHANCE: f32 = 0.95;
/// `RingBell.RING_BELL_FROM_DISTANCE`: the meeting point must be this close.
const RING_BELL_FROM_DISTANCE: f64 = 3.0;
/// `SetHiddenState.HIDE_TIMEOUT`: the hiding place wait after the bell, in ticks.
const HIDE_TIMEOUT: i64 = 300;
/// The stay hidden time of the hide package (`create(15, 3)`: 15 seconds).
const HIDE_STAY_TICKS: i32 = 15 * 20;
/// The hide package's close-enough distance (`create(15, 3)`).
const HIDE_CLOSE_ENOUGH: i32 = 3;
/// The raid package's speed (`getRaidPackage(speedModifier)` with the villager's 0.5).
const RAID_SPEED: f32 = 0.5;
/// How many candidate spots the sky search draws before giving up.
const SKY_SPOT_TRIES: i32 = 10;
/// The sideways span of the sky search offsets, from which the reach is halved.
const SKY_SPOT_SIDE_SPAN: i32 = 20;
/// The vertical span of the sky search offsets, from which the reach is halved.
const SKY_SPOT_VERTICAL_SPAN: i32 = 6;

/// `LocateHidingPlace.create(radius, speedModifier, closeEnoughDist)`: the parameters of its
/// two call sites (the raid package and the hide package).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LocateHidingPlace {
    /// The random search radius around the body.
    pub radius: i32,
    /// The walk speed to the hiding place.
    pub speed: f32,
    /// How close is close enough.
    pub close_enough: i32,
}

impl LocateHidingPlace {
    /// The raid package's call: `create(24, speedModifier * 1.4F, 1)`.
    pub const RAID: Self = Self {
        radius: 24,
        speed: 0.5 * 1.4,
        close_enough: 1,
    };

    /// The hide package's call: `create(32, speedModifier * 1.25F, 2)`.
    pub const HIDE: Self = Self {
        radius: 32,
        speed: 0.5 * 1.25,
        close_enough: 2,
    };
}

/// `SetHiddenState`'s per-instance `MutableInt ticksHidden`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SetHiddenStateState {
    ticks_hidden: i32,
}

impl SetHiddenStateState {
    /// A fresh instance.
    pub const NEW: Self = Self { ticks_hidden: 0 };
}

/// `CelebrateVillagersSurvivedRaid`'s `currentRaid` reference, as the raid's id.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CelebrateState {
    current_raid: Option<i32>,
}

impl CelebrateState {
    /// A fresh instance.
    pub const NEW: Self = Self { current_raid: None };
}

// =============================================================================================
// The raid at a position
// =============================================================================================

/// `ServerLevel.getRaidAt(pos)`: the nearest active raid within 96 blocks, as its stored
/// record (`Raids.getNearbyRaid` then the map lookup). `None` when the level has no raids
/// data or no raid is near.
pub fn raid_at(world: &mut dyn BlockWorld, pos: BlockPos) -> Option<RaidData> {
    let id = world
        .raid_level()?
        .raids()?
        .get_nearby_raid(pos, VALID_RAID_RADIUS_SQR)?;
    raid_by_id(world, id)
}

/// The stored record of raid `id` (`Raids.get(id)`), `None` when it was removed.
pub fn raid_by_id(world: &mut dyn BlockWorld, id: i32) -> Option<RaidData> {
    world.raid_level()?.raids()?.get(id).cloned()
}

/// `Raid.getTotalRaidersAlive()`: the members of the raid's runtime membership, zero when
/// the raid has no runtime (nothing loaded, as after a reload before its raiders load).
pub fn raiders_alive(world: &mut dyn BlockWorld, id: i32) -> i32 {
    i32::try_from(
        world
            .context()
            .raids
            .get(id)
            .map_or(0, |runtime| runtime.membership().len()),
    )
    .unwrap_or(i32::MAX)
}

/// The raid at the body, if any.
fn raid_at_body(cx: &mut AiCx<'_, '_>) -> Option<RaidData> {
    let pos = cx.mob.base().block_pos();
    raid_at(cx.mob.world, pos)
}

/// The dimension and position of a `GlobalPos` memory, if it holds one.
fn global_pos(memories: &Memories, memory: MemoryId) -> Option<(String, BlockPos)> {
    let Some(MemoryValue::GlobalPos { dimension, pos }) = memories.get(memory) else {
        return None;
    };
    Some((dimension.clone(), *pos))
}

/// `raidExistsAndActive`: a raid at the body that is active and neither won nor lost.
pub fn raid_exists_and_active(cx: &mut AiCx<'_, '_>, _memories: &mut Memories) -> bool {
    raid_at_body(cx).is_some_and(|raid| raid.active && !raid.is_victory() && !raid.is_loss())
}

/// `raidExistsAndNotVictory`: the source returns true for a raid at the body that is
/// victorious, its name notwithstanding.
pub fn raid_exists_and_not_victory(cx: &mut AiCx<'_, '_>, _memories: &mut Memories) -> bool {
    raid_at_body(cx).is_some_and(|raid| raid.is_victory())
}

// =============================================================================================
// One-shots
// =============================================================================================

/// `VillagerCalmDown.create()`: with no danger left, forget the hurt memories and go back to
/// the schedule. Always runs.
pub fn villager_calm_down(cx: &mut AiCx<'_, '_>, memories: &mut Memories) -> bool {
    let hurt_near = memories
        .entity(MemoryId::HurtByEntity)
        .is_some_and(|entity| {
            cx.mob.living(entity).is_some_and(|facts| {
                distance_sqr(facts.pos, cx.mob.base().pos) <= SAFE_DISTANCE_SQR
            })
        });
    let feel_scared =
        memories.has(MemoryId::HurtBy) || memories.has(MemoryId::NearestHostile) || hurt_near;
    if !feel_scared {
        memories.erase(MemoryId::HurtBy);
        memories.erase(MemoryId::HurtByEntity);
        memories.request_schedule_update();
    }
    true
}

/// `ReactToBell.create()`: a bell without a raid at the body makes it hide.
pub fn react_to_bell(cx: &mut AiCx<'_, '_>, memories: &mut Memories) -> bool {
    if !memories.check(MemoryId::HeardBellTime, MemoryStatus::ValuePresent) {
        return false;
    }
    if raid_at_body(cx).is_none() {
        memories.request_activity(Activity::Hide);
    }
    true
}

/// `SetRaidStatus.create()`: one in twenty ticks, a nearby raid switches the default and
/// active activity to RAID (first wave spawned and not between waves) or `PRE_RAID`.
pub fn set_raid_status(cx: &mut AiCx<'_, '_>, memories: &mut Memories) -> bool {
    if cx.mob.l().next_int_bounded(20) != 0 {
        return false;
    }
    let Some(raid) = raid_at_body(cx) else {
        return true;
    };
    let alive = raiders_alive(cx.mob.world, raid.id);
    let activity = if raid.has_first_wave_spawned() && !raid.is_between_waves(alive) {
        Activity::Raid
    } else {
        Activity::PreRaid
    };
    memories.request_default_activity(activity);
    memories.request_activity(activity);
    true
}

/// `ResetRaidStatus.create()`: one in twenty ticks, no raid (or a stopped or lost one) puts
/// the default back to IDLE and follows the schedule again.
pub fn reset_raid_status(cx: &mut AiCx<'_, '_>, memories: &mut Memories) -> bool {
    if cx.mob.l().next_int_bounded(20) != 0 {
        return false;
    }
    let reset = raid_at_body(cx).is_none_or(|raid| raid.is_stopped() || raid.is_loss());
    if reset {
        memories.request_default_activity(Activity::Idle);
        memories.request_schedule_update();
    }
    true
}

/// `RingBell.create()`: five times in a hundred, a bell at the meeting point (within 3) is
/// rung by the villager. Paper's `BellRingEvent` sits in the bell's own ring call.
pub fn ring_bell(cx: &mut AiCx<'_, '_>, memories: &mut Memories) -> bool {
    if cx.mob.l().next_float() <= BELL_RING_CHANCE {
        return false;
    }
    let Some((_, pos)) = global_pos(memories, MemoryId::MeetingPoint) else {
        return false;
    };
    let body = cx.mob.base().block_pos();
    if block_distance_sqr(pos, body) < RING_BELL_FROM_DISTANCE * RING_BELL_FROM_DISTANCE
        && crate::blocks::families::state::name(cx.mob.world.state(pos)) == "minecraft:bell"
    {
        let entity = cx.mob.id;
        let _ = crate::redstone::bell::attempt_to_ring(
            cx.mob.world,
            pos,
            None,
            Some(crate::entity::EntityRef::Stored(entity)),
        );
    }
    true
}

/// `MoveToSkySeeingSpot.create(speedModifier)`: not under the sky, walk to a random nearby
/// spot that sees it (up to ten tries, each three `E` draws).
pub fn move_to_sky_seeing_spot(cx: &mut AiCx<'_, '_>, memories: &mut Memories) -> bool {
    if memories.check(MemoryId::WalkTarget, MemoryStatus::ValuePresent) {
        return false;
    }
    let body_pos = cx.mob.base().block_pos();
    if can_see_sky(&*cx.mob.world, body_pos) {
        return false;
    }
    if let Some(pos) = outdoor_position(cx) {
        memories.set(MemoryId::WalkTarget, walk_to_point(pos, RAID_SPEED, 0));
    }
    true
}

/// `MoveToSkySeeingSpot.getOutdoorPosition`: the first of ten random offsets whose column has
/// nothing above the body.
fn outdoor_position(cx: &mut AiCx<'_, '_>) -> Option<Vec3> {
    let standing_block = cx.mob.base().block_pos();
    let feet_height = cx.mob.base().pos.y;
    let side_reach = SKY_SPOT_SIDE_SPAN / 2;
    let vertical_reach = SKY_SPOT_VERTICAL_SPAN / 2;
    let mut tries_left = SKY_SPOT_TRIES;
    while tries_left > 0 {
        tries_left -= 1;
        // Draw order matters: sideways, vertical, then the other sideways axis.
        let offset = {
            let e = cx.mob.e();
            (
                e.next_int(SKY_SPOT_SIDE_SPAN) - side_reach,
                e.next_int(SKY_SPOT_VERTICAL_SPAN) - vertical_reach,
                e.next_int(SKY_SPOT_SIDE_SPAN) - side_reach,
            )
        };
        let candidate = BlockPos::new(
            standing_block.x.wrapping_add(offset.0),
            standing_block.y.wrapping_add(offset.1),
            standing_block.z.wrapping_add(offset.2),
        );
        if !has_no_blocks_above(&*cx.mob.world, feet_height, candidate) {
            continue;
        }
        return Some(bottom_center(candidate));
    }
    None
}

/// `MoveToSkySeeingSpot.hasNoBlocksAbove`: the position sees the sky and the column's
/// `MOTION_BLOCKING` height is not above the body.
fn has_no_blocks_above(world: &dyn BlockWorld, body_y: f64, target: BlockPos) -> bool {
    can_see_sky(world, target)
        && f64::from(motion_blocking_height(world, target.x, target.z)) <= body_y
}

/// `BlockPos.closerToCenterThan(position, distance)`: the block's centre is closer than
/// `distance` to `center`.
fn block_pos_closer_to_center_than(pos: BlockPos, center: Vec3, distance: f64) -> bool {
    let (dx, dy, dz) = (
        f64::from(pos.x) + 0.5 - center.x,
        f64::from(pos.y) + 0.5 - center.y,
        f64::from(pos.z) + 0.5 - center.z,
    );
    dx * dx + dy * dy + dz * dz < distance * distance
}

/// `LocateHidingPlace.create(radius, speed, closeEnough)`'s one-shot: a home near the body,
/// else a random one, else the home memory; it then clears the conflicting target memories
/// and walks there when far.
pub fn locate_hiding_place(
    state: &mut LocateHidingPlace,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
) -> bool {
    if !memories.check(MemoryId::WalkTarget, MemoryStatus::ValueAbsent) {
        return false;
    }
    for memory in [
        MemoryId::Home,
        MemoryId::HidingPlace,
        MemoryId::Path,
        MemoryId::LookTarget,
        MemoryId::BreedTarget,
        MemoryId::InteractionTarget,
    ] {
        if !memories.check(memory, MemoryStatus::Registered) {
            return false;
        }
    }
    let body_pos = cx.mob.base().block_pos();
    let body_center = cx.mob.base().pos;
    let dimension = cx.mob.world.context_ref().environment.dimension.to_string();
    let close_enough = f64::from(state.close_enough);
    let mut found = None;
    if let Some(poi) = cx.mob.world.poi_manager()
        && let Some(pos) = poi.find(
            |kind| kind == PoiKind::Home,
            |_| true,
            body_pos,
            state.close_enough + 1,
            Occupancy::Any,
        )
        && block_pos_closer_to_center_than(pos, body_center, close_enough)
    {
        found = Some(pos);
    }
    if found.is_none() {
        let homes: Vec<BlockPos> = cx.mob.world.poi_manager().map_or_else(Vec::new, |poi| {
            poi.get_in_range(
                |kind| kind == PoiKind::Home,
                body_pos,
                state.radius,
                Occupancy::Any,
            )
            .into_iter()
            .map(crate::village::poi::PoiRecord::pos)
            .collect()
        });
        found = random_of(homes, cx.mob.e());
    }
    if found.is_none() {
        found = global_pos(memories, MemoryId::Home).map(|(_, pos)| pos);
    }
    if let Some(pos) = found {
        memories.erase(MemoryId::Path);
        memories.erase(MemoryId::LookTarget);
        memories.erase(MemoryId::BreedTarget);
        memories.erase(MemoryId::InteractionTarget);
        memories.set(
            MemoryId::HidingPlace,
            MemoryValue::GlobalPos { dimension, pos },
        );
        if !block_pos_closer_to_center_than(pos, body_center, close_enough) {
            memories.set(
                MemoryId::WalkTarget,
                MemoryValue::WalkTarget(WalkTarget {
                    target: PositionTracker::Block(pos),
                    speed: state.speed,
                    close_enough: state.close_enough,
                }),
            );
        }
    }
    true
}

/// `PoiManager.getRandom`'s shuffle (Java's backward Fisher-Yates, `size - 1` draws) then the
/// first record: the position filter always accepts here. Reached this way because the POI
/// manager and the entity random both live in the same world borrow.
fn random_of(
    mut records: Vec<BlockPos>,
    random: &mut crate::util::java_random::JavaRandom,
) -> Option<BlockPos> {
    for i in (2..=records.len()).rev() {
        let bound = i32::try_from(i).unwrap_or(i32::MAX);
        let swap_to = usize::try_from(random.next_int(bound)).unwrap_or(0);
        records.swap(i - 1, swap_to);
    }
    records.into_iter().next()
}

/// `SetHiddenState.create(seconds, closeEnough)`'s one-shot: stay hidden near the hiding
/// place for `seconds * 20` ticks (or until 300 ticks after the bell), then forget both.
pub fn set_hidden_state(
    state: &mut SetHiddenStateState,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
    time: i64,
) -> bool {
    if !memories.check(MemoryId::HidingPlace, MemoryStatus::ValuePresent)
        || !memories.check(MemoryId::HeardBellTime, MemoryStatus::ValuePresent)
    {
        return false;
    }
    let Some(heard) = memories.long(MemoryId::HeardBellTime) else {
        return false;
    };
    let timed_out = heard.wrapping_add(HIDE_TIMEOUT) <= time;
    if state.ticks_hidden <= HIDE_STAY_TICKS && !timed_out {
        if let Some((_, hide_pos)) = global_pos(memories, MemoryId::HidingPlace) {
            let body = cx.mob.base().block_pos();
            if block_distance_sqr(hide_pos, body)
                < f64::from(HIDE_CLOSE_ENOUGH) * f64::from(HIDE_CLOSE_ENOUGH)
            {
                state.ticks_hidden += 1;
            }
        }
        true
    } else {
        memories.erase(MemoryId::HeardBellTime);
        memories.erase(MemoryId::HidingPlace);
        memories.request_schedule_update();
        state.ticks_hidden = 0;
        true
    }
}

// =============================================================================================
// The timed celebration
// =============================================================================================

/// `CelebrateVillagersSurvivedRaid.checkExtraStartConditions`: a victorious raid at the body
/// with nothing above it. The raid is remembered for the duration.
pub fn celebrate_check_extra(
    state: &mut CelebrateState,
    cx: &mut AiCx<'_, '_>,
    _memories: &mut Memories,
) -> bool {
    let pos = cx.mob.base().block_pos();
    let raid = raid_at(cx.mob.world, pos);
    state.current_raid = raid.as_ref().map(|raid| raid.id);
    raid.is_some_and(|raid| raid.is_victory())
        && has_no_blocks_above(&*cx.mob.world, cx.mob.base().pos.y, pos)
}

/// `CelebrateVillagersSurvivedRaid.canStillUse`: the remembered raid is not stopped.
///
/// A record no longer in the store counts as stopped: `Raids.tick` removes a raid only
/// after `Raid.stop` set its status to STOPPED, so a removed record is a stopped raid in
/// vanilla too (the behavior's `currentRaid` reference would read `isStopped()` true).
pub fn celebrate_can_still_use(state: &mut CelebrateState, cx: &mut AiCx<'_, '_>) -> bool {
    let Some(id) = state.current_raid else {
        return false;
    };
    raid_by_id(cx.mob.world, id).is_some_and(|raid| !raid.is_stopped())
}

/// `CelebrateVillagersSurvivedRaid.stop`: forget the raid and follow the schedule again.
pub fn celebrate_stop(state: &mut CelebrateState, memories: &mut Memories) {
    state.current_raid = None;
    memories.request_schedule_update();
}

/// `CelebrateVillagersSurvivedRaid.tick`: the celebrate sound and a firework, drawn from
/// `E` in the source's order.
pub fn celebrate_tick(state: &mut CelebrateState, cx: &mut AiCx<'_, '_>) {
    let _ = state;
    if cx.mob.e().next_int(100) == 0 {
        let pitch = sounds::voice_pitch(cx.mob);
        if let Some(sound) = sounds::sound_id("minecraft:entity.villager.celebrate") {
            cx.mob.sound(sound, 1.0, pitch);
        }
    }
    let pos = cx.mob.base().block_pos();
    let body_y = cx.mob.base().pos.y;
    if cx.mob.e().next_int(200) == 0 && has_no_blocks_above(&*cx.mob.world, body_y, pos) {
        let color = {
            let index = usize::try_from(cx.mob.e().next_int(16)).unwrap_or(0);
            DyeColor::ALL.get(index).copied().unwrap_or(DyeColor::White)
        };
        let flight = cx.mob.e().next_int(3);
        let stack = firework_stack(color, flight);
        let eyes = cx.mob.eye_pos();
        let owner = cx.mob.base().uuid;
        let rocket = firework::new_rocket(cx.mob.world, eyes, &stack, Some(owner), false);
        let _ = spawn_projectile(cx.mob.world, rocket, None, Some(&stack));
    }
}

/// `CelebrateVillagersSurvivedRaid.getFirework`: a rocket with one burst explosion of the
/// dye's color.
fn firework_stack(color: DyeColor, flight_duration: i32) -> ItemStack {
    let item = ItemId::from_name("minecraft:firework_rocket").unwrap_or(ItemId::AIR);
    let mut stack = ItemStack::of(item, 1);
    stack.set(
        ComponentType::FIREWORKS,
        ComponentValue::Fireworks(std::sync::Arc::new(Fireworks {
            flight_duration,
            explosions: vec![FireworkExplosion {
                shape: FireworkShape::Burst,
                colors: vec![crate::recipe::matching::firework_color(color)],
                fade_colors: Vec::new(),
                has_trail: false,
                has_twinkle: false,
            }],
        })),
    );
    stack
}

// =============================================================================================
// Dispatch
// =============================================================================================

/// The one-shot trigger of the raid behaviors without per-instance state.
pub fn trigger(
    kind: &mut VillagerBehavior,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
    time: i64,
) -> bool {
    let _ = time;
    match kind {
        super::villager::VillagerBehavior::VillagerCalmDown => villager_calm_down(cx, memories),
        super::villager::VillagerBehavior::ReactToBell => react_to_bell(cx, memories),
        super::villager::VillagerBehavior::SetRaidStatus => set_raid_status(cx, memories),
        super::villager::VillagerBehavior::ResetRaidStatus => reset_raid_status(cx, memories),
        super::villager::VillagerBehavior::RingBell => ring_bell(cx, memories),
        super::villager::VillagerBehavior::MoveToSkySeeingSpot => {
            move_to_sky_seeing_spot(cx, memories)
        }
        _ => false,
    }
}

/// The timed `checkExtraStartConditions` of `VillagerPanicTrigger` (the source has none, so
/// it always passes; its start does the danger test).
pub fn check_extra(
    kind: &mut VillagerBehavior,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
) -> bool {
    let _ = (cx, memories);
    matches!(kind, VillagerBehavior::VillagerPanicTrigger)
}

/// The timed `start` of `VillagerPanicTrigger`.
pub fn start(
    kind: &mut VillagerBehavior,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
    time: i64,
) {
    let _ = time;
    if matches!(kind, VillagerBehavior::VillagerPanicTrigger) {
        panic_start(cx, memories);
    }
}

/// `VillagerPanicTrigger.start`: with a hostile or an attacker, switch to the panic activity
/// (erasing the conflicting targets when it was not active yet).
fn panic_start(_cx: &mut AiCx<'_, '_>, memories: &mut Memories) {
    if !is_hurt(memories) && !has_hostile(memories) {
        return;
    }
    if !memories.is_active(Activity::Panic) {
        for memory in [
            MemoryId::Path,
            MemoryId::WalkTarget,
            MemoryId::LookTarget,
            MemoryId::BreedTarget,
            MemoryId::InteractionTarget,
        ] {
            memories.erase(memory);
        }
    }
    memories.request_activity(Activity::Panic);
}

/// `VillagerPanicTrigger.isHurt`: an attacker memory.
pub fn is_hurt(memories: &Memories) -> bool {
    memories.has(MemoryId::HurtBy)
}

/// `VillagerPanicTrigger.hasHostile`: a hostile memory.
pub fn has_hostile(memories: &Memories) -> bool {
    memories.has(MemoryId::NearestHostile)
}

/// The timed `canStillUse` of `VillagerPanicTrigger`.
pub fn can_still_use(
    kind: &mut VillagerBehavior,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
    time: i64,
) -> bool {
    let _ = (cx, time);
    if matches!(kind, VillagerBehavior::VillagerPanicTrigger) {
        is_hurt(memories) || has_hostile(memories)
    } else {
        false
    }
}

/// The timed `tick` of `VillagerPanicTrigger`: every 100 ticks, the golem agreement.
pub fn tick(
    kind: &mut VillagerBehavior,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
    time: i64,
) {
    if matches!(kind, VillagerBehavior::VillagerPanicTrigger) {
        crate::village::golem::panic_tick(cx, memories, time);
    }
}

/// The timed `stop`: nothing for the panic trigger (the source has none).
pub fn stop(
    kind: &mut VillagerBehavior,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
    time: i64,
) {
    let _ = (kind, cx, memories, time);
}

#[cfg(test)]
#[path = "villager_raid_tests.rs"]
mod tests;
