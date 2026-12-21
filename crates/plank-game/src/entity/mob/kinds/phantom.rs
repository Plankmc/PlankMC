//! `minecraft:phantom` (M11c1 PH): the flying insomnia mob.
//!
//! **Record.** `size` (0 to 64; the box scales by `1 + 0.15 × size` and the attack damage is
//! `6 + size` once the size changed), `anchor_pos` (a block int array, absent when unset) and
//! Paper's `Paper.SpawningEntity` (the player whose insomnia spawned it) and
//! `Paper.ShouldBurnInDay`. The move target, the attack phase and the move control's speed
//! are not saved. `finalizeSpawn` sets the anchor 5 blocks above its block and size 0.
//!
//! **Goals** ([`register_goals`]): the attack strategy (1), the sweep attack (2, `MOVE`), the
//! circle around the anchor (3, `MOVE`); target: the highest-player scan (1). With a target
//! the strategy starts in the circle phase with the anchor 20 to 39 above the target (never
//! below the sea level), counts 5 ticks (`adjustedTickDelay(10)` halves, as the goal does not update every tick), then swoops: the anchor is moved again, the phase
//! becomes swoop for `reducedTickDelay((8 + E.nextInt(4)) × 20)` ticks and the swoop sound plays. The sweep
//! goal flies at the target's middle and hits it on contact (box inflated by 0.2), then
//! returns to circling (also after a collision or a recent hurt). Every 20 ticks the sweep
//! searches for cats (alive, box inflated by 16): each hisses and any cat scares it off. The
//! circle goal orbits the anchor at a distance of 5 to 15 and a height of −4 to 5 around it,
//! redrawing them with chances 1/175, 1/125 and 1/225 a tick (`adjustedTickDelay` halves them).
//!
//! **Controls**: the move control ([`move_control_tick`]) turns at most 4° a tick towards the
//! move target and eases its speed (0.1 to 1.8 while it faces the target, towards 0.2
//! otherwise); the look control does nothing; the body control copies the yaw to the body and
//! the body to the head; it travels like a flier (the motion alone, ×0.91 in air).
//!
//! **Spawn rule**: a spawner or a valid floor below (`Mob.checkMobSpawnRules`). The phantom
//! spawner is the application's (`game/spawning/phantom.rs`).
use plank_items::{ItemId, ItemStack};
use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, ChunkPos, Vec3};

use super::super::sounds::{MobSoundSet, sound_id};
use super::super::spawn::{Finalize, SpawnGroupData};
use super::super::species::Species;
use super::super::{Mob, MobCtx};
use crate::blocks::families::state::is_air;
use crate::entity::ai::brain::Brain;
use crate::entity::ai::control::{JumpControl, MoveControl, degrees_difference, wrap_degrees};
use crate::entity::ai::goal::target::{block_of, inflate};
use crate::entity::ai::goal::{Flags, GoalKind, MOVE, reduced_tick_delay};
use crate::entity::ai::targeting::TargetingConditions;
use crate::entity::ai::{AiCx, LivingFacts, MobAi};
use crate::entity::data::{DataValue, SynchedData, index};
use crate::entity::item::uuid_tag;
use crate::entity::lightning::ThunderOutcome;
use crate::entity::physics::movement::{self, Landing, MoveFacts, MoverType};
use crate::entity::{Entity, EntityKind, EntityRef};
use crate::hooks::TargetReason;
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::InteractionResult;
use crate::living::damage::{DamageSource, HurtOutcome};
use crate::util::java_random::JavaRandom;
use crate::util::mth::{cos, sin};
use crate::world::BlockWorld;
use crate::world::events::WorldEvent;

/// `(float) Math.PI`.
const PI_F: f32 = std::f32::consts::PI;
/// `(float) (Math.PI / 180.0)`.
#[allow(clippy::cast_possible_truncation, reason = "vanilla's float constant")]
const DEG_TO_RAD: f32 = (std::f64::consts::PI / 180.0) as f32;
/// The level event of a phantom's swoop hit (`levelEvent(1039, pos, 0)`).
pub const SWOOP_HIT_LEVEL_EVENT: i32 = 1039;

/// `Phantom.AttackPhase`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AttackPhase {
    /// Orbit the anchor.
    #[default]
    Circle,
    /// Dive at the target.
    Swoop,
}

/// `Phantom`'s fields.
#[derive(Debug, Clone, PartialEq)]
pub struct PhantomData {
    /// `ID_SIZE` (0 to 64).
    pub size: i32,
    /// `anchorPoint`.
    pub anchor: Option<BlockPos>,
    /// `moveTargetPoint`.
    pub move_target: Vec3,
    /// `attackPhase`.
    pub phase: AttackPhase,
    /// `PhantomMoveControl.speed`.
    pub move_speed: f32,
    /// Paper's `spawningEntity`: the player whose insomnia spawned it.
    pub spawning_entity: Option<u128>,
    /// Paper's `shouldBurnInDay`.
    pub should_burn_in_day: bool,
}

impl Default for PhantomData {
    fn default() -> Self {
        Self {
            size: 0,
            anchor: None,
            move_target: Vec3::ZERO,
            phase: AttackPhase::Circle,
            move_speed: 0.1,
            spawning_entity: None,
            should_burn_in_day: true,
        }
    }
}

