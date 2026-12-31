//! `minecraft:slime` (M11b design D12, ES): sizes, hopping, squish, touch damage, splitting
//! and the slime spawn rule. In 26.3 the slime is an `AbstractCubeMob`, an `AgeableMob` that
//! never spawns as a baby (its saved `Age` keys are kept).
//!
//! **Size** ([`set_size`]): clamped to 1..=127 (synched `ID_SIZE`, NBT `Size` = size − 1);
//! the type's box and eye height scaled by the size, `max_health` size², `movement_speed`
//! `0.2 + 0.1 × size`, `attack_damage` size, an experience reward of size. A loaded slime
//! sets its size before the living keys, so saved attributes win. `finalizeSpawn` rolls the
//! spawn size from the level random `L`: `nextInt(3)`, raised by one when below 2 and
//! `nextFloat < 0.5 × special multiplier`; the size is `1 << scale` at full health.
//!
//! **Goals** (insertion order): float 1 (`JUMP`, `MOVE`; the navigation may float), random
//! direction 4 (`LOOK`), keep on jumping 5 (`JUMP`, `MOVE`), attack 2 (`LOOK`); targets:
//! players within 4 blocks of height 1 (random interval 10, must see), iron golems 3. Paper's
//! `Paper.canWander` gates them all, and its four slime pathfinder events go through
//! `entity.slime_pathfind`.
//!
//! **Hopping** ([`move_control_tick`], `CubeMobMoveControl`): the yaw turns toward the wanted
//! direction by up to 90°, head and body follow; on the ground the jump delay counts down and
//! at 0 is drawn again (`E.nextInt(20) + 10`, a third when aggressive), with a jump and the
//! jump sound (`0.4 × size`, a two-draw pitch × 1.4 tiny or 0.8); between jumps the mob stands
//! still. `jumpFromGround` sets the vertical motion to the jump power, nothing else.
//!
//! **Squish** ([`before_tick`], [`after_tick`]): `squish` eases toward `targetSquish`; landing
//! draws two `E` floats per particle (`width × 2 × 16` of them, client particles) and plays
//! the squish sound; leaving the ground targets 1; the target decays by 0.6 a tick.
//!
//! **Touch** ([`ai_step`]): a slime larger than 1 with its AI hurts each touching player within
//! melee range and sight by its attack damage (`mob_attack`), with the attack sound. Vanilla
//! runs this from the player's tick (`playerTouch`); Plank runs it in the slime's `aiStep`, a
//! known difference of order within the tick.
//!
//! **Split** ([`split_on_remove`]): a dying slime larger than 1 leaving the level makes
//! `2 + E.nextInt(3)` children of half its size; Paper's `SlimeSplitEvent`
//! (`entity.slime_split`) may cancel or change the count. Every child is created first (its
//! constructor draws), takes over the common conversion state, gets its size at full health
//! and a yaw of `E.nextFloat × 360`; then one `entity.transform` (`SPLIT`) may cancel all of
//! them, and each is added with `SLIME_SPLIT` (`entity.spawn` may refuse one).
//!
//! **Spawn rule** ([`check_spawn_rules`]): not in peaceful; spawners skip the checks; in
//! `#allows_surface_slime_spawns` biomes between y 50 and 70 (Paper's defaults),
//! `L.nextFloat <` the moon's surface chance and the light at most `L.nextInt(8)`; else a
//! slime chunk (`seed` mixed with the chunk and Spigot's salt 987234911, `nextInt(10) == 0`)
//! below y 40 with `L.nextInt(10) == 0` drawn first. Both end in the floor check.
//!
//! Known differences: the iron golem push damage, the head pitch limit of 0 and
//! the on-fire flag of split children are not modelled.

use plank_nbt::Compound;
use plank_types::{BlockPos, ChunkPos, Vec3};

use super::super::sounds::{MobSoundSet, sound_id};
use super::super::species::Species;
use super::super::{Mob, MobCtx, spawn};
use crate::entity::ai::control::{JumpControl, MoveControl, MoveOperation, rotlerp};
use crate::entity::ai::goal::combat::{mob_look_at, within_melee_range};
use crate::entity::ai::goal::target::{
    EntityClass, NearestAttackableTargetGoal, TargetSelector, nearest, players,
};
use crate::entity::ai::goal::{
    Flags, GoalKind, JUMP, LOOK, MOVE, adjusted_tick_delay, reduced_tick_delay,
};
use crate::entity::ai::targeting::{TargetingConditions, can_attack};
use crate::entity::ai::{AiCx, MobAi};
use crate::entity::data::{DataValue, SynchedData, index};
use crate::entity::players::PlayerPort;
use crate::entity::{Entity, EntityKind, EntityRef};
use crate::hooks::{
    Decision, EntityTransform, SlimeAction, SlimePathfind, SlimeSplit, SpawnReason, TargetReason,
    TransformReason,
};
use crate::living::damage::DamageSource;
use crate::loot::random::{LegacyRandom, RandomSource};
use crate::world::BlockWorld;
use crate::world::difficulty::DifficultyInstance;

/// `MAX_SIZE`.
pub const MAX_SIZE: i32 = 127;
/// Spigot's default `slime-seed`.
pub const SLIME_SEED: i64 = 987_234_911;
/// Paper's default surface slime heights (exclusive bounds).
const SURFACE_MIN_Y: i32 = 50;
/// See [`SURFACE_MIN_Y`].
const SURFACE_MAX_Y: i32 = 70;
/// Paper's default slime chunk maximum height (exclusive).
const SLIME_CHUNK_MAX_Y: i32 = 40;

