//! `minecraft:breeze` (M11c2 BR): the wind-charging monster of the trial chambers.
//!
//! **Brain** (`breeze_ai`): sensors nearest living entities, hurt by, nearest players and the
//! breeze attack entity sensor; CORE swim and look at the target, IDLE start attacking, slide
//! to the target and a run-one of do nothing and random stroll, FIGHT stop attacking, shoot,
//! long jump, shoot when stuck and slide. The default activity is FIGHT; after each brain tick
//! the activity is the first valid of FIGHT and IDLE.
//!
//! **Data.** Health 30, movement speed 0.63, follow range 24, attack damage 3 (the type's
//! attributes), `xpReward` 10. A breeze saves nothing of its own: the pose is synched data
//! (kept here in [`BreezeData::pose`]) and the attackable counter is a memory mirror.
//!
//! **Hooks.** Its head turns up to 30 degrees ([`max_head_yaw`]); it attacks only players and
//! iron golems ([`can_attack`]); on a fall over 3 blocks it plays its land sound
//! (`play_land_sound`). Pathfinding: fire and the top of a trapdoor are impassable (set in
//! [`register_goals`]).
//!
//! **Immunity and deflection.** A breeze is invulnerable to a damage source whose causing
//! entity is a breeze ([`before_hurt`]: its own wind charges cannot hurt it), and it deflects
//! projectiles: [`deflection`] reverses any projectile but a wind charge (plain or breeze)
//! with `REVERSE` power 1, playing `entity.breeze.deflect`; the projectile hit is consumed
//! (the projectile is not hurt on it).
//!
//! Known differences: the deflection's position in the hit pipeline is a species hook at the
//! start of the arrow, thrown-item and hurting-projectile hit paths (the shulker bullet is
//! not included); a player target's head yaw reads 0.

use plank_nbt::Compound;
use plank_types::{BlockPos, Vec3};

use super::super::sounds::MobSoundSet;
use super::super::spawn::{Finalize, SpawnGroupData};
use super::super::species::Species;
use super::super::{Mob, MobCtx};
use crate::entity::ai::brain::Brain;
use crate::entity::ai::control::{JumpControl, MoveControl};
use crate::entity::ai::path::types::PathType;
use crate::entity::ai::{AiCx, LivingFacts, MobAi};
use crate::entity::data::{DataValue, SynchedData, index};
use crate::entity::events::EntityEvent;
use crate::entity::lightning::ThunderOutcome;
use crate::entity::physics::movement::Landing;
use crate::entity::projectile::ProjectileKind;
use crate::entity::projectile::deflect::{self, Deflection, Deflector};
use crate::entity::{EntityKind, EntityRef};
use crate::interaction::clip::{clip_collider, view_vector};
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::InteractionResult;
use crate::living::damage::{DamageSource, HurtOutcome};
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;
use crate::world::events::SoundSource;

/// The breeze's poses (synched `DATA_POSE`; the server reads them in its behaviors).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum BreezePose {
    /// `Pose.STANDING`.
    #[default]
    Standing,
    /// `Pose.SHOOTING`.
    Shooting,
    /// `Pose.INHALING`.
    Inhaling,
    /// `Pose.SLIDING`.
    Sliding,
    /// `Pose.LONG_JUMPING`.
    LongJumping,
}

impl BreezePose {
    /// The pose's wire id (`Pose`'s id).
    pub const fn id(self) -> i32 {
        match self {
            Self::Standing => 0,
            Self::LongJumping => 6,
            Self::Sliding => 15,
            Self::Shooting => 16,
            Self::Inhaling => 17,
        }
    }
}

/// `Breeze`'s fields (none is saved; the pose is synched data, the counter a memory mirror).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BreezeData {
    /// `DATA_POSE` as the behaviors read it.
    pub pose: BreezePose,
    /// `Sensor.rememberPositives`' counter of the stop-attacking condition.
    pub attackable_ticks_left: i32,
}

