//! `minecraft:camel_husk` (M11c1 design 4.7, MR): a camel ([`super::camel`]) of the monster
//! category that a husk rides out of the desert.
//!
//! * Its brain, pose, ticks and riders are the camel base's; a husk (or any mob) riding it in
//!   front controls it (`isMobControlled`), which also keeps it from panicking.
//! * It never breeds or falls in love (`canMate`, `canFallInLove`), is never a baby (no `Age`
//!   keys), eats `#camel_husk_food`, and has its own sounds.
//! * It may despawn far away like a mob (`removeWhenFarAway` is true); a player interaction
//!   makes it persistent (the camel's own interactions are M11d's).
//! * Spawn rule: `checkSurfaceMonstersSpawnRules`; a natural husk's jockey roll spawns it
//!   (`Finalize::husk`).
use plank_items::{ItemId, ItemStack};
use plank_nbt::Compound;
use plank_types::Vec3;

use super::super::sounds::MobSoundSet;
use super::super::spawn::{Finalize, SpawnGroupData};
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

/// `CamelHusk`'s fields: the camel base's.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CamelHuskData {
    /// The camel state.
    pub camel: super::camel::CamelState,
}

impl CamelHuskData {
    /// `readAdditionalSaveData`'s species part.
    pub fn load(&mut self, nbt: &Compound) {
        self.camel.load(nbt);
    }

    /// `addAdditionalSaveData`'s species part.
    pub fn save(&self, out: &mut Compound) {
        self.camel.save(out);
    }
}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = super::camel::KEYS;

/// `registerGoals`: the camel's brain.
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    super::camel::register_goals(ai, type_id);
}

/// The constructor's species draws from `E` after the goals: none.
pub fn constructor_draws(ai: &mut MobAi, e: &mut JavaRandom) {
    let _ = (ai, e);
}

/// `finalizeSpawn`: `Camel`'s pose tick (`initMemories` sets nothing), then
/// `AbstractHorse`'s group (`AgeableMobGroupData(0.2)` when there is none; no attribute
/// randomizing), `AgeableMob`'s baby roll (it never is a baby) and `Mob`'s part.
pub(crate) fn finalize(
    fin: &mut Finalize<'_, '_>,
    group: &mut SpawnGroupData,
    pos: Vec3,
    yaw: f32,
) {
    let _ = (pos, yaw);
    let time = fin.world.game_time();
    super::camel::finalize(fin.mob, time);
    group
        .ageable
        .get_or_insert_with(|| super::super::spawn::AgeableGroup {
            baby_chance: 0.2,
            ..super::super::spawn::AgeableGroup::default()
        });
    fin.ageable(group);
    // `canBeABaby` is false: a drawn baby age changes nothing that is saved or seen.
    if let Some(ageable) = &mut fin.mob.mob.ageable {
        ageable.age = 0;
    }
    fin.mob_part();
}

/// The synched values the record decides: the camel base's.
pub fn sync_data(type_id: i32, data: &CamelHuskData, synched: &mut SynchedData) {
    super::camel::sync_data(type_id, &data.camel, synched);
}

/// `Monster.checkSurfaceMonstersSpawnRules` (the shared monster rule).
pub fn check_spawn_rules(
    world: &dyn BlockWorld,
    type_id: i32,
    reason: crate::hooks::SpawnReason,
    pos: plank_types::BlockPos,
    l: &mut dyn crate::loot::random::RandomSource,
) -> bool {
    super::super::placement::monster_rule(world, type_id, reason, pos, l)
}

/// `customServerAiStep`: the camel's.
pub fn custom_server_ai_step(cx: &mut AiCx<'_, '_>, brain: Option<&mut Brain>) {
    super::camel::custom_server_ai_step(cx, brain);
}

/// The species part of `aiStep` before `LivingEntity.aiStep`: the camel's tail roll.
pub fn pre_ai_step(cx: &mut MobCtx<'_>) {
    super::camel::pre_ai_step(cx);
}

/// The species part of `aiStep`: the camel's heal and eating rolls.
pub fn ai_step(cx: &mut MobCtx<'_>) {
    super::camel::ai_step(cx);
}

/// The species part of `tick` before the living tick: none.
pub fn pre_tick(cx: &mut MobCtx<'_>) -> bool {
    let _ = cx;
    false
}

/// The species part of `tick` after the living tick: the camel's.
pub fn post_tick(cx: &mut MobCtx<'_>) {
    super::camel::post_tick(cx);
}

/// The species part of `actuallyHurt` after a hurt: the camel stands up at once.
pub fn on_hurt(cx: &mut MobCtx<'_>, source: &DamageSource, outcome: &HurtOutcome) {
    let _ = (source, outcome);
    super::camel::on_hurt(cx);
}

/// The species part of `hurtServer` after the living one: none.
pub fn after_hurt(cx: &mut MobCtx<'_>, source: &DamageSource, outcome: &HurtOutcome) {
    let _ = (cx, source, outcome);
}

/// The species part of `hurtServer` before the living one: none.
pub fn before_hurt(
    world: &mut dyn BlockWorld,
    id: i32,
    source: &DamageSource,
    amount: f32,
) -> Option<HurtOutcome> {
    let _ = (world, id, source, amount);
    None
}

/// `interact`: a player makes it persistent (`setPersistenceRequired`); then the camel's own
/// interactions (saddling, riding) run (M11d RD).
pub fn interact(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    cx.mob_mut().mob.persistence_required = true;
    super::camel::interact(cx, player, hand)
}

