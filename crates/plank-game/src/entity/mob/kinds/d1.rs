//! The M11d kind family (SK-M seam): the hook table every D1 kind shares.
//!
//! [`Hooks`] gives every dispatched species hook a neutral default, so a kind file only
//! declares its data and a `Hooks` unit struct, and overrides the hooks its package fills
//! in. The D1 kind list and its dispatch live in [`super`].
use plank_items::{ItemId, ItemStack};
use plank_types::Vec3;

use super::super::sounds::MobSoundSet;
use super::super::spawn::{Finalize, SpawnGroupData};
use super::super::{Mob, MobCtx};
use crate::entity::EntityRef;
use crate::entity::ai::brain::Brain;
use crate::entity::ai::control::{JumpControl, MoveControl};
use crate::entity::ai::{AiCx, LivingFacts, MobAi};
use crate::entity::lightning::ThunderOutcome;
use crate::entity::physics::movement::Landing;
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::InteractionResult;
use crate::living::damage::{DamageSource, HurtOutcome};
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;

/// The dispatched hooks of a D1 kind, each with its neutral default. A package overrides
/// only the methods it implements in its kind file.
pub(crate) trait Hooks {
    /// `registerGoals` (or the brain of a brain mob).
    fn register_goals(&self, ai: &mut MobAi, type_id: i32) {
        let _ = (ai, type_id);
    }

    /// The constructor's species draws from `E` after the goals.
    fn constructor_draws(&self, ai: &mut MobAi, e: &mut JavaRandom) {
        let _ = (ai, e);
    }

    /// `finalizeSpawn`.
    fn finalize(
        &self,
        fin: &mut Finalize<'_, '_>,
        group: &mut SpawnGroupData,
        pos: Vec3,
        yaw: f32,
    ) {
        let _ = (pos, yaw);
        fin.generic(group);
    }

    /// The type's spawn rule: false until the kind implements it.
    fn check_spawn_rules(
        &self,
        world: &dyn BlockWorld,
        type_id: i32,
        reason: crate::hooks::SpawnReason,
        pos: plank_types::BlockPos,
        l: &mut dyn crate::loot::random::RandomSource,
    ) -> bool {
        let _ = (world, type_id, reason, pos, l);
        false
    }

    /// `customServerAiStep`.
    fn custom_server_ai_step(&self, cx: &mut AiCx<'_, '_>, brain: Option<&mut Brain>) {
        let _ = (cx, brain);
    }

    /// The species part of `aiStep` before `LivingEntity.aiStep`.
    fn pre_ai_step(&self, cx: &mut MobCtx<'_>) {
        let _ = cx;
    }

    /// The species part of `aiStep`.
    fn ai_step(&self, cx: &mut MobCtx<'_>) {
        let _ = cx;
    }

    /// The species part of `tick` before the living tick: `true` when the mob left the level.
    fn pre_tick(&self, cx: &mut MobCtx<'_>) -> bool {
        let _ = cx;
        false
    }

    /// The species part of `tick` after the living tick.
    fn post_tick(&self, cx: &mut MobCtx<'_>) {
        let _ = cx;
    }

    /// The species part of `actuallyHurt` after a hurt.
    fn on_hurt(&self, cx: &mut MobCtx<'_>, source: &DamageSource, outcome: &HurtOutcome) {
        let _ = (cx, source, outcome);
    }

    /// The species part of `hurtServer` after the living one.
    fn after_hurt(&self, cx: &mut MobCtx<'_>, source: &DamageSource, outcome: &HurtOutcome) {
        let _ = (cx, source, outcome);
    }

    /// The species part of `hurtServer` before the living one: `Some` answers the hurt.
    fn before_hurt(
        &self,
        world: &mut dyn BlockWorld,
        id: i32,
        source: &DamageSource,
        amount: f32,
    ) -> Option<HurtOutcome> {
        let _ = (world, id, source, amount);
        None
    }

    /// `mobInteract`.
    fn interact(&self, cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
        let _ = (cx, player, hand);
        InteractionResult::Pass
    }

    /// The mob's sound events.
    fn sounds(&self, mob: &Mob, type_id: i32) -> MobSoundSet {
        let _ = (mob, type_id);
        MobSoundSet::default()
    }

    /// `getBaseExperienceReward`: the neutral 0, the pre-seam value, until the kind is
    /// classified as an animal or a monster and implements its own.
    fn experience_reward(&self, cx: &mut MobCtx<'_>) -> i32 {
        let _ = cx;
        0
    }

    /// `getMaxHeadYRot`.
    fn max_head_yaw(&self, mob: &Mob) -> f32 {
        let _ = mob;
        super::DEFAULT_MAX_HEAD_YAW
    }

    /// `performRangedAttack(target, power)`.
    fn perform_ranged_attack(&self, cx: &mut AiCx<'_, '_>, target: EntityRef, power: f32) {
        let _ = (cx, target, power);
    }

    /// The species' own move control: whether it ran instead of the default one.
    fn move_control_tick(
        &self,
        cx: &mut MobCtx<'_>,
        moves: &mut MoveControl,
        jump: &mut JumpControl,
        nav_done: bool,
    ) -> bool {
        let _ = (cx, moves, jump, nav_done);
        false
    }

    /// `isFood`.
    fn is_food(&self, item: ItemId) -> bool {
        let _ = item;
        false
    }

    /// `canAttack(target)`.
    fn can_attack(&self, cx: &MobCtx<'_>, target: &LivingFacts) -> bool {
        crate::entity::ai::targeting::can_attack(cx, target)
    }