impl PhantomData {
    /// `readAdditionalSaveData`'s species part but the size ([`after_load`] sets it): the
    /// anchor and Paper's keys.
    pub fn load(&mut self, nbt: &Compound) {
        self.anchor = match nbt.int_array("anchor_pos") {
            Some(&[x, y, z]) => Some(BlockPos::new(x, y, z)),
            _ => None,
        };
        self.spawning_entity = match nbt.int_array("Paper.SpawningEntity") {
            Some(parts @ [_, _, _, _]) => Some(parts.iter().fold(0u128, |acc, part| {
                (acc << 32) | u128::from(part.cast_unsigned())
            })),
            _ => None,
        };
        self.should_burn_in_day = nbt.boolean("Paper.ShouldBurnInDay").unwrap_or(true);
    }

    /// `addAdditionalSaveData`'s species part: the anchor, the size and Paper's keys.
    pub fn save(&self, out: &mut Compound) {
        if let Some(anchor) = self.anchor {
            out.insert(
                "anchor_pos",
                Tag::IntArray(vec![anchor.x, anchor.y, anchor.z]),
            );
        }
        out.insert("size", self.size);
        if let Some(uuid) = self.spawning_entity {
            out.insert("Paper.SpawningEntity", uuid_tag(uuid));
        }
        out.insert("Paper.ShouldBurnInDay", self.should_burn_in_day);
    }
}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &[
    "anchor_pos",
    "size",
    "Paper.SpawningEntity",
    "Paper.ShouldBurnInDay",
];

/// The phantom fields of `species`, if it is a phantom.
pub const fn data(species: &Species) -> Option<&PhantomData> {
    match species {
        Species::Phantom(data) => Some(data),
        _ => None,
    }
}

/// The phantom fields of `species`, mutably.
pub const fn data_mut(species: &mut Species) -> Option<&mut PhantomData> {
    match species {
        Species::Phantom(data) => Some(data),
        _ => None,
    }
}

/// Whether `species` is a phantom.
pub const fn is_phantom(species: &Species) -> bool {
    matches!(species, Species::Phantom(_))
}

/// `Mth.clamp(size, 0, 64)`'s upper bound.
pub const MAX_SIZE: i32 = 64;

/// `setPhantomSize(size)` on the record: the clamped size and, when it changed, the attack
/// damage (`updatePhantomSizeInfo`: `6 + size`). The caller refreshes the box
/// ([`set_size_entity`]).
pub fn set_size(mob: &mut Mob, size: i32) {
    let size = size.clamp(0, MAX_SIZE);
    let Some(data) = data_mut(&mut mob.species) else {
        return;
    };
    if data.size == size {
        return;
    }
    data.size = size;
    mob.living
        .attributes
        .set_base("minecraft:attack_damage", f64::from(6 + size));
}

/// [`set_size`] on a whole entity: also its box and synched size.
pub fn set_size_entity(entity: &mut Entity, size: i32) {
    let type_id = entity.base.type_id;
    let EntityKind::Mob(mob) = &mut entity.kind else {
        return;
    };
    set_size(mob, size);
    let (width, height, _) =
        super::super::scaled_dimensions(type_id, &mob.species, false, super::super::scale_of(mob));
    entity.base.width = width;
    entity.base.height = height;
    super::super::spawn::sync_data(entity);
}

/// `readAdditionalSaveData`'s `setPhantomSize(size)`, after the living keys.
pub fn after_load(mob: &mut Mob, stored: &Compound) {
    if data(&mob.species).is_some() {
        set_size(mob, stored.int("size").unwrap_or(0));
    }
}

/// `getDefaultDimensions`: the type's box scaled by `1 + 0.15 × size`.
pub fn scaled(species: &Species, dimensions: (f32, f32, f32)) -> Option<(f32, f32, f32)> {
    let size = data(species)?.size;
    #[allow(clippy::cast_precision_loss, reason = "a size of at most 64")]
    let scale = 1.0_f32 + 0.15_f32 * size as f32;
    let (width, height, eye) = dimensions;
    Some((width * scale, height * scale, eye * scale))
}

/// The phantom fields of the mob in `cx`.
fn phantom_of<'a>(cx: &'a mut MobCtx<'_>) -> Option<&'a mut PhantomData> {
    data_mut(&mut cx.mob_mut().species)
}

/// `registerGoals`: see the module documentation.
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    let _ = type_id;
    ai.goals.add(
        1,
        GoalKind::Phantom(PhantomGoal::AttackStrategy { next_sweep_tick: 0 }),
    );
    ai.goals.add(
        2,
        GoalKind::Phantom(PhantomGoal::SweepAttack {
            is_scared_of_cat: false,
            cat_search_tick: 0,
        }),
    );
    ai.goals.add(
        3,
        GoalKind::Phantom(PhantomGoal::CircleAroundAnchor {
            angle: 0.0,
            distance: 0.0,
            height: 0.0,
            clockwise: 0.0,
        }),
    );
    ai.targets.add(
        1,
        GoalKind::Phantom(PhantomGoal::AttackPlayerTarget {
            next_scan_tick: reduced_tick_delay(20),
        }),
    );
}

/// The constructor's species draws from `E` after the goals (none).
pub fn constructor_draws(ai: &mut MobAi, e: &mut JavaRandom) {
    let _ = (ai, e);
}

/// `finalizeSpawn`: the anchor 5 blocks above the mob's block, size 0, then the generic one.
pub(crate) fn finalize(
    fin: &mut Finalize<'_, '_>,
    group: &mut SpawnGroupData,
    pos: Vec3,
    yaw: f32,
) {
    let _ = yaw;
    let block = block_of(pos);
    if let Some(data) = data_mut(&mut fin.mob.species) {
        data.anchor = Some(BlockPos::new(block.x, block.y + 5, block.z));
    }
    set_size(fin.mob, 0);
    fin.generic(group);
}