/// `Saddleable.isSaddleable`: the camel base's.
pub fn can_use_saddle(mob: &Mob) -> bool {
    super::camel::can_use_saddle(mob)
}

/// `getControllingPassenger() instanceof Player`: a saddled camel husk.
pub fn player_controls(mob: &Mob) -> bool {
    super::camel::player_controls(mob)
}

/// `getRiddenInput`: the camel base's.
pub fn ridden_input(mob: &Mob, input: crate::entity::riding::RideInput, game_time: i64) -> Vec3 {
    super::camel::ridden_input(mob, input, game_time)
}

/// `getRiddenSpeed`: the camel base's.
pub fn ridden_speed(mob: &Mob, rider_sprinting: bool) -> f32 {
    super::camel::ridden_speed(mob, rider_sprinting)
}

/// `tickRidden`: the camel base's.
pub fn tick_ridden(cx: &mut MobCtx<'_>, rider: i32, input: Vec3) {
    super::camel::tick_ridden(cx, rider, input);
}

/// `PlayerRideableJumping.canJump`: the camel base's.
pub fn can_jump(mob: &Mob) -> bool {
    super::camel::can_jump(mob)
}

/// `PlayerRideableJumping.onPlayerJump(jumpAmount)`: the camel base's.
pub fn on_player_jump(cx: &mut MobCtx<'_>, power: i32) {
    super::camel::on_player_jump(cx, power);
}

/// `PlayerRideableJumping.handleStartJump(jumpScale)`: the camel base's.
pub fn handle_start_jump(cx: &mut MobCtx<'_>, scale: f32) {
    super::camel::handle_start_jump(cx, scale);
}

/// `PlayerRideableJumping.handleStopJump()`: the camel base's.
pub fn handle_stop_jump(cx: &mut MobCtx<'_>) {
    super::camel::handle_stop_jump(cx);
}

/// The mob's sound events.
pub fn sounds(mob: &Mob, type_id: i32) -> MobSoundSet {
    let _ = (mob, type_id);
    let sound = super::super::sounds::sound_id;
    MobSoundSet {
        ambient: sound("minecraft:entity.camel_husk.ambient"),
        hurt: sound("minecraft:entity.camel_husk.hurt"),
        death: sound("minecraft:entity.camel_husk.death"),
        step: sound("minecraft:entity.camel_husk.step"),
    }
}

/// `getBaseExperienceReward`: an animal's.
pub fn experience_reward(cx: &mut MobCtx<'_>) -> i32 {
    super::super::drops::base_experience_reward(cx)
}

/// `getMaxHeadYRot`: the camel's 30.
pub fn max_head_yaw(mob: &Mob) -> f32 {
    let _ = mob;
    super::camel::MAX_HEAD_YAW
}

/// `performRangedAttack(target, power)`: none.
pub fn perform_ranged_attack(cx: &mut AiCx<'_, '_>, target: EntityRef, power: f32) {
    let _ = (cx, target, power);
}

/// `CamelMoveControl`: the camel stands up for a wanted position, then the default move
/// control runs (`false`).
pub fn move_control_tick(
    cx: &mut MobCtx<'_>,
    moves: &mut MoveControl,
    jump: &mut JumpControl,
    nav_done: bool,
) -> bool {
    let _ = (jump, nav_done);
    super::camel::move_control_tick(cx, moves);
    false
}

/// `isFood`: `#minecraft:camel_husk_food`.
pub fn is_food(item: ItemId) -> bool {
    super::cow::item_tagged(item, "minecraft:camel_husk_food")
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

/// `thunderHit`: the base `Entity.thunderHit`.
pub fn thunder_hit(cx: &mut MobCtx<'_>, bolt: i32) -> ThunderOutcome {
    let _ = (cx, bolt);
    ThunderOutcome::Base
}

/// `killedEntity` with this mob as the killer: the drops go on.
pub fn killed_entity(cx: &mut MobCtx<'_>, victim: i32, source: &DamageSource) -> bool {
    let _ = (cx, victim, source);
    true
}

/// Whether the kind replaces the ground `travel`: no (the camel's refusal is a travel input
/// rule, `super::camel::refuse_travel`).
pub fn overrides_travel(mob: &Mob) -> bool {
    let _ = mob;
    false
}

/// The kind's own `travel`: none.
pub fn travel(world: &mut dyn BlockWorld, id: i32) -> Option<Landing> {
    let _ = (world, id);
    None
}

/// `canStandOnFluid(fluid)`: no.
pub fn can_stand_on_fluid(mob: &Mob, fluid_state: u16) -> bool {
    let _ = (mob, fluid_state);
    false
}

/// `isSensitiveToWater`'s damage: none.
pub fn hurt_by_water(cx: &mut MobCtx<'_>) {
    let _ = cx;
}

/// The kind's part of `setTarget`: none.
pub fn on_target_set(cx: &mut MobCtx<'_>) {
    let _ = cx;
}

/// The kind's part of `remove`: none.
pub fn before_remove(world: &mut dyn BlockWorld, id: i32) {
    let _ = (world, id);
}

/// `removeWhenFarAway`: always (not an animal's never).
pub fn remove_when_far_away(
    species: &crate::entity::mob::species::Species,
    named: bool,
) -> Option<bool> {
    let _ = (species, named);
    Some(true)
}

#[cfg(test)]
#[path = "camel_husk_tests.rs"]
mod tests;