/// `AbstractCubeMob`'s fields (with its move control's).
#[derive(Debug, Clone, PartialEq)]
pub struct SlimeData {
    /// The size (`ID_SIZE`; `Size` saves it minus one).
    pub size: i32,
    /// `wasOnGround`.
    pub was_on_ground: bool,
    /// Paper's `canWander` (`Paper.canWander`).
    pub can_wander: bool,
    /// `squish`.
    pub squish: f32,
    /// `oSquish`.
    pub o_squish: f32,
    /// `targetSquish`.
    pub target_squish: f32,
    /// `CubeMobMoveControl.yRot`: the wanted direction.
    pub move_yaw: f32,
    /// `CubeMobMoveControl.jumpDelay`.
    pub jump_delay: i32,
    /// `CubeMobMoveControl.isAggressive`.
    pub aggressive: bool,
}

impl Default for SlimeData {
    fn default() -> Self {
        Self {
            size: 1,
            was_on_ground: false,
            can_wander: true,
            squish: 0.0,
            o_squish: 0.0,
            target_squish: 0.0,
            move_yaw: 0.0,
            jump_delay: 0,
            aggressive: false,
        }
    }
}

impl SlimeData {
    /// `readAdditionalSaveData`'s cube part (the size's attributes are set by [`read_size`]).
    pub fn load(&mut self, nbt: &Compound) {
        self.size = (nbt.int("Size").unwrap_or(0).saturating_add(1)).clamp(1, MAX_SIZE);
        self.was_on_ground = nbt.boolean("wasOnGround").unwrap_or(false);
        self.can_wander = nbt.boolean("Paper.canWander").unwrap_or(true);
    }

    /// `addAdditionalSaveData`'s cube part.
    pub fn save(&self, out: &mut Compound) {
        out.insert("Size", self.size - 1);
        out.insert("wasOnGround", self.was_on_ground);
        out.insert("Paper.canWander", self.can_wander);
    }

    /// `isTiny`.
    pub const fn is_tiny(&self) -> bool {
        self.size <= 1
    }
}

/// Which `AbstractCubeMob` a species is (CU: the slime's code serves the magma cube and the
/// sulfur cube; the differences are decided by this).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CubeKind {
    /// `minecraft:slime`.
    Slime,
    /// `minecraft:magma_cube`.
    Magma,
    /// `minecraft:sulfur_cube`.
    Sulfur,
}

/// The cube kind of `species`, `None` for any other.
pub const fn cube_kind(species: &Species) -> Option<CubeKind> {
    match species {
        Species::Slime(_) => Some(CubeKind::Slime),
        Species::MagmaCube(_) => Some(CubeKind::Magma),
        Species::SulfurCube(_) => Some(CubeKind::Sulfur),
        _ => None,
    }
}

/// The cube fields of `species` (a slime, a magma cube or a sulfur cube).
pub const fn data(species: &Species) -> Option<&SlimeData> {
    species.cube()
}

const fn data_mut(species: &mut Species) -> Option<&mut SlimeData> {
    species.cube_mut()
}

/// The experience reward of a slime or a magma cube (`xpReward`, its size); `None` for other
/// species (the sulfur cube draws its own, see its kind file).
pub fn xp_reward(species: &Species) -> Option<i32> {
    match species {
        Species::Slime(data) => Some(data.size),
        Species::MagmaCube(data) => Some(data.cube.size),
        _ => None,
    }
}

/// `getBaseExperienceReward`: `Mob`'s, of the size.
pub fn experience_reward(cx: &mut MobCtx<'_>) -> i32 {
    let size = xp_reward(&cx.mob().species).unwrap_or(0);
    super::super::drops::mob_experience_reward(cx, size)
}

/// The type's dimensions scaled by the size (`EntityDimensions.scale`).
#[allow(clippy::cast_precision_loss, reason = "a size of at most 127")]
pub fn scaled(slime: &SlimeData, (width, height, eye): (f32, f32, f32)) -> (f32, f32, f32) {
    let size = slime.size as f32;
    (width * size, height * size, eye * size)
}

/// `CubeMobMoveControl`'s constructor: its yaw from the mob's (`180 × yRot / π`).
pub fn init_move_control(slime: &mut SlimeData, yaw: f32) {
    slime.move_yaw = 180.0 * yaw / std::f32::consts::PI;
}

/// Writes the synched size (1, the definition's value, left unset).
pub fn sync_data(type_id: i32, slime: &SlimeData, data: &mut SynchedData) {
    if let Some(slot) = index(type_id, "ID_SIZE") {
        if slime.size == 1 {
            data.reset(slot);
        } else {
            data.set(slot, DataValue::Int(slime.size));
        }
    }
}

/// `setSize(size, updateHealth)` on the record: the size and the attributes it drives (the
/// caller refreshes the box: [`set_size_entity`]).
pub fn set_size(mob: &mut Mob, size: i32, update_health: bool) {
    let raw = size;
    let size = size.clamp(1, MAX_SIZE);
    let kind = cube_kind(&mob.species);
    if let Some(data) = data_mut(&mut mob.species) {
        data.size = size;
    }
    let attributes = &mut mob.living.attributes;
    // `setCubeMobHealth`: the sulfur cube has 4 health a size, the others the size squared.
    let health = if kind == Some(CubeKind::Sulfur) {
        4 * size
    } else {
        size * size
    };
    attributes.set_base("minecraft:max_health", f64::from(health));
    #[allow(clippy::cast_precision_loss, reason = "a size of at most 127")]
    let speed = 0.2_f32 + 0.1_f32 * size as f32;
    attributes.set_base("minecraft:movement_speed", f64::from(speed));
    // The slime and the magma cube set their attack damage; the magma cube also its armor
    // (from the requested size, unclamped); the sulfur cube has neither attribute.
    if kind != Some(CubeKind::Sulfur) {
        attributes.set_base("minecraft:attack_damage", f64::from(size));
    }
    if kind == Some(CubeKind::Magma) {
        attributes.set_base("minecraft:armor", f64::from(raw.saturating_mul(3)));
    }
    if kind == Some(CubeKind::Sulfur) && update_health && size == 1 {
        super::sulfur_cube::become_baby(mob);
    }
    if update_health {
        mob.living.health = mob.living.max_health();
    }
}