/// The synched values the record decides: the size.
pub fn sync_data(type_id: i32, data: &PhantomData, synched: &mut SynchedData) {
    if let Some(slot) = index(type_id, "ID_SIZE") {
        synched.set_typed(type_id, slot, DataValue::Int(data.size));
    }
}

/// The type's spawn rule (`Mob.checkMobSpawnRules`): a spawner, or a valid spawn floor below.
pub fn check_spawn_rules(
    world: &dyn BlockWorld,
    type_id: i32,
    reason: crate::hooks::SpawnReason,
    pos: BlockPos,
    l: &mut dyn crate::loot::random::RandomSource,
) -> bool {
    let _ = (type_id, l);
    if matches!(
        reason,
        crate::hooks::SpawnReason::Spawner | crate::hooks::SpawnReason::TrialSpawner
    ) {
        return true;
    }
    super::zombie::valid_spawn_floor(world.state(BlockPos::new(pos.x, pos.y - 1, pos.z)))
}

/// `customServerAiStep`.
pub fn custom_server_ai_step(cx: &mut AiCx<'_, '_>, brain: Option<&mut Brain>) {
    let _ = (cx, brain);
}

/// The species part of `aiStep` before `LivingEntity.aiStep`.
pub fn pre_ai_step(cx: &mut MobCtx<'_>) {
    let _ = cx;
}

/// The species part of `aiStep`.
pub fn ai_step(cx: &mut MobCtx<'_>) {
    let _ = cx;
}

/// The species part of `tick` before the living tick: `true` when the mob left the level.
pub fn pre_tick(cx: &mut MobCtx<'_>) -> bool {
    let _ = cx;
    false
}

/// The species part of `tick` after the living tick.
pub fn post_tick(cx: &mut MobCtx<'_>) {
    let _ = cx;
}

/// The species part of `actuallyHurt` after a hurt.
pub fn on_hurt(cx: &mut MobCtx<'_>, source: &DamageSource, outcome: &HurtOutcome) {
    let _ = (cx, source, outcome);
}

/// The species part of `hurtServer` after the living one.
pub fn after_hurt(cx: &mut MobCtx<'_>, source: &DamageSource, outcome: &HurtOutcome) {
    let _ = (cx, source, outcome);
}

/// The species part of `hurtServer` before the living one: `Some` answers the hurt.
pub fn before_hurt(
    world: &mut dyn BlockWorld,
    id: i32,
    source: &DamageSource,
    amount: f32,
) -> Option<HurtOutcome> {
    let _ = (world, id, source, amount);
    None
}

/// `mobInteract`.
pub fn interact(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    let _ = (cx, player, hand);
    InteractionResult::Pass
}

/// The mob's sound events.
pub fn sounds(mob: &Mob, type_id: i32) -> MobSoundSet {
    let _ = (mob, type_id);
    MobSoundSet {
        ambient: sound_id("minecraft:entity.phantom.ambient"),
        hurt: sound_id("minecraft:entity.phantom.hurt"),
        death: sound_id("minecraft:entity.phantom.death"),
        step: None,
    }
}

/// `getBaseExperienceReward`.
pub fn experience_reward(cx: &mut MobCtx<'_>) -> i32 {
    super::super::drops::base_experience_reward(cx)
}

/// `getMaxHeadYRot`.
pub fn max_head_yaw(mob: &Mob) -> f32 {
    let _ = mob;
    super::DEFAULT_MAX_HEAD_YAW
}

/// `performRangedAttack(target, power)`.
pub fn perform_ranged_attack(cx: &mut AiCx<'_, '_>, target: EntityRef, power: f32) {
    let _ = (cx, target, power);
}

/// `Mth.approach(current, target, increment)`.
fn approach(current: f32, target: f32, increment: f32) -> f32 {
    let increment = increment.abs();
    if current < target {
        (current + increment).min(target)
    } else {
        (current - increment).max(target)
    }
}

/// `Mth.approachDegrees(current, target, increment)`.
fn approach_degrees(current: f32, target: f32, increment: f32) -> f32 {
    approach(
        current,
        current + degrees_difference(current, target),
        increment,
    )
}

/// The glide state before steering: where the marker is, and the tucked-down heading
/// and pace a collision may have reset.
struct GlideStart {
    at: Vec3,
    velocity: Vec3,
    marker: Vec3,
    heading: f32,
    pace: f32,
}

/// What steering decided, before anything is written back.
struct GlideResult {
    pace: f32,
    heading: f32,
    body_heading: Option<f32>,
    nose_pitch: Option<f32>,
    blended: Option<Vec3>,
}

/// The offsets to the marker, rescaled by how much of the span is climb.
struct ScaledGlide {
    east: f64,
    climb: f64,
    north: f64,
    flat_span: f64,
    full_span: f64,
}

/// The species' own steering: it always runs instead of the default one.
pub fn move_control_tick(
    cx: &mut MobCtx<'_>,
    moves: &mut MoveControl,
    jump: &mut JumpControl,
    nav_done: bool,
) -> bool {
    glide_toward_marker(cx, moves, jump, nav_done)
}

/// Snapshot, steer, then commit. The collision reversal and pace reset happen inside
/// the snapshot, before any distance is measured.
fn glide_toward_marker(
    cx: &mut MobCtx<'_>,
    moves: &mut MoveControl,
    jump: &mut JumpControl,
    travelled: bool,
) -> bool {
    let _ = (moves, jump, travelled);
    if !is_phantom(&cx.mob().species) {
        return false;
    }
    let Some(start) = GlideStart::snapshot(cx) else {
        return false;
    };
    let verdict = steer_toward_marker(&start);
    commit_glide(cx, &verdict);
    true
}