    /// `canUseNonMeleeWeapon(stack)`.
    fn can_use_non_melee_weapon(&self, stack: &ItemStack) -> bool {
        let _ = stack;
        false
    }

    /// `thunderHit`.
    fn thunder_hit(&self, cx: &mut MobCtx<'_>, bolt: i32) -> ThunderOutcome {
        let _ = (cx, bolt);
        ThunderOutcome::Base
    }

    /// `killedEntity` with this mob as the killer: whether the victim's death drops go on.
    fn killed_entity(&self, cx: &mut MobCtx<'_>, victim: i32, source: &DamageSource) -> bool {
        let _ = (cx, victim, source);
        true
    }

    /// Whether the kind replaces the ground `travel`.
    fn overrides_travel(&self, mob: &Mob) -> bool {
        let _ = mob;
        false
    }

    /// The kind's own `travel` of the stored mob `id`; the landing with a fall it made.
    fn travel(&self, world: &mut dyn BlockWorld, id: i32) -> Option<Landing> {
        let _ = (world, id);
        None
    }

    /// `canStandOnFluid(fluid)`.
    fn can_stand_on_fluid(&self, mob: &Mob, fluid_state: u16) -> bool {
        let _ = (mob, fluid_state);
        false
    }

    /// `isSensitiveToWater`'s damage at the tail of `aiStep`.
    fn hurt_by_water(&self, cx: &mut MobCtx<'_>) {
        let _ = cx;
    }

    /// The kind's part of `setTarget` once the target changed.
    fn on_target_set(&self, cx: &mut MobCtx<'_>) {
        let _ = cx;
    }

    /// The kind's part of `remove`, before the record leaves.
    fn before_remove(&self, world: &mut dyn BlockWorld, id: i32) {
        let _ = (world, id);
    }

    /// `removeWhenFarAway`: `None` keeps the shared rule. `tick_count` is the mob's
    /// `tickCount` (the cat and ocelot read it).
    fn remove_when_far_away(
        &self,
        species: &crate::entity::mob::species::Species,
        named: bool,
        tick_count: i32,
    ) -> Option<bool> {
        let _ = (species, named, tick_count);
        None
    }

    /// `getRiddenInput(controller, selfInput)`: the steering vector of a player-controlled
    /// mob. The neutral default is the rider's own strafe and forward. `game_time` lets a kind
    /// read its pose (a camel's refusal to move).
    fn ridden_input(
        &self,
        mob: &Mob,
        input: crate::entity::riding::RideInput,
        game_time: i64,
    ) -> Vec3 {
        let _ = (mob, game_time);
        Vec3::new(f64::from(input.xxa()), 0.0, f64::from(input.zza()))
    }

    /// `getRiddenSpeed(controller)`: the speed of a player-controlled mob. The neutral
    /// default keeps the mob's current speed. `rider_sprinting` is the controller's sprint key.
    fn ridden_speed(&self, mob: &Mob, rider_sprinting: bool) -> f32 {
        let _ = rider_sprinting;
        mob.mob.body.speed
    }

    /// `tickRidden(controller, riddenInput)`: the kind's per-tick ridden step (rotation from
    /// the rider's look, boost, dash). Neutral: nothing.
    fn tick_ridden(&self, cx: &mut MobCtx<'_>, rider: i32, input: Vec3) {
        let _ = (cx, rider, input);
    }

    /// `Saddleable.isSaddleable()`: whether the kind can wear a saddle. Neutral: false.
    fn can_use_saddle(&self, mob: &Mob) -> bool {
        let _ = mob;
        false
    }

    /// `getControllingPassenger() instanceof Player`'s kind gate. Neutral: false (`Mob`'s
    /// method answers only a mob rider, so no player controller); a kind whose class has a
    /// player override (the horse family, the nautilus, the happy ghast, ...) refines it
    /// with its gate (a saddle, a harness).
    fn player_controls(&self, mob: &Mob, hands: &[ItemId]) -> bool {
        let _ = (mob, hands);
        false
    }

    /// `PlayerRideableJumping.canJump()`. Neutral: false.
    fn can_jump(&self, mob: &Mob) -> bool {
        let _ = mob;
        false
    }

    /// `PlayerRideableJumping.onPlayerJump(jumpAmount)`.
    fn on_player_jump(&self, cx: &mut MobCtx<'_>, power: i32) {
        let _ = (cx, power);
    }

    /// `PlayerRideableJumping.handleStartJump(jumpScale)`.
    fn handle_start_jump(&self, cx: &mut MobCtx<'_>, scale: f32) {
        let _ = (cx, scale);
    }

    /// `PlayerRideableJumping.handleStopJump()`.
    fn handle_stop_jump(&self, cx: &mut MobCtx<'_>) {
        let _ = cx;
    }

    /// `getBreedOffspring(level, partner)`: the kind's child (another species for a mule,
    /// its genetics for a horse), the core's generic child, or none (an egg layer).
    fn get_breed_offspring(
        &self,
        cx: &mut MobCtx<'_>,
        partner: i32,
    ) -> super::super::breeding::BreedOffspring {
        let _ = (cx, partner);
        super::super::breeding::BreedOffspring::Generic
    }

    /// `canMate(partner)`'s kind part, after the shared checks. Neutral: true.
    fn can_mate(&self, cx: &MobCtx<'_>, partner: i32) -> bool {
        let _ = (cx, partner);
        true
    }

    /// The kind's own spawn after a breeding (an egg, tadpoles), once the parents'
    /// bookkeeping is done and the child (if any) exists.
    fn on_bred(&self, cx: &mut MobCtx<'_>, partner: i32, child: Option<i32>) {
        let _ = (cx, partner, child);
    }
}