/// [`set_size`] on a whole entity: also its box and synched size (`refreshDimensions`, the
/// position kept).
pub fn set_size_entity(entity: &mut Entity, size: i32, update_health: bool) {
    let type_id = entity.base.type_id;
    let EntityKind::Mob(mob) = &mut entity.kind else {
        return;
    };
    set_size(mob, size, update_health);
    let (width, height, _) =
        super::super::scaled_dimensions(type_id, &mob.species, false, super::super::scale_of(mob));
    entity.base.width = width;
    entity.base.height = height;
    spawn::sync_data(entity);
}

/// The cube size of `entity`; `None` for another entity.
pub(crate) fn size_in(entity: &Entity) -> Option<i32> {
    match &entity.kind {
        EntityKind::Mob(mob) => data(&mob.species).map(|cube| cube.size),
        _ => None,
    }
}

/// `readAdditionalSaveData`'s first step: `setSize(Size + 1, false)` before the living keys.
pub fn read_size(mob: &mut Mob, stored: &Compound) {
    if cube_kind(&mob.species).is_some() {
        let size = stored.int("Size").unwrap_or(0).saturating_add(1);
        set_size(mob, size, false);
    }
}

/// `setSpawnSize`: the spawn size from the level random (see the module documentation).
pub fn set_spawn_size(
    random: &mut dyn RandomSource,
    mob: &mut Mob,
    difficulty: DifficultyInstance,
) {
    let mut scale = random.next_int_bounded(3);
    if scale < 2 && random.next_float() < 0.5 * difficulty.special_multiplier() {
        scale += 1;
    }
    set_size(mob, 1 << scale, true);
}

// =============================================================================================
// Spawn rule
// =============================================================================================

/// `WorldgenRandom.seedSlimeChunk(x, z, seed, salt).nextInt(10) == 0` with Spigot's salt.
pub fn is_slime_chunk(seed: i64, chunk: ChunkPos) -> bool {
    let (x, z) = (chunk.x, chunk.z);
    let mixed = seed
        .wrapping_add(i64::from(x.wrapping_mul(x).wrapping_mul(4_987_142)))
        .wrapping_add(i64::from(x.wrapping_mul(5_947_611)))
        .wrapping_add(i64::from(z.wrapping_mul(z)).wrapping_mul(4_392_871))
        .wrapping_add(i64::from(z.wrapping_mul(389_711)))
        ^ SLIME_SEED;
    LegacyRandom::new(mixed).next_int_bounded(10) == 0
}

/// `gameplay/surface_slime_spawn_chance` from the overworld's moon timeline (0.5 at a full
/// moon down to 0 at a new moon); 0 elsewhere.
pub fn surface_spawn_chance(world: &dyn BlockWorld) -> f32 {
    const CHANCES: [f32; 8] = [0.5, 0.375, 0.25, 0.125, 0.0, 0.125, 0.25, 0.375];
    let environment = world.context_ref().environment;
    if environment.dimension != "minecraft:overworld" {
        return 0.0;
    }
    let phase = environment.day_time.div_euclid(24_000).rem_euclid(8);
    CHANCES[usize::try_from(phase).unwrap_or(0)]
}

/// `Slime.checkSlimeSpawnRules` with Paper's default heights (see the module documentation).
pub fn check_spawn_rules(
    world: &dyn BlockWorld,
    type_id: i32,
    reason: SpawnReason,
    pos: BlockPos,
    l: &mut dyn RandomSource,
) -> bool {
    if world.context_ref().environment.difficulty == 0 {
        return false;
    }
    if matches!(reason, SpawnReason::Spawner | SpawnReason::TrialSpawner) {
        return true;
    }
    let biome = crate::environment::biome_zoom::biome_at(world, pos);
    let surface = plank_data::tags::registry_tag(
        "minecraft:worldgen/biome",
        "minecraft:allows_surface_slime_spawns",
    )
    .is_some_and(|tag| tag.contains(biome));
    if surface && pos.y > SURFACE_MIN_Y && pos.y < SURFACE_MAX_Y {
        let chance = surface_spawn_chance(world);
        if l.next_float() < chance
            && crate::world::light::max_local_raw_brightness(world, pos) <= l.next_int_bounded(8)
        {
            return floor_ok(world, type_id, pos);
        }
    }
    let seed = world.context_ref().loot_sequences.world_seed();
    let slime_chunk = is_slime_chunk(seed, ChunkPos::new(pos.x >> 4, pos.z >> 4));
    if l.next_int_bounded(10) == 0 && slime_chunk && pos.y < SLIME_CHUNK_MAX_Y {
        return floor_ok(world, type_id, pos);
    }
    false
}

/// `checkMobSpawnRules` for a non-spawner reason: a valid spawn floor below.
fn floor_ok(world: &dyn BlockWorld, type_id: i32, pos: BlockPos) -> bool {
    let below = world.state(BlockPos::new(pos.x, pos.y - 1, pos.z));
    super::zombie::valid_spawn_floor(below, type_id)
}

// =============================================================================================
// Goals and the move control
// =============================================================================================

/// `registerGoals` of the slime (see the module documentation).
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    let _ = type_id;
    register_base_goals(ai);
    register_attack_goals(ai);
}

/// `AbstractCubeMob.registerGoals`' own three goals (before `addBehaviourGoals`).
pub fn register_base_goals(ai: &mut MobAi) {
    // `CubeMobFloatGoal`'s constructor.
    crate::entity::ai::Navigator::set_can_float(&mut ai.navigation, true);
    let wander = CubeGoal::RandomDirection {
        chosen_degrees: 0.0,
        next_randomize_time: 0,
    };
    for (priority, goal) in [
        (1, CubeGoal::Float),
        (4, wander),
        (5, CubeGoal::KeepOnJumping),
    ] {
        ai.goals.add(priority, GoalKind::Cube(goal));
    }
}