impl GlideStart {
    /// Read the live state once; a collision turns the heading around and drops the
    /// pace before anything else uses them.
    fn snapshot(cx: &mut MobCtx<'_>) -> Option<Self> {
        let base = cx.base();
        let (at, velocity, struck, mut heading) =
            (base.pos, base.motion, base.horizontal_collision, base.yaw);
        let (marker, mut pace) = {
            let fields = phantom_of(cx)?;
            (fields.move_target, fields.move_speed)
        };
        if struck {
            heading += 180.0;
            pace = 0.1;
        }
        Some(Self {
            at,
            velocity,
            marker,
            heading,
            pace,
        })
    }
}

/// Rescale the sideways offsets by the climb share. The span comparisons and the
/// narrowing order of the taper are pinned.
fn rescale_offsets(start: &GlideStart) -> Option<ScaledGlide> {
    let east_raw = start.marker.x - start.at.x;
    let climb = start.marker.y - start.at.y;
    let north_raw = start.marker.z - start.at.z;
    let flat_raw = (east_raw * east_raw + north_raw * north_raw).sqrt();
    match flat_raw.abs().partial_cmp(&f64::from(1.0e-5_f32)) {
        Some(std::cmp::Ordering::Greater) => {}
        _ => return None,
    }
    let taper = 1.0 - (climb * f64::from(0.7_f32)).abs() / flat_raw;
    let east = east_raw * taper;
    let north = north_raw * taper;
    let flat_span = (east * east + north * north).sqrt();
    let full_span = (east * east + north * north + climb * climb).sqrt();
    Some(ScaledGlide {
        east,
        climb,
        north,
        flat_span,
        full_span,
    })
}

/// Turn at most a few degrees toward the marker and ease the pace: full pace only when
/// already nearly facing it, a crawl otherwise.
#[allow(
    clippy::cast_possible_truncation,
    reason = "the basis angle narrows to single precision"
)]
fn turn_and_pace(start: &GlideStart, scaled: &ScaledGlide) -> (f32, f32) {
    let stem_angle = crate::util::mth::atan2(scaled.north, scaled.east) as f32;
    let from_side = wrap_degrees(start.heading + 90.0);
    let toward_side = wrap_degrees(stem_angle * (180.0_f32 / PI_F));
    let heading = approach_degrees(from_side, toward_side, 4.0) - 90.0;
    let pace = if degrees_difference(start.heading, heading).abs() < 3.0 {
        approach(start.pace, 1.8, 0.005 * (1.8 / start.pace))
    } else {
        approach(start.pace, 0.2, 0.025)
    };
    (heading, pace)
}

/// The nose pitch, then the blended velocity. The trig order and the single-precision
/// factors are pinned: east drive, north drive, climb drive, each eased a fifth of the
/// way from the current velocity.
#[allow(
    clippy::cast_possible_truncation,
    reason = "the pitch narrows to single precision"
)]
fn pitch_and_blend(
    start: &GlideStart,
    scaled: &ScaledGlide,
    heading: f32,
    pace: f32,
) -> (f32, Vec3) {
    // The factor is a float constant, not a double multiply then divide: the committed
    // oracle trace matches this form.
    let nose_pitch = (-(crate::util::mth::atan2(-scaled.climb, scaled.flat_span)
        * f64::from(180.0_f32 / PI_F))) as f32;
    let along = heading + 90.0;
    let east_drive =
        f64::from(pace * cos(along * DEG_TO_RAD)) * (scaled.east / scaled.full_span).abs();
    let north_drive =
        f64::from(pace * sin(along * DEG_TO_RAD)) * (scaled.north / scaled.full_span).abs();
    let climb_drive =
        f64::from(pace * sin(nose_pitch * DEG_TO_RAD)) * (scaled.climb / scaled.full_span).abs();
    let blended = Vec3::new(
        start.velocity.x + (east_drive - start.velocity.x) * 0.2,
        start.velocity.y + (climb_drive - start.velocity.y) * 0.2,
        start.velocity.z + (north_drive - start.velocity.z) * 0.2,
    );
    (nose_pitch, blended)
}

/// Steer from the snapshot; a marker straight overhead leaves heading and pace as
/// snapshotted, with nothing else decided.
fn steer_toward_marker(start: &GlideStart) -> GlideResult {
    let Some(scaled) = rescale_offsets(start) else {
        return GlideResult {
            pace: start.pace,
            heading: start.heading,
            body_heading: None,
            nose_pitch: None,
            blended: None,
        };
    };
    let (heading, pace) = turn_and_pace(start, &scaled);
    let (nose_pitch, blended) = pitch_and_blend(start, &scaled, heading, pace);
    GlideResult {
        pace,
        heading,
        body_heading: Some(heading),
        nose_pitch: Some(nose_pitch),
        blended: Some(blended),
    }
}

/// Write the verdict back in one sweep: pace, heading, body heading, nose pitch,
/// velocity, each finite-guarded where it was decided.
fn commit_glide(cx: &mut MobCtx<'_>, verdict: &GlideResult) {
    if let Some(fields) = phantom_of(cx) {
        fields.move_speed = verdict.pace;
    }
    if verdict.heading.is_finite() {
        cx.base_mut().yaw = verdict.heading;
    }
    if let Some(body_heading) = verdict.body_heading.filter(|value| value.is_finite()) {
        cx.mob_mut().mob.body.body_yaw = body_heading;
    }
    if let Some(nose_pitch) = verdict.nose_pitch.filter(|value| value.is_finite()) {
        cx.base_mut().pitch = nose_pitch;
    }
    if let Some(blended) = verdict.blended {
        cx.base_mut().motion = blended;
    }
}

