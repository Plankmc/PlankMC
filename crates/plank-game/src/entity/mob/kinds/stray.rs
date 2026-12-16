//! `minecraft:stray` (M11c1 SP): the skeleton of cold biomes. Its arrows carry slowness for 600 ticks; it spawns
//! only under the open sky (a powder snow cover does not count); a skeleton that stood 140
//! ticks in powder snow and then 300 more turns into one (level event 1048, `FROZEN`).
//!
//! The mob is an `AbstractSkeleton`: the goals, `reassessWeaponGoal`, the bow shot and the
//! finalize are [`super::skeleton`]'s; this file holds what the kind adds.

use plank_items::{ItemId, ItemStack};
use plank_nbt::Compound;
use plank_types::Vec3;

use super::super::sounds::MobSoundSet;
use super::super::spawn::{Finalize, SpawnGroupData};
use super::super::species::SkeletonData;
use super::super::{Mob, MobCtx};
use crate::entity::EntityRef;
use crate::entity::ai::brain::Brain;
use crate::entity::ai::control::{JumpControl, MoveControl};
use crate::entity::ai::{AiCx, LivingFacts, MobAi};
use crate::entity::data::SynchedData;
use crate::entity::lightning::ThunderOutcome;
use crate::entity::physics::movement::Landing;
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::InteractionResult;
use crate::living::damage::{DamageSource, HurtOutcome};
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;

/// `Stray`'s fields.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StrayData {
    /// The `AbstractSkeleton` fields.
    pub skeleton: SkeletonData,
}

impl StrayData {
    /// `readAdditionalSaveData`'s species part: Paper's `ShouldBurnInDay`.
    pub fn load(&mut self, nbt: &Compound) {
        self.skeleton.should_burn_in_day = nbt.boolean("Paper.ShouldBurnInDay").unwrap_or(true);
    }

    /// `addAdditionalSaveData`'s species part: Paper's `ShouldBurnInDay`.
    pub fn save(&self, out: &mut Compound) {
        out.insert("Paper.ShouldBurnInDay", self.skeleton.should_burn_in_day);
    }
}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &[];

/// `AbstractSkeleton.registerGoals` and the constructor's `reassessWeaponGoal`.
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    super::skeleton::register_goals(ai, type_id);
}

/// The constructor's species draws from `E` after the goals.
pub fn constructor_draws(ai: &mut MobAi, e: &mut JavaRandom) {
    let _ = (ai, e);
}

/// `AbstractSkeleton.finalizeSpawn` (the weapon goal is reassessed when the mob is added).
pub(crate) fn finalize(
    fin: &mut Finalize<'_, '_>,
    group: &mut SpawnGroupData,
    pos: Vec3,
    yaw: f32,
) {
    let _ = (group, pos, yaw);
    fin.skeleton();
}

/// The synched values the record decides.
pub fn sync_data(type_id: i32, data: &StrayData, synched: &mut SynchedData) {
    let _ = (type_id, data, synched);
}

/// The monster rules and, but for a spawner, the open sky above the powder snow cover over `pos` (`Stray.checkStraySpawnRules`).
///
/// 26.4 replaces the class rule with `Monster.checkColdVariantSpawnRules`, which also accepts a
/// `#spawns_cold_variants_underground` biome without the sky check; 26.3 keeps the sky-only rule.
pub fn check_spawn_rules(
    world: &dyn BlockWorld,
    type_id: i32,
    reason: crate::hooks::SpawnReason,
    pos: plank_types::BlockPos,
    l: &mut dyn crate::loot::random::RandomSource,
) -> bool {
    if plank_data::game_data::current() == plank_data::GameVersion::V26_4 {
        return super::super::placement::cold_variant_rule(world, type_id, reason, pos, l);
    }
    let mut sky = pos;
    loop {
        sky = plank_types::BlockPos::new(sky.x, sky.y + 1, sky.z);
        if crate::blocks::families::state::name(world.state(sky)) != "minecraft:powder_snow" {
            break;
        }
    }
    super::super::placement::monster_rule(world, type_id, reason, pos, l)
        && (matches!(
            reason,
            crate::hooks::SpawnReason::Spawner | crate::hooks::SpawnReason::TrialSpawner
        ) || crate::entity::ai::goal::movement::can_see_sky(
            world,
            plank_types::BlockPos::new(sky.x, sky.y - 1, sky.z),
        ))
}

/// `customServerAiStep`.
pub fn custom_server_ai_step(cx: &mut AiCx<'_, '_>, brain: Option<&mut Brain>) {
    let _ = (cx, brain);
}

/// The species part of `aiStep` before `LivingEntity.aiStep`.
pub fn pre_ai_step(cx: &mut MobCtx<'_>) {
    let _ = cx;
}

/// The species part of `aiStep`: the living flags (the bow's draw pose).
pub fn ai_step(cx: &mut MobCtx<'_>) {
    if cx.entity().is_some() {
        super::skeleton::sync_living_flags(cx);
    }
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
    super::skeleton::variant_sounds("stray")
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

/// `performRangedAttack(target, power)`: the bow shot with the variant's arrow.
pub fn perform_ranged_attack(cx: &mut AiCx<'_, '_>, target: EntityRef, power: f32) {
    super::skeleton::perform_ranged_attack(cx, target, power);
}

/// The species' own move control: whether it ran instead of the default one.
pub fn move_control_tick(
    cx: &mut MobCtx<'_>,
    moves: &mut MoveControl,
    jump: &mut JumpControl,
    nav_done: bool,
) -> bool {
    let _ = (cx, moves, jump, nav_done);
    false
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

/// `canUseNonMeleeWeapon(stack)`: `AbstractSkeleton`'s bow.
pub fn can_use_non_melee_weapon(stack: &ItemStack) -> bool {
    super::skeleton::can_use_non_melee_weapon(stack)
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

/// Whether the kind replaces the ground `travel` ([`travel`]).
pub fn overrides_travel(mob: &Mob) -> bool {
    let _ = mob;
    false
}

/// The kind's own `travel` of the stored mob `id`; the landing with a fall it made.
pub fn travel(world: &mut dyn BlockWorld, id: i32) -> Option<Landing> {
    let _ = (world, id);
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