/// The slime's and the magma cube's `addBehaviourGoals` and `addTargetingGoals`.
pub fn register_attack_goals(ai: &mut MobAi) {
    ai.goals.add(
        2,
        GoalKind::Cube(CubeGoal::Attack {
            grow_tired_timer: 0,
        }),
    );
    ai.targets.add(
        1,
        GoalKind::Cube(CubeGoal::PlayerTarget(NearestAttackableTargetGoal::new(
            EntityClass::Player,
            10,
            true,
            false,
            TargetSelector::None,
        ))),
    );
    ai.targets.add(
        3,
        GoalKind::NearestAttackableTarget(NearestAttackableTargetGoal::simple(
            EntityClass::IronGolem,
            true,
        )),
    );
}

/// `AbstractCubeMob`'s goals (and the slime's player target).
#[derive(Debug, Clone, PartialEq)]
pub enum CubeGoal {
    /// `CubeMobFloatGoal`.
    Float,
    /// `CubeMobAttackGoal`.
    Attack {
        /// `growTiredTimer`.
        grow_tired_timer: i32,
    },
    /// `CubeMobRandomDirectionGoal`.
    RandomDirection {
        /// `chosenDegrees`.
        chosen_degrees: f32,
        /// `nextRandomizeTime`.
        next_randomize_time: i32,
    },
    /// `CubeMobKeepOnJumpingGoal`.
    KeepOnJumping,
    /// The slime's `NearestAttackableTargetGoal` of players within 4 blocks of height.
    PlayerTarget(NearestAttackableTargetGoal),
    /// The sulfur cube's `SulfurCubeTemptGoal` (a `TemptGoal.ForNonPathfinders`).
    Tempt(super::sulfur_cube::TemptState),
    /// The sulfur cube's `SulfurCubeSearchForItemsGoal`.
    SearchItems {
        /// `targetItem`.
        target: Option<EntityRef>,
    },
}

impl CubeGoal {
    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        match self {
            Self::Float | Self::KeepOnJumping => JUMP | MOVE,
            Self::Attack { .. }
            | Self::RandomDirection { .. }
            | Self::Tempt(_)
            | Self::SearchItems { .. } => LOOK,
            Self::PlayerTarget(goal) => goal.flags(),
        }
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        match self {
            Self::Float => "CubeMobFloatGoal",
            Self::Attack { .. } => "CubeMobAttackGoal",
            Self::RandomDirection { .. } => "CubeMobRandomDirectionGoal",
            Self::KeepOnJumping => "CubeMobKeepOnJumpingGoal",
            Self::Tempt(_) => "SulfurCubeTemptGoal",
            Self::SearchItems { .. } => "SulfurCubeSearchForItemsGoal",
            Self::PlayerTarget(goal) => goal.java_name(),
        }
    }

    /// `canUse`.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::Float => {
                in_liquid(cx.mob) && can_wander(cx.mob) && ask(cx.mob, SlimeAction::Swim)
            }
            Self::Attack { .. } => attack_target_ok(cx.mob).is_some_and(|target| {
                can_wander(cx.mob) && ask(cx.mob, SlimeAction::Target(target))
            }),
            Self::RandomDirection { .. } => {
                let base = cx.mob.base();
                let on_ground = base.on_ground;
                cx.mob.target().is_none()
                    && can_wander(cx.mob)
                    && (on_ground || in_liquid(cx.mob) || levitating(cx.mob))
            }
            Self::KeepOnJumping => {
                !is_passenger(cx.mob) && can_wander(cx.mob) && ask(cx.mob, SlimeAction::Wander)
            }
            Self::PlayerTarget(goal) => player_target_can_use(goal, cx),
            Self::Tempt(state) => super::sulfur_cube::tempt_can_use(state, cx),
            Self::SearchItems { target } => super::sulfur_cube::search_can_use(target, cx),
        }
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::Attack { grow_tired_timer } => {
                let Some(target) = attack_target_ok(cx.mob) else {
                    return false;
                };
                *grow_tired_timer -= 1;
                *grow_tired_timer > 0
                    && can_wander(cx.mob)
                    && ask(cx.mob, SlimeAction::Target(target))
            }
            Self::PlayerTarget(goal) => goal.can_continue(cx),
            Self::Tempt(state) => super::sulfur_cube::tempt_can_continue(state, cx),
            _ => self.can_use(cx),
        }
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::Attack { grow_tired_timer } => *grow_tired_timer = reduced_tick_delay(300),
            Self::PlayerTarget(goal) => goal.start(cx),
            Self::Tempt(state) => super::sulfur_cube::tempt_start(state, cx),
            _ => {}
        }
    }

    /// `stop` (Paper: the attack goal forgets the target).
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::Attack { grow_tired_timer } => {
                *grow_tired_timer = 0;
                cx.mob.set_target(None, TargetReason::Unknown);
            }
            Self::PlayerTarget(goal) => goal.stop(cx),
            Self::Tempt(state) => super::sulfur_cube::tempt_stop(state, cx),
            _ => {}
        }
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::Float => {
                if cx.mob.e().next_float() < 0.8 {
                    cx.jump.jump();
                }
                set_wanted_movement(cx.moves, 1.2);
            }
            Self::Attack { .. } => {
                if let Some(target) = cx.mob.target() {
                    mob_look_at(cx.mob, target, 10.0, 10.0);
                }
                let yaw = cx.mob.base().yaw;
                let aggressive = can_deal_damage(cx.mob);
                set_direction(cx.mob, yaw, aggressive);
            }
            Self::RandomDirection {
                chosen_degrees,
                next_randomize_time,
            } => {
                *next_randomize_time -= 1;
                if *next_randomize_time <= 0 {
                    let delay = 40 + cx.mob.e().next_int(60);
                    *next_randomize_time = adjusted_tick_delay(false, delay);
                    #[allow(clippy::cast_precision_loss, reason = "below 360")]
                    let degrees = cx.mob.e().next_int(360) as f32;
                    *chosen_degrees = degrees;
                    if !can_wander(cx.mob) {
                        return;
                    }
                    match ask_value(cx.mob, SlimeAction::ChangeDirection(degrees)) {
                        Decision::Cancel => return,
                        Decision::Modify(yaw) => *chosen_degrees = yaw,
                        Decision::Allow => {}
                    }
                }
                set_direction(cx.mob, *chosen_degrees, false);
            }
            Self::KeepOnJumping => set_wanted_movement(cx.moves, 1.0),
            Self::PlayerTarget(goal) => goal.tick(cx),
            Self::Tempt(state) => super::sulfur_cube::tempt_tick(state, cx),
            Self::SearchItems { target } => super::sulfur_cube::search_tick(*target, cx),
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        matches!(self, Self::Float | Self::Attack { .. })
    }
}