/// `isFood`.
pub fn is_food(item: ItemId) -> bool {
    let _ = item;
    false
}

/// `canAttack(target)`.
pub fn can_attack(cx: &MobCtx<'_>, target: &LivingFacts) -> bool {
    crate::entity::ai::targeting::can_attack(cx, target)
}

/// `canUseNonMeleeWeapon(stack)`.
pub fn can_use_non_melee_weapon(stack: &ItemStack) -> bool {
    let _ = stack;
    false
}

/// `thunderHit`: the base `Entity.thunderHit` until the kind has its own.
pub fn thunder_hit(cx: &mut MobCtx<'_>, bolt: i32) -> ThunderOutcome {
    let _ = (cx, bolt);
    ThunderOutcome::Base
}

/// `killedEntity` with this mob as the killer: whether the victim's death drops go on.
pub fn killed_entity(cx: &mut MobCtx<'_>, victim: i32, source: &DamageSource) -> bool {
    let _ = (cx, victim, source);
    true
}

/// Whether the kind replaces the ground `travel` ([`travel`]): the phantom flies.
pub fn overrides_travel(mob: &Mob) -> bool {
    is_phantom(&mob.species)
}

/// `travelFlying(input, 0.2)` of the stored phantom `id` (the input is zero: nothing rides
/// it): `move(SELF, deltaMovement)`, then the motion scaled by 0.8 in water, 0.5 in lava and
/// 0.91 in air. `checkFallDamage` does nothing, so no landing comes back.
pub fn travel(world: &mut dyn BlockWorld, id: i32) -> Option<Landing> {
    let entity = world.context().entities.get_mut(id)?;
    let facts = MoveFacts::of(entity);
    let motion = entity.base.motion;
    let mut state = std::mem::take(&mut entity.base.physics);
    let in_water = state.in_water;
    let _ = movement::move_with(world, id, &mut state, &facts, MoverType::SelfMove, motion);
    let feet = {
        let entity = world.context().entities.get_mut(id)?;
        entity.base.physics = state;
        entity.base.block_pos()
    };
    let in_lava = crate::fluids::state::fluid_state(world.state(feet)).is_lava();
    let factor = if in_water {
        f64::from(0.8_f32)
    } else if in_lava {
        0.5
    } else {
        f64::from(0.91_f32)
    };
    let entity = world.context().entities.get_mut(id)?;
    let current = entity.base.motion;
    entity.base.motion = Vec3::new(current.x * factor, current.y * factor, current.z * factor);
    None
}

/// `canStandOnFluid(fluid)`.
pub fn can_stand_on_fluid(mob: &Mob, fluid_state: u16) -> bool {
    let _ = (mob, fluid_state);
    false
}

/// `isSensitiveToWater`'s damage at the tail of `aiStep`.
pub fn hurt_by_water(cx: &mut MobCtx<'_>) {
    let _ = cx;
}

/// The kind's part of `setTarget` once the target changed.
pub fn on_target_set(cx: &mut MobCtx<'_>) {
    let _ = cx;
}

/// The kind's part of `remove`, before the record leaves.
pub fn before_remove(world: &mut dyn BlockWorld, id: i32) {
    let _ = (world, id);
}

/// `removeWhenFarAway`: `None` keeps the shared rule.
pub fn remove_when_far_away(
    species: &crate::entity::mob::species::Species,
    named: bool,
) -> Option<bool> {
    let _ = (species, named);
    None
}

/// `Level.getHeightmapPos(MOTION_BLOCKING, pos)`: the block over the column's highest
/// motion-blocking block.
fn motion_blocking_pos(world: &dyn BlockWorld, pos: BlockPos) -> BlockPos {
    use plank_world::HeightmapKind;

    let Some(chunk) = world.chunk_at(ChunkPos::new(pos.x >> 4, pos.z >> 4)) else {
        return BlockPos::new(pos.x, world.min_y(), pos.z);
    };
    #[allow(clippy::cast_sign_loss, reason = "masked to 0..=15")]
    let index = ((pos.x & 15) | ((pos.z & 15) << 4)) as usize;
    let stored = match chunk.heightmaps().get(HeightmapKind::MotionBlocking) {
        Some(map) if !chunk.heightmaps_stale() => map.get(index),
        _ => chunk
            .primed_heightmap(HeightmapKind::MotionBlocking)
            .get(index),
    };
    BlockPos::new(
        pos.x,
        chunk.min_y() + i32::try_from(stored).unwrap_or(0),
        pos.z,
    )
}

/// The kind's own goals.
#[derive(Debug, Clone, PartialEq)]
pub enum PhantomGoal {
    /// `PhantomAttackStrategyGoal`.
    AttackStrategy {
        /// `nextSweepTick`.
        next_sweep_tick: i32,
    },
    /// `PhantomSweepAttackGoal`.
    SweepAttack {
        /// `isScaredOfCat`.
        is_scared_of_cat: bool,
        /// `catSearchTick`.
        cat_search_tick: i32,
    },
    /// `PhantomCircleAroundAnchorGoal`.
    CircleAroundAnchor {
        /// `angle`.
        angle: f32,
        /// `distance`.
        distance: f32,
        /// `height`.
        height: f32,
        /// `clockwise`.
        clockwise: f32,
    },
    /// `PhantomAttackPlayerTargetGoal`.
    AttackPlayerTarget {
        /// `nextScanTick`.
        next_scan_tick: i32,
    },
}