impl BreezeData {
    /// `readAdditionalSaveData`'s species part (none).
    pub fn load(&mut self, nbt: &Compound) {
        let _ = nbt;
    }

    /// `addAdditionalSaveData`'s species part (none).
    pub fn save(&self, out: &mut Compound) {
        let _ = out;
    }
}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &[];

/// The breeze fields of a mob.
pub fn data(mob: &Mob) -> Option<&BreezeData> {
    match &mob.species {
        Species::Breeze(data) => Some(data),
        _ => None,
    }
}

/// The breeze fields of a mob, mutable.
pub fn data_mut(mob: &mut Mob) -> Option<&mut BreezeData> {
    match &mut mob.species {
        Species::Breeze(data) => Some(data),
        _ => None,
    }
}

impl Mob {
    /// The breeze's pose (standing for any other mob).
    pub fn breeze_pose(&self) -> BreezePose {
        data(self).map_or(BreezePose::Standing, |data| data.pose)
    }
}

/// `setPose(pose)`.
pub fn set_pose(cx: &mut MobCtx<'_>, pose: BreezePose) {
    if let Some(data) = data_mut(cx.mob_mut()) {
        data.pose = pose;
    }
    sync_cx(cx);
}

/// Writes the breeze's synched values (the tracker sends what changed).
pub fn sync_cx(cx: &mut MobCtx<'_>) {
    let type_id = cx.base().type_id;
    let Some(data) = data(cx.mob()).cloned() else {
        return;
    };
    sync_data(type_id, &data, &mut cx.base_mut().data);
}

/// `getFiringYPosition`: the feet plus half the height plus 0.3.
pub fn firing_y(cx: &MobCtx<'_>) -> f64 {
    let base = cx.base();
    base.pos.y + f64::from(base.height) / 2.0 + 0.3
}

/// `Vec3.closerThan(vec, distanceXZ, distanceY)` from the breeze's block centre: within 4
/// blocks horizontally and 10 vertically.
pub fn within_inner_circle_range(cx: &MobCtx<'_>, target: Vec3) -> bool {
    let block = cx.base().block_pos();
    let our_position = Vec3::new(
        f64::from(block.x) + 0.5,
        f64::from(block.y) + 0.5,
        f64::from(block.z) + 0.5,
    );
    let dx = target.x - our_position.x;
    let dz = target.z - our_position.z;
    let dy = target.y - our_position.y;
    dx * dx + dz * dz < 4.0 * 4.0 && dy.abs() < 10.0
}

/// `BreezeUtil.hasLineOfSight`: the collider clip from the breeze's position to `target` misses
/// within `max(50, follow range)`.
pub fn has_line_of_sight(cx: &MobCtx<'_>, target: Vec3) -> bool {
    let from = cx.base().pos;
    let range = cx.attribute("minecraft:follow_range").max(50.0);
    let dx = target.x - from.x;
    let dy = target.y - from.y;
    let dz = target.z - from.z;
    if dx * dx + dy * dy + dz * dz > range * range {
        return false;
    }
    clip_collider(cx.world.as_dyn(), from, target, false).is_none()
}

/// `registerGoals`: the breeze's brain (built without drawing: the constructor draws the
/// sensor delays from the entity random next) and the pathfinding maluses.
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    let _ = type_id;
    ai.brain = Some(Box::new(Brain::new(
        &super::breeze_ai::brain_spec(),
        &mut JavaRandom::new(0),
    )));
    ai.navigation.set_malus(PathType::OnTopOfTrapdoor, -1.0);
    ai.navigation.set_malus(PathType::Fire, -1.0);
}

/// The constructor's species draws from `E` after the goals: none (the sensor delays are the
/// shared constructor's).
pub fn constructor_draws(ai: &mut MobAi, e: &mut JavaRandom) {
    let _ = (ai, e);
}

/// `finalizeSpawn`: no species roll, only `Mob`'s part.
pub(crate) fn finalize(
    fin: &mut Finalize<'_, '_>,
    group: &mut SpawnGroupData,
    pos: Vec3,
    yaw: f32,
) {
    let _ = (pos, yaw);
    fin.generic(group);
}