/// `CubeMobMoveControl.setDirection(yaw, aggressive)` for the sulfur cube's goals.
pub fn cube_set_direction(cx: &mut MobCtx<'_>, yaw: f32, aggressive: bool) {
    set_direction(cx, yaw, aggressive);
}

/// `CubeMobMoveControl.setWantedMovement(speed)` for the sulfur cube's goals.
pub fn cube_set_wanted_movement(moves: &mut MoveControl, speed: f64) {
    set_wanted_movement(moves, speed);
}

/// The slime's player target's `canUse`: `E.nextInt(5) != 0` fails, else the nearest player
/// within 4 blocks of height passing the combat conditions (from the eyes).
fn player_target_can_use(goal: &mut NearestAttackableTargetGoal, cx: &mut AiCx<'_, '_>) -> bool {
    if goal.random_interval > 0 && cx.mob.e().next_int(goal.random_interval) != 0 {
        return false;
    }
    let follow = cx.mob.attribute("minecraft:follow_range");
    let conditions = TargetingConditions::combat().range(follow);
    let pos = cx.mob.base().pos;
    let from = Vec3::new(pos.x, cx.mob.eye_pos().y, pos.z);
    let candidates: Vec<_> = players(cx.mob)
        .into_iter()
        .filter(|facts| (facts.pos.y - pos.y).abs() <= 4.0)
        .collect();
    goal.target = nearest(cx, &candidates, &conditions, from).map(|facts| facts.entity);
    goal.target.is_some()
}

/// The attack goal's target checks (Paper: alive, attackable): the target.
fn attack_target_ok(cx: &MobCtx<'_>) -> Option<EntityRef> {
    let target = cx.target()?;
    let facts = cx.living(target)?;
    (facts.alive && can_attack(cx, &facts)).then_some(target)
}

fn can_wander(cx: &MobCtx<'_>) -> bool {
    data(&cx.mob().species).is_none_or(|data| data.can_wander)
}

fn is_passenger(cx: &MobCtx<'_>) -> bool {
    cx.entity()
        .and_then(crate::entity::mount::vehicle)
        .is_some()
}

/// `isInLiquid`: in water or lava.
fn in_liquid(cx: &MobCtx<'_>) -> bool {
    let base = cx.base();
    base.physics.in_water
        || crate::fluids::state::fluid_state(cx.world.state(base.block_pos())).is_lava()
}

fn levitating(cx: &MobCtx<'_>) -> bool {
    let living = &cx.mob().living;
    !living.effects.is_empty()
        && plank_data::effects::mob_effect_id("minecraft:levitation")
            .is_some_and(|id| living.effects.has(u32::from(id)))
}

/// Paper's slime pathfinder event: whether the goal goes ahead.
fn ask(cx: &MobCtx<'_>, action: SlimeAction) -> bool {
    !matches!(ask_value(cx, action), Decision::Cancel)
}

fn ask_value(cx: &MobCtx<'_>, action: SlimeAction) -> Decision<f32> {
    let hooks = cx.hooks();
    let scope = cx.world.context_ref().hook_scope();
    let event = SlimePathfind {
        entity: cx.id,
        action,
    };
    hooks.ask(|hooks| hooks.slime_pathfind(scope, &event))
}

/// `canDealDamage`: not tiny, with its AI.
pub fn can_deal_damage(cx: &MobCtx<'_>) -> bool {
    let mob = cx.mob();
    match cube_kind(&mob.species) {
        // `MagmaCube.canDealDamage`: `isEffectiveAi`, whatever the size.
        Some(CubeKind::Magma) => !mob.mob.no_ai,
        // `SulfurCube.canDealDamage`: never.
        Some(CubeKind::Sulfur) | None => false,
        Some(CubeKind::Slime) => !mob.mob.no_ai && data(&mob.species).is_some_and(|d| !d.is_tiny()),
    }
}

/// `CubeMobMoveControl.setDirection(yRot, isAggressive)`.
fn set_direction(cx: &mut MobCtx<'_>, yaw: f32, aggressive: bool) {
    if let Some(data) = data_mut(&mut cx.mob_mut().species) {
        data.move_yaw = yaw;
        data.aggressive = aggressive;
    }
}

/// `CubeMobMoveControl.setWantedMovement(speed)`.
fn set_wanted_movement(moves: &mut MoveControl, speed: f64) {
    moves.speed_modifier = speed;
    moves.operation = MoveOperation::MoveTo;
}