/// `canAttack(level, target, DEFAULT)`: the combat conditions with the line of sight.
fn can_attack_target(cx: &mut AiCx<'_, '_>, target: EntityRef) -> bool {
    let Some(facts) = cx.mob.living(target) else {
        return false;
    };
    TargetingConditions::combat().test(&mut *cx.mob, Some(&mut *cx.sensing), &facts)
}

/// `PhantomMoveTargetGoal.touchingTarget`.
fn touching_target(cx: &mut AiCx<'_, '_>) -> bool {
    let pos = cx.mob.base().pos;
    let Some(fields) = phantom_of(cx.mob) else {
        return false;
    };
    let t = fields.move_target;
    let (dx, dy, dz) = (t.x - pos.x, t.y - pos.y, t.z - pos.z);
    dx * dx + dy * dy + dz * dz < 4.0
}

/// `PhantomAttackStrategyGoal.setAnchorAboveTarget`.
fn set_anchor_above_target(cx: &mut AiCx<'_, '_>) {
    if phantom_of(cx.mob).is_none_or(|fields| fields.anchor.is_none()) {
        return;
    }
    let Some(target) = cx.mob.target().and_then(|target| cx.mob.living(target)) else {
        return;
    };
    let block = block_of(target.pos);
    let above = 20 + cx.mob.e().next_int(20);
    let sea = cx.mob.environment().sea_level;
    let mut anchor = BlockPos::new(block.x, block.y + above, block.z);
    if anchor.y < sea {
        anchor = BlockPos::new(anchor.x, sea + 1, anchor.z);
    }
    if let Some(fields) = phantom_of(cx.mob) {
        fields.anchor = Some(anchor);
    }
}

/// `PhantomCircleAroundAnchorGoal.selectNext`.
fn select_next(cx: &mut AiCx<'_, '_>, angle: &mut f32, distance: f32, height: f32, clockwise: f32) {
    let here = cx.mob.base().block_pos();
    let Some(fields) = phantom_of(cx.mob) else {
        return;
    };
    let anchor = *fields.anchor.get_or_insert(here);
    *angle += clockwise * 15.0 * DEG_TO_RAD;
    fields.move_target = Vec3::new(
        f64::from(anchor.x) + f64::from(distance * cos(*angle)),
        f64::from(anchor.y) + f64::from(-4.0_f32 + height),
        f64::from(anchor.z) + f64::from(distance * sin(*angle)),
    );
}

/// Paper's `EntitySelector.IS_INSOMNIAC`: the player's time since rest, at least 1, reaches
/// `player-insomnia-start-ticks`.
fn is_insomniac(cx: &AiCx<'_, '_>, facts: &LivingFacts) -> bool {
    let EntityRef::Player(id) = facts.entity else {
        return false;
    };
    cx.mob
        .world
        .players()
        .iter()
        .find(|player| player.entity_id == id)
        .is_some_and(|player| {
            player.time_since_rest.max(1)
                >= crate::world::paper_defaults::PHANTOM_INSOMNIA_START_TICKS
        })
}