/// The synched values the record decides: `DATA_POSE` (standing is the definition's default,
/// so it clears the slot).
pub fn sync_data(type_id: i32, data: &BreezeData, synched: &mut SynchedData) {
    let Some(slot) = index(type_id, "DATA_POSE") else {
        return;
    };
    if data.pose == BreezePose::Standing {
        synched.reset(slot);
    } else {
        synched.set(
            slot,
            DataValue::Encoded(super::cow::varint(
                usize::try_from(data.pose.id()).unwrap_or(0),
            )),
        );
    }
}

/// `SpawnPlacements`: `Monster.checkAnyLightMonsterSpawnRules` (not on peaceful, a valid
/// floor; no light draw, unlike the usual monster rule).
pub fn check_spawn_rules(
    world: &dyn BlockWorld,
    type_id: i32,
    reason: crate::hooks::SpawnReason,
    pos: BlockPos,
    l: &mut dyn crate::loot::random::RandomSource,
) -> bool {
    let _ = l;
    if world.context_ref().environment.difficulty == 0 {
        return false;
    }
    super::blaze::mob_spawn_floor(world, type_id, reason, pos)
}

/// `customServerAiStep`: the brain tick, then the activity update.
pub fn custom_server_ai_step(cx: &mut AiCx<'_, '_>, brain: Option<&mut Brain>) {
    if let Some(brain) = brain {
        brain.tick(cx);
        super::breeze_ai::update_activity(brain);
    }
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

/// `isInvulnerableTo(level, source)`: a breeze causing the damage makes it invulnerable (its
/// own wind charges), before the base rules.
pub fn before_hurt(
    world: &mut dyn BlockWorld,
    id: i32,
    source: &DamageSource,
    amount: f32,
) -> Option<HurtOutcome> {
    let _ = (id, amount);
    let causing = source.causing?;
    let EntityRef::Stored(causing) = causing else {
        return None;
    };
    let is_breeze = match world.context_ref().entities.get(causing).map(|e| &e.kind) {
        Some(EntityKind::Mob(mob)) => matches!(mob.species, Species::Breeze(_)),
        _ => false,
    };
    is_breeze.then(HurtOutcome::default)
}

/// The breeze's `deflection(projectile)`: `REVERSE` (power 1) for any projectile but a wind
/// charge (plain or breeze), with the breeze deflect sound; whether the projectile hit was
/// consumed. The target must be a stored breeze.
pub fn deflection(world: &mut dyn BlockWorld, target: EntityRef, projectile: i32) -> bool {
    let EntityRef::Stored(target_id) = target else {
        return false;
    };
    let is_breeze = match world.context_ref().entities.get(target_id).map(|e| &e.kind) {
        Some(EntityKind::Mob(mob)) => matches!(mob.species, Species::Breeze(_)),
        _ => false,
    };
    if !is_breeze {
        return false;
    }
    let is_wind_charge = match world
        .context_ref()
        .entities
        .get(projectile)
        .map(|e| &e.kind)
    {
        Some(EntityKind::Projectile(projectile)) => {
            matches!(projectile.kind, ProjectileKind::WindCharge(_))
        }
        _ => false,
    };
    if is_wind_charge {
        return false;
    }
    let Some(entity) = world.context_ref().entities.get(target_id) else {
        return false;
    };
    let pos = entity.base.pos;
    let deflector = Deflector {
        entity: target,
        uuid: entity.base.uuid,
        look: view_vector(entity.base.pitch, entity.base.yaw),
        motion: entity.base.motion,
    };
    if let Some(sound) = super::super::sounds::sound_id("minecraft:entity.breeze.deflect") {
        world.context().events.entities.push(EntityEvent::Sound {
            sound,
            source: SoundSource::Hostile,
            pos,
            volume: 1.0,
            pitch: 1.0,
            except: None,
        });
    }
    deflect::deflect(
        world,
        projectile,
        Deflection::reverse(1.0),
        Some(&deflector),
        false,
    )
}

/// `mobInteract`: nothing.
pub fn interact(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    let _ = (cx, player, hand);
    InteractionResult::Pass
}

/// `getMaxHeadYRot`: 30.
pub fn max_head_yaw(mob: &Mob) -> f32 {
    let _ = mob;
    BREEZE_MAX_HEAD_YAW
}

/// The breeze's `getMaxHeadYRot`.
pub const BREEZE_MAX_HEAD_YAW: f32 = 30.0;

/// `canAttack(target)`: only players and iron golems, then the shared rule.
pub fn can_attack(cx: &MobCtx<'_>, target: &LivingFacts) -> bool {
    let name = crate::entity::types::type_name(target.type_id).unwrap_or("");
    (name == "minecraft:player" || name == "minecraft:iron_golem")
        && crate::entity::ai::targeting::can_attack(cx, target)
}

/// `canUseNonMeleeWeapon(stack)`: false.
pub fn can_use_non_melee_weapon(stack: &plank_items::ItemStack) -> bool {
    let _ = stack;
    false
}

/// `performRangedAttack(target, power)`: nothing (the brain shoots).
pub fn perform_ranged_attack(cx: &mut AiCx<'_, '_>, target: EntityRef, power: f32) {
    let _ = (cx, target, power);
}

/// The species' own move control: none.
pub fn move_control_tick(
    cx: &mut MobCtx<'_>,
    moves: &mut MoveControl,
    jump: &mut JumpControl,
    nav_done: bool,
) -> bool {
    let _ = (cx, moves, jump, nav_done);
    false
}

/// `isFood`: false.
pub fn is_food(item: plank_items::ItemId) -> bool {
    let _ = item;
    false
}

/// `thunderHit`: the base `Entity.thunderHit`.
pub fn thunder_hit(cx: &mut MobCtx<'_>, bolt: i32) -> ThunderOutcome {
    let _ = (cx, bolt);
    ThunderOutcome::Base
}

/// `killedEntity`: the drops go on.
pub fn killed_entity(cx: &mut MobCtx<'_>, victim: i32, source: &DamageSource) -> bool {
    let _ = (cx, victim, source);
    true
}

/// Whether the kind replaces the ground `travel`: no.
pub fn overrides_travel(mob: &Mob) -> bool {
    let _ = mob;
    false
}

/// The kind's own `travel`: none.
pub fn travel(world: &mut dyn BlockWorld, id: i32) -> Option<Landing> {
    let _ = (world, id);
    None
}

/// `canStandOnFluid`: false.
pub fn can_stand_on_fluid(mob: &Mob, fluid_state: u16) -> bool {
    let _ = (mob, fluid_state);
    false
}

/// `isSensitiveToWater`: false.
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

/// `removeWhenFarAway`: the shared rule (a monster despawns).
pub fn remove_when_far_away(
    species: &crate::entity::mob::species::Species,
    named: bool,
) -> Option<bool> {
    let _ = (species, named);
    None
}

/// `getBaseExperienceReward`: `xpReward` 10.
pub fn experience_reward(cx: &mut MobCtx<'_>) -> i32 {
    super::super::drops::mob_experience_reward(cx, XP_REWARD)
}

/// `Breeze.xpReward`.
pub const XP_REWARD: i32 = 10;

/// `causeFallDamage`'s breeze part: the land sound on a fall over 3 blocks.
pub fn on_fall(cx: &mut MobCtx<'_>, distance: f64) {
    if distance > 3.0
        && let Some(sound) = super::super::sounds::sound_id("minecraft:entity.breeze.land")
    {
        cx.sound(sound, 1.0, 1.0);
    }
}

/// The mob's sound events: the data's (no override of the set).
pub fn sounds(mob: &Mob, type_id: i32) -> MobSoundSet {
    let _ = (mob, type_id);
    MobSoundSet::default()
}

#[cfg(test)]
#[path = "breeze_tests.rs"]
mod tests;