/// `CubeMobMoveControl.tick` (see the module documentation).
pub fn move_control_tick(cx: &mut MobCtx<'_>, moves: &mut MoveControl, jump: &mut JumpControl) {
    let Some(slime) = data(&cx.mob().species).cloned() else {
        return;
    };
    let yaw = rotlerp(cx.base().yaw, slime.move_yaw, 90.0);
    cx.base_mut().yaw = yaw;
    {
        let body = &mut cx.mob_mut().mob.body;
        body.head_yaw = yaw;
        body.body_yaw = yaw;
    }
    if moves.operation != MoveOperation::MoveTo {
        cx.mob_mut().mob.body.zza = 0.0;
        return;
    }
    moves.operation = MoveOperation::Wait;
    #[allow(clippy::cast_possible_truncation, reason = "vanilla's (float) cast")]
    let speed = (moves.speed_modifier * cx.attribute("minecraft:movement_speed")) as f32;
    if !cx.base().on_ground {
        set_speed(cx, speed);
        return;
    }
    set_speed(cx, speed);
    let delay = slime.jump_delay;
    if let Some(data) = data_mut(&mut cx.mob_mut().species) {
        data.jump_delay = delay - 1;
    }
    if delay <= 0 {
        let mut next = cx.e().next_int(20) + 10;
        if cube_kind(&cx.mob().species) == Some(CubeKind::Magma) {
            // `MagmaCube.getJumpDelay`: four times the base.
            next *= 4;
        }
        if slime.aggressive {
            next /= 3;
        }
        if let Some(data) = data_mut(&mut cx.mob_mut().species) {
            data.jump_delay = next;
        }
        jump.jump();
        // `doPlayJumpSound`: the size is above 0.
        let pitch = sound_pitch(cx, slime.is_tiny());
        let name = match cube_kind(&cx.mob().species) {
            Some(CubeKind::Magma) => "minecraft:entity.magma_cube.jump",
            Some(CubeKind::Sulfur) if slime.is_tiny() => "minecraft:entity.small_sulfur_cube.jump",
            Some(CubeKind::Sulfur) => "minecraft:entity.sulfur_cube.jump",
            _ if slime.is_tiny() => "minecraft:entity.slime.jump_small",
            _ => "minecraft:entity.slime.jump",
        };
        if let Some(sound) = sound_id(name) {
            cx.sound(sound, sound_volume(&slime), pitch);
        }
    } else {
        let body = &mut cx.mob_mut().mob.body;
        body.xxa = 0.0;
        body.zza = 0.0;
        body.speed = 0.0;
    }
}

/// `Mob.setSpeed`: the speed and `zza`.
fn set_speed(cx: &mut MobCtx<'_>, speed: f32) {
    let body = &mut cx.mob_mut().mob.body;
    body.speed = speed;
    body.zza = speed;
}

/// `getSoundVolume`: `0.4 × size`.
#[allow(clippy::cast_precision_loss, reason = "a size of at most 127")]
fn sound_volume(slime: &SlimeData) -> f32 {
    0.4 * slime.size as f32
}

/// `getSoundPitch`: two `E` floats, × 1.4 for a tiny slime, else × 0.8.
fn sound_pitch(cx: &mut MobCtx<'_>, tiny: bool) -> f32 {
    let e = cx.e();
    let spread = (e.next_float() - e.next_float()) * 0.2 + 1.0;
    spread * if tiny { 1.4 } else { 0.8 }
}

/// `AbstractCubeMob.jumpFromGround` of the stored mob `id` when it is a slime: the vertical
/// motion becomes the jump power (no minimum, no sprint), with a motion sync. Whether it was
/// a slime.
pub fn jump_from_ground(world: &mut dyn BlockWorld, id: i32) -> bool {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return false;
    };
    let EntityKind::Mob(mob) = &entity.kind else {
        return false;
    };
    let Some(kind) = cube_kind(&mob.species) else {
        return false;
    };
    let base = &entity.base;
    let factor =
        crate::living::travel::block_jump_factor(world.as_dyn(), base.pos, &base.bounding_box());
    let living = &mob.living;
    let boost = if living.effects.is_empty() {
        None
    } else {
        plank_data::effects::mob_effect_id("minecraft:jump_boost")
            .and_then(|effect| living.effects.amplifier(u32::from(effect)))
    };
    let mut power = crate::living::travel::jump_power(
        living.attributes.value("minecraft:jump_strength"),
        factor,
        boost,
    );
    if kind == CubeKind::Magma {
        // `MagmaCube.jumpFromGround`: a tenth of the size on top.
        #[allow(clippy::cast_precision_loss, reason = "a size of at most 127")]
        let extra = data(&mob.species).map_or(0.0, |d| d.size as f32 * 0.1);
        power += extra;
    }
    if let Some(entity) = world.context().entities.get_mut(id) {
        let motion = entity.base.motion;
        entity.base.motion = Vec3::new(motion.x, f64::from(power), motion.z);
        entity.base.needs_sync = true;
    }
    true
}

// =============================================================================================
// Tick, touch, sounds
// =============================================================================================

/// `AbstractCubeMob.tick` before the living tick: `oSquish`, then `squish` halfway to the
/// target.
pub fn before_tick(world: &mut dyn BlockWorld, id: i32) {
    if let Some(EntityKind::Mob(mob)) = world.context().entities.get_mut(id).map(|e| &mut e.kind)
        && let Some(data) = data_mut(&mut mob.species)
    {
        data.o_squish = data.squish;
        data.squish += (data.target_squish - data.squish) * 0.5;
    }
}

/// `AbstractCubeMob.tick` after the living tick: the landing's particle draws and squish
/// sound, the take-off, `wasOnGround`, the decay (see the module documentation).
pub fn after_tick(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, id: i32) {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return;
    };
    let EntityKind::Mob(mob) = &entity.kind else {
        return;
    };
    let Some(slime) = data(&mob.species).cloned() else {
        return;
    };
    let on_ground = entity.base.on_ground;
    let width = entity.base.width;
    let mut cx = MobCtx { world, players, id };
    let mut target = slime.target_squish;
    if on_ground && !slime.was_on_ground {
        let size = width * 2.0;
        let mut i = 0_i32;
        #[allow(clippy::cast_precision_loss, reason = "a small particle count")]
        while (i as f32) < size * 16.0 {
            // The particle's direction and distance (client particles; the draws stay).
            let e = cx.e();
            let _ = (e.next_float(), e.next_float());
            i += 1;
        }
        let e = cx.e();
        let pitch = ((e.next_float() - e.next_float()) * 0.2 + 1.0) / 0.8;
        let name = squish_sound(cx.mob(), &slime);
        if let Some(sound) = sound_id(name) {
            cx.sound(sound, sound_volume(&slime), pitch);
        }
        target = -0.5;
    } else if !on_ground && slime.was_on_ground {
        target = 1.0;
    }
    // `decreaseSquish`: the magma cube decays by 0.9, the others by 0.6.
    let decay = if matches!(cube_kind(&cx.mob().species), Some(CubeKind::Magma)) {
        0.9
    } else {
        0.6
    };
    if let Some(data) = data_mut(&mut cx.mob_mut().species) {
        data.target_squish = target * decay;
        data.was_on_ground = on_ground;
    }
}