impl PhantomGoal {
    /// Every goal of the enum, in declaration order.
    pub const ALL: &'static [Self] = &[
        Self::AttackStrategy { next_sweep_tick: 0 },
        Self::SweepAttack {
            is_scared_of_cat: false,
            cat_search_tick: 0,
        },
        Self::CircleAroundAnchor {
            angle: 0.0,
            distance: 0.0,
            height: 0.0,
            clockwise: 0.0,
        },
        Self::AttackPlayerTarget { next_scan_tick: 10 },
    ];

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        match self {
            Self::AttackStrategy { .. } | Self::AttackPlayerTarget { .. } => 0,
            Self::SweepAttack { .. } | Self::CircleAroundAnchor { .. } => MOVE,
        }
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        match self {
            Self::AttackStrategy { .. } => "PhantomAttackStrategyGoal",
            Self::SweepAttack { .. } => "PhantomSweepAttackGoal",
            Self::CircleAroundAnchor { .. } => "PhantomCircleAroundAnchorGoal",
            Self::AttackPlayerTarget { .. } => "PhantomAttackPlayerTargetGoal",
        }
    }

    /// `canUse`.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let Some(phase) = data(&cx.mob.mob().species).map(|fields| fields.phase) else {
            return false;
        };
        match self {
            Self::AttackStrategy { .. } => cx
                .mob
                .target()
                .is_some_and(|target| can_attack_target(cx, target)),
            Self::SweepAttack { .. } => cx.mob.target().is_some() && phase == AttackPhase::Swoop,
            Self::CircleAroundAnchor { .. } => {
                cx.mob.target().is_none() || phase == AttackPhase::Circle
            }
            Self::AttackPlayerTarget { next_scan_tick } => {
                if *next_scan_tick > 0 {
                    *next_scan_tick -= 1;
                    return false;
                }
                *next_scan_tick = reduced_tick_delay(60);
                Self::scan_players(cx)
            }
        }
    }

    /// `PhantomAttackPlayerTargetGoal.canUse` past the scan delay: the players in the
    /// attack range, the highest first, the first the phantom can attack becomes the target.
    fn scan_players(cx: &mut AiCx<'_, '_>) -> bool {
        let attack_targeting = TargetingConditions::combat().range(64.0);
        let area = inflate(cx.mob.base().bounding_box(), 16.0, 64.0, 16.0);
        let nearby = cx
            .mob
            .living_in_of(&area, &|_, is_player| is_player, &mut |_| true);
        let mut players = Vec::new();
        for facts in nearby {
            if attack_targeting.test(&mut *cx.mob, Some(&mut *cx.sensing), &facts) {
                players.push(facts);
            }
        }
        if players.is_empty() {
            return false;
        }
        players.sort_by(|a, b| b.pos.y.total_cmp(&a.pos.y));
        for facts in players {
            if TargetingConditions::combat().test(&mut *cx.mob, Some(&mut *cx.sensing), &facts) {
                // Paper (`phantoms-only-attack-insomniacs`, on by default): only a player
                // whose time since rest reaches the insomnia start becomes the target.
                if !is_insomniac(cx, &facts) {
                    continue;
                }
                cx.mob
                    .set_target(Some(facts.entity), TargetReason::ClosestPlayer);
                return true;
            }
        }
        false
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::AttackStrategy { .. } | Self::AttackPlayerTarget { .. } => cx
                .mob
                .target()
                .is_some_and(|target| can_attack_target(cx, target)),
            Self::SweepAttack {
                is_scared_of_cat,
                cat_search_tick,
            } => {
                let Some(target) = cx.mob.target() else {
                    return false;
                };
                let Some(facts) = cx.mob.living(target) else {
                    return false;
                };
                if !facts.alive || facts.spectator || (facts.is_player && facts.creative) {
                    return false;
                }
                let swooping = data(&cx.mob.mob().species)
                    .is_some_and(|fields| fields.phase == AttackPhase::Swoop);
                if !swooping {
                    return false;
                }
                // Every 20 ticks: the cats around it hiss; one scares it off.
                let tick = cx.mob.base().tick_count;
                if tick > *cat_search_tick {
                    *cat_search_tick = tick + 20;
                    let area = inflate(cx.mob.base().bounding_box(), 16.0, 16.0, 16.0);
                    let cat_type =
                        crate::entity::types::type_id("minecraft:cat").unwrap_or(i32::MIN);
                    let cats = cx.mob.living_in_of(
                        &area,
                        &|type_id, _| type_id == cat_type,
                        &mut |facts| facts.alive,
                    );
                    for cat in &cats {
                        if let EntityRef::Stored(id) = cat.entity {
                            super::cat::hiss_entity(&mut *cx.mob.world, id);
                        }
                    }
                    *is_scared_of_cat = !cats.is_empty();
                }
                !*is_scared_of_cat
            }
            Self::CircleAroundAnchor { .. } => {
                let phase = data(&cx.mob.mob().species).map(|fields| fields.phase);
                cx.mob.target().is_none() || phase == Some(AttackPhase::Circle)
            }
        }
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        let _ = self;
        true
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::AttackStrategy { next_sweep_tick } => {
                *next_sweep_tick = reduced_tick_delay(10);
                if let Some(fields) = phantom_of(cx.mob) {
                    fields.phase = AttackPhase::Circle;
                }
                set_anchor_above_target(cx);
            }
            Self::CircleAroundAnchor {
                angle,
                distance,
                height,
                clockwise,
            } => {
                *distance = 5.0 + cx.mob.e().next_float() * 10.0;
                *height = -4.0 + cx.mob.e().next_float() * 9.0;
                *clockwise = if cx.mob.e().next_boolean() { 1.0 } else { -1.0 };
                select_next(cx, angle, *distance, *height, *clockwise);
            }
            Self::SweepAttack { .. } | Self::AttackPlayerTarget { .. } => {}
        }
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::AttackStrategy { .. } => {
                let Some(anchor) = phantom_of(cx.mob).and_then(|fields| fields.anchor) else {
                    return;
                };
                let top = motion_blocking_pos(cx.mob.world.as_dyn(), anchor);
                let above = 10 + cx.mob.e().next_int(20);
                if let Some(fields) = phantom_of(cx.mob) {
                    fields.anchor = Some(BlockPos::new(top.x, top.y + above, top.z));
                }
            }
            Self::SweepAttack { .. } => {
                cx.mob.set_target(None, TargetReason::Unknown);
                if let Some(fields) = phantom_of(cx.mob) {
                    fields.phase = AttackPhase::Circle;
                }
            }
            Self::CircleAroundAnchor { .. } | Self::AttackPlayerTarget { .. } => {}
        }
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::AttackStrategy { next_sweep_tick } => Self::tick_strategy(next_sweep_tick, cx),
            Self::SweepAttack { .. } => Self::tick_sweep(cx),
            Self::CircleAroundAnchor {
                angle: sweep,
                distance: radius,
                height: hover,
                clockwise: bank,
            } => Self::tend_orbit(cx, sweep, radius, hover, bank),
            Self::AttackPlayerTarget { .. } => {}
        }
    }

    /// `PhantomAttackStrategyGoal.tick`.
    fn tick_strategy(next_sweep_tick: &mut i32, cx: &mut AiCx<'_, '_>) {
        let circling =
            data(&cx.mob.mob().species).is_some_and(|fields| fields.phase == AttackPhase::Circle);
        if !circling {
            return;
        }
        *next_sweep_tick -= 1;
        if *next_sweep_tick > 0 {
            return;
        }
        Self::begin_swoop(cx, next_sweep_tick);
    }

    /// Turn from circling to swooping: mark the phase, set the anchor over the
    /// target, draw the next wait and the swoop pitch, then sound the swoop.
    fn begin_swoop(cx: &mut AiCx<'_, '_>, next_sweep_tick: &mut i32) {
        if let Some(fields) = phantom_of(cx.mob) {
            fields.phase = AttackPhase::Swoop;
        }
        set_anchor_above_target(cx);
        *next_sweep_tick = reduced_tick_delay((8 + cx.mob.e().next_int(4)) * 20);
        let swoop_pitch = 0.95 + cx.mob.e().next_float() * 0.1;
        if let Some(sound) = sound_id("minecraft:entity.phantom.swoop") {
            cx.mob.sound(sound, 10.0, swoop_pitch);
        }
    }

    /// `PhantomSweepAttackGoal.tick`.
    fn tick_sweep(cx: &mut AiCx<'_, '_>) {
        let Some(target) = cx.mob.target() else {
            return;
        };
        let Some(facts) = cx.mob.living(target) else {
            return;
        };
        let middle = Vec3::new(
            facts.pos.x,
            facts.pos.y + (facts.bounding_box[4] - facts.bounding_box[1]) * 0.5,
            facts.pos.z,
        );
        if let Some(fields) = phantom_of(cx.mob) {
            fields.move_target = middle;
        }
        let mine = inflate(cx.mob.base().bounding_box(), 0.2, 0.2, 0.2);
        let theirs = facts.bounding_box;
        let intersects = mine[0] < theirs[3]
            && mine[3] > theirs[0]
            && mine[1] < theirs[4]
            && mine[4] > theirs[1]
            && mine[2] < theirs[5]
            && mine[5] > theirs[2];
        if intersects {
            let in_26_4 = plank_data::game_data::current() == plank_data::GameVersion::V26_4;
            // 26.4 sets the circle phase first, then hits and sounds only what it sees.
            if in_26_4 && let Some(fields) = phantom_of(cx.mob) {
                fields.phase = AttackPhase::Circle;
            }
            if !in_26_4 || cx.sensing.has_line_of_sight(cx.mob, target) {
                crate::entity::mob::attack::do_hurt_target(cx.mob, target);
                if cx.mob.entity().is_none() {
                    return;
                }
                if !in_26_4 && let Some(fields) = phantom_of(cx.mob) {
                    fields.phase = AttackPhase::Circle;
                }
                if !cx.mob.base().silent {
                    let pos = cx.mob.base().block_pos();
                    cx.mob.world.context().events.push(WorldEvent::LevelEvent {
                        event: SWOOP_HIT_LEVEL_EVENT,
                        pos,
                        data: 0,
                        global: false,
                        except: None,
                    });
                }
            }
        } else if (cx.mob.base().horizontal_collision || cx.mob.mob().living.hurt_time > 0)
            && let Some(fields) = phantom_of(cx.mob)
        {
            fields.phase = AttackPhase::Circle;
        }
    }

    /// Tend one circling spell: season the ring, maybe reset the heading, then keep the
    /// aim off the floor and the ceiling. Draw order matters: the hover gate first, the
    /// radius gate second, the heading gate third, each with its float only on a hit.
    fn tend_orbit(
        cx: &mut AiCx<'_, '_>,
        sweep: &mut f32,
        radius: &mut f32,
        hover: &mut f32,
        bank: &mut f32,
    ) {
        Self::redraw_hover_band(cx, hover);
        Self::widen_orbit_ring(cx, radius, bank);
        Self::reset_heading_when_due(cx, sweep, *radius, *hover, *bank);
        Self::guard_floor_and_roof(cx, sweep, *radius, hover, *bank);
    }

    /// The hover gate: redraw the band the aim rides at.
    fn redraw_hover_band(cx: &mut AiCx<'_, '_>, hover: &mut f32) {
        if cx.mob.e().next_int(reduced_tick_delay(350)) == 0 {
            *hover = -4.0 + cx.mob.e().next_float() * 9.0;
        }
    }

    /// The radius gate: widen the ring, wrapping back to the narrowest and reversing
    /// the bank past the widest ring.
    fn widen_orbit_ring(cx: &mut AiCx<'_, '_>, radius: &mut f32, bank: &mut f32) {
        if cx.mob.e().next_int(reduced_tick_delay(250)) == 0 {
            *radius += 1.0;
            if *radius > 15.0 {
                *radius = 5.0;
                *bank = -*bank;
            }
        }
    }

    /// The heading gate, then a repick when the aim point has been reached.
    fn reset_heading_when_due(
        cx: &mut AiCx<'_, '_>,
        sweep: &mut f32,
        radius: f32,
        hover: f32,
        bank: f32,
    ) {
        if cx.mob.e().next_int(reduced_tick_delay(450)) == 0 {
            *sweep = cx.mob.e().next_float() * 2.0 * PI_F;
            select_next(cx, sweep, radius, hover, bank);
        }
        if touching_target(cx) {
            select_next(cx, sweep, radius, hover, bank);
        }
    }

    /// Floor first, then the ceiling, re-reading the aim between the two because a
    /// repick may have moved it.
    fn guard_floor_and_roof(
        cx: &mut AiCx<'_, '_>,
        sweep: &mut f32,
        radius: f32,
        hover: &mut f32,
        bank: f32,
    ) {
        let here = cx.mob.base().block_pos();
        let own_height = cx.mob.base().pos.y;
        let aimed = phantom_of(cx.mob).map_or(0.0, |fields| fields.move_target.y);
        if aimed < own_height {
            let below = BlockPos::new(here.x, here.y - 1, here.z);
            if !is_air(cx.mob.world.state(below)) {
                *hover = hover.max(1.0);
                select_next(cx, sweep, radius, *hover, bank);
            }
        }
        let aimed = phantom_of(cx.mob).map_or(0.0, |fields| fields.move_target.y);
        if aimed > own_height {
            let above = BlockPos::new(here.x, here.y + 1, here.z);
            if !is_air(cx.mob.world.state(above)) {
                *hover = hover.min(-1.0);
                select_next(cx, sweep, radius, *hover, bank);
            }
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        let _ = self;
        false
    }
}

#[cfg(test)]
#[path = "ph_tests.rs"]
mod ph_tests;