/// `getSquishSound` of the cube `mob` with the fields `slime`.
fn squish_sound(mob: &Mob, slime: &SlimeData) -> &'static str {
    match cube_kind(&mob.species) {
        Some(CubeKind::Magma) if slime.is_tiny() => "minecraft:entity.magma_cube.squish_small",
        Some(CubeKind::Magma) => "minecraft:entity.magma_cube.squish",
        Some(CubeKind::Sulfur) if slime.is_tiny() => "minecraft:entity.small_sulfur_cube.squish",
        Some(CubeKind::Sulfur)
            if !mob
                .mob
                .equipment
                .get(plank_items::components::equippable::EquipmentSlot::Body)
                .is_empty() =>
        {
            "minecraft:entity.sulfur_cube.bounce"
        }
        Some(CubeKind::Sulfur) => "minecraft:entity.sulfur_cube.squish",
        _ if slime.is_tiny() => "minecraft:entity.slime.squish_small",
        _ => "minecraft:entity.slime.squish",
    }
}

/// The slime's part of `aiStep`: the touch damage to players (see the module documentation).
pub fn ai_step(cx: &mut MobCtx<'_>) {
    if !can_deal_damage(cx) || !cx.is_alive() {
        return;
    }
    let own = cx.base().bounding_box();
    let touching: Vec<i32> = cx
        .world
        .players()
        .iter()
        .filter(|player| player.alive && !player.spectator)
        .filter(|player| {
            let b = player.bounding_box;
            let area = [
                b[0] - 1.0,
                b[1] - 0.5,
                b[2] - 1.0,
                b[3] + 1.0,
                b[4] + 0.5,
                b[5] + 1.0,
            ];
            own[0] < area[3]
                && own[3] > area[0]
                && own[1] < area[4]
                && own[4] > area[1]
                && own[2] < area[5]
                && own[5] > area[2]
        })
        .map(|player| player.entity_id)
        .collect();
    for player in touching {
        deal_damage(cx, EntityRef::Player(player));
    }
}

/// `dealDamage(target)`: alive, within melee range and in sight, the attack damage as
/// `mob_attack`; a hurt plays the attack sound.
fn deal_damage(cx: &mut MobCtx<'_>, target: EntityRef) {
    if !cx.is_alive() || !within_melee_range(cx, target) {
        return;
    }
    let Some(facts) = cx.living(target) else {
        return;
    };
    let pos = cx.base().pos;
    let from = Vec3::new(pos.x, cx.eye_pos().y, pos.z);
    let to = Vec3::new(facts.pos.x, facts.eye_pos.y, facts.pos.z);
    if !crate::entity::ai::sensing::line_of_sight(cx.world.as_dyn(), from, to) {
        return;
    }
    let me = EntityRef::Stored(cx.id);
    let mut source = DamageSource::of("minecraft:mob_attack");
    source.direct = Some(me);
    source.causing = Some(me);
    #[allow(
        clippy::cast_possible_truncation,
        reason = "vanilla's (float) attribute"
    )]
    let mut amount = cx.attribute("minecraft:attack_damage") as f32;
    if matches!(cube_kind(&cx.mob().species), Some(CubeKind::Magma)) {
        // `MagmaCube.getAttackDamage`: the attribute and 2 more.
        amount += 2.0;
    }
    if cx.hurt(target, &source, amount).hurt {
        let e = cx.e();
        let pitch = (e.next_float() - e.next_float()) * 0.2 + 1.0;
        if let Some(sound) = sound_id("minecraft:entity.slime.attack") {
            cx.sound(sound, 1.0, pitch);
        }
        // `AbstractCubeMob.dealDamage`: the victim's post-attack effects (Thorns).
        crate::entity::mob::attack::post_attack(
            cx,
            target,
            &plank_items::ItemStack::EMPTY,
            &source,
        );
    }
}

/// The slime's hurt and death sounds by size (no ambient sound).
pub fn sounds(mob: &Mob, _type_id: i32) -> MobSoundSet {
    let tiny = data(&mob.species).is_none_or(SlimeData::is_tiny);
    let (hurt, death) = if tiny {
        (
            "minecraft:entity.slime.hurt_small",
            "minecraft:entity.slime.death_small",
        )
    } else {
        (
            "minecraft:entity.slime.hurt",
            "minecraft:entity.slime.death",
        )
    };
    MobSoundSet {
        ambient: None,
        hurt: sound_id(hurt),
        death: sound_id(death),
        step: None,
    }
}

// =============================================================================================
// Split
// =============================================================================================

/// `AbstractCubeMob.remove` for a dying slime larger than 1 (see the module documentation).
pub fn split_on_remove(world: &mut dyn BlockWorld, id: i32) {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return;
    };
    let EntityKind::Mob(mob) = &entity.kind else {
        return;
    };
    let Some(slime) = data(&mob.species) else {
        return;
    };
    let kind = cube_kind(&mob.species);
    let size = slime.size;
    if size <= 1 || !mob.living.is_dead_or_dying() || entity.base.removal.is_some() {
        return;
    }
    let primed = matches!(&mob.species, Species::SulfurCube(sulfur) if sulfur.fuse >= 0);
    let type_id = entity.base.type_id;
    let parent = entity.base.clone();
    // The split's `ConversionParams` team, captured once for every child.
    let parent_team = super::super::convert::captured_team(world, parent.uuid);
    let parent_mob = (**mob).clone();
    let offset = parent.width / 2.0;
    let half = size / 2;
    // `getSplitCount`: a sulfur cube splits in two, and not while primed.
    let mut count = if kind == Some(CubeKind::Sulfur) {
        if primed { 0 } else { 2 }
    } else {
        2 + world.context().entity_random.next_int(3)
    };
    let decision = {
        let context = world.context_ref();
        context
            .hooks
            .ask(|hooks| hooks.slime_split(context.hook_scope(), &SlimeSplit { entity: id, count }))
    };
    match decision {
        Decision::Cancel => return,
        Decision::Modify(changed) if changed <= 0 => return,
        Decision::Modify(changed) => count = changed,
        Decision::Allow => {}
    }
    let mut children = Vec::new();
    for i in 0..count {
        #[allow(clippy::cast_precision_loss, reason = "a small index")]
        let (xd, zd) = (
            ((i % 2) as f32 - 0.5) * offset,
            ((i / 2) as f32 - 0.5) * offset,
        );
        let mut child = spawn::create(world, type_id, parent.pos);
        convert_common(&parent, &parent_mob, &mut child);
        set_size_entity(&mut child, half, true);
        if kind == Some(CubeKind::Sulfur) {
            // `SulfurCube.setUpSplitCube`: the children are babies.
            super::sulfur_cube::set_baby_entity(&mut child);
        }
        let yaw = world.context().entity_random.next_float() * 360.0;
        let pos = Vec3::new(
            parent.pos.x + f64::from(xd),
            parent.pos.y + 0.5,
            parent.pos.z + f64::from(zd),
        );
        let base = &mut child.base;
        base.pos = pos;
        base.old_pos = pos;
        base.yaw = yaw;
        base.old_yaw = yaw;
        base.pitch = 0.0;
        base.old_pitch = 0.0;
        children.push(child);
    }
    let to_type = crate::entity::types::type_name(type_id).unwrap_or("minecraft:slime");
    if count <= 0 {
        return;
    }
    let decision = {
        let context = world.context_ref();
        context.hooks.ask(|hooks| {
            hooks.entity_transform(
                context.hook_scope(),
                &EntityTransform {
                    from: id,
                    to_type,
                    reason: TransformReason::Split,
                },
            )
        })
    };
    if matches!(decision, Decision::Cancel) {
        return;
    }
    detach_rider_and_drop_lead(world, id, &parent);
    add_split_children(world, parent.uuid, parent_team.as_deref(), children);
}

/// `SPLIT_ON_DEATH.convert`'s rider and leash: the first rider is detached while the
/// parent is still in the level, and the lead drops.
fn detach_rider_and_drop_lead(
    world: &mut dyn BlockWorld,
    id: i32,
    parent: &crate::entity::EntityBase,
) {
    if let Some(rider) = parent.passenger_ids.first().copied() {
        if world.context_ref().entities.get(rider).is_some() {
            crate::entity::mount::dismount(world, rider);
        } else {
            crate::entity::mount::detach_player_rider(world, id, rider);
        }
    }
    crate::entity::mob::leash::drop_leash(
        world,
        id,
        true,
        crate::hooks::UnleashReason::LeashedGone,
    );
}

/// Adds the split children and moves the parent's team to each added child
/// (`convertCommon` on every `SPLIT_ON_DEATH` conversion).
fn add_split_children(
    world: &mut dyn BlockWorld,
    parent_uuid: u128,
    team: Option<&str>,
    children: Vec<Entity>,
) {
    let mut added = Vec::new();
    for child in children {
        if let Some(id) = spawn::add_mob(world, child, SpawnReason::SlimeSplit) {
            added.push(id);
        }
    }
    if let Some(team) = team {
        for child in added {
            if let Some(uuid) = world
                .context_ref()
                .entities
                .get(child)
                .map(|entity| entity.base.uuid)
            {
                super::super::convert::transfer_team(world, parent_uuid, uuid, team);
            }
        }
    }
}

/// `ConversionType.convertCommon` from the parent onto a split child (no team, no brain).
fn convert_common(parent: &crate::entity::EntityBase, from: &Mob, child: &mut Entity) {
    let EntityKind::Mob(to) = &mut child.kind else {
        return;
    };
    to.living.absorption = from.living.absorption;
    to.living.effects = from.living.effects.clone();
    if let (Some(old), Some(new)) = (from.mob.ageable, to.mob.ageable.as_mut()) {
        new.age = old.age;
        new.forced_age = old.forced_age;
    }
    to.mob.left_handed = from.mob.left_handed;
    to.mob.no_ai = from.mob.no_ai;
    // Paper's `SPLIT_ON_DEATH` addition: the child's awareness follows the parent's.
    to.mob.aware = from.mob.aware;
    to.mob.persistence_required |= from.mob.persistence_required;
    let base = &mut child.base;
    base.custom_name.clone_from(&parent.custom_name);
    base.custom_name_visible = parent.custom_name_visible;
    base.custom_data.clone_from(&parent.custom_data);
    base.invulnerable = parent.invulnerable;
    base.invulnerable_time = parent.invulnerable_time;
    base.no_gravity = parent.no_gravity;
    base.portal_cooldown = parent.portal_cooldown;
    base.silent = parent.silent;
    for tag in &parent.tags {
        if !base.tags.contains(tag) {
            base.tags.push(tag.clone());
        }
    }
    crate::entity::data::sync_loaded_name(base);
    let type_id = base.type_id;
    for (name, value) in [
        ("DATA_SILENT", base.silent),
        ("DATA_NO_GRAVITY", base.no_gravity),
        ("DATA_CUSTOM_NAME_VISIBLE", base.custom_name_visible),
    ] {
        if value && let Some(slot) = index(type_id, name) {
            base.data.set(slot, DataValue::Boolean(true));
        }
    }
}

#[cfg(test)]
mod tests;
