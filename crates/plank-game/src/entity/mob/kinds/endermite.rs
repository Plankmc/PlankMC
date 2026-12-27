//! `minecraft:endermite` (M11c1 SP): the pearl pest.
//!
//! **Goals** ([`register_goals`], insertion order): float 1, climb on top of powder snow 1 (the
//! silverfish's goal), melee 1.0 (2), water-avoiding stroll 1.0 (3), look at players within 8
//! (7), random look around (8); targets: hurt by (alerting others) 1, players 2.
//!
//! **Life**: `Lifetime` counts up on every `aiStep` unless persistence is required, and at 2400
//! the endermite is discarded (Paper's cause `DESPAWN`). Experience reward 3. Body rotation
//! follows the yaw.
//!
//! **Pearls** ([`spawn_from_pearl`]): a pearl that teleports a player may roll 5% for an
//! endermite at the player's position before the teleport (reason `ENDER_PEARL`, no
//! `finalizeSpawn`); endermen target endermites (the enderman's goal).
use plank_items::{ItemId, ItemStack};
use plank_nbt::Compound;
use plank_types::Vec3;

use super::super::sounds::MobSoundSet;
use super::super::spawn::{Finalize, SpawnGroupData};
use super::super::species::Species;
use super::super::{Mob, MobCtx};
use super::silverfish::SilverfishGoal;
use super::zombie::sound;
use crate::entity::EntityRef;
use crate::entity::RemovalReason;
use crate::entity::ai::brain::Brain;
use crate::entity::ai::control::{JumpControl, MoveControl};
use crate::entity::ai::goal::GoalKind;
use crate::entity::ai::goal::combat::{MeleeAttackGoal, MeleeKind};
use crate::entity::ai::goal::look::{LookAtPlayerGoal, RandomLookAroundGoal};
use crate::entity::ai::goal::movement::{FloatGoal, RandomStrollGoal};
use crate::entity::ai::goal::target::{EntityClass, HurtByTargetGoal, NearestAttackableTargetGoal};
use crate::entity::ai::{AiCx, LivingFacts, MobAi};
use crate::entity::data::SynchedData;
use crate::entity::lightning::ThunderOutcome;
use crate::entity::physics::movement::Landing;
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::InteractionResult;
use crate::living::damage::{DamageSource, HurtOutcome};
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;

/// `Endermite`'s fields.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EndermiteData {
    /// `life` (saved as `Lifetime`).
    pub life: i32,
}

impl EndermiteData {
    /// `readAdditionalSaveData`'s species part: `Lifetime`.
    pub fn load(&mut self, nbt: &Compound) {
        self.life = nbt.int("Lifetime").unwrap_or(0);
    }

    /// `addAdditionalSaveData`'s species part: `Lifetime`.
    pub fn save(&self, out: &mut Compound) {
        out.insert("Lifetime", self.life);
    }
}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &["Lifetime"];

/// `MAX_LIFE`.
const MAX_LIFE: i32 = 2400;

/// `xpReward` of an endermite (a monster's 5 otherwise).
pub const fn xp_reward(species: &Species) -> Option<i32> {
    match species {
        Species::Endermite(_) => Some(3),
        _ => None,
    }
}

/// `Endermite.registerGoals` (see the module documentation).
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    let _ = type_id;
    // Every goal is built first; then they join the selector in
    // priority order.
    let swim_goal = FloatGoal::new(&mut ai.navigation);
    let climb_goal = GoalKind::Silverfish(SilverfishGoal::ClimbOnPowderSnow);
    let melee_goal = GoalKind::MeleeAttack(MeleeAttackGoal::new(MeleeKind::Plain, 1.0, false));
    let stroll_goal = GoalKind::RandomStroll(RandomStrollGoal::water_avoiding(1.0));
    let watch_goal = GoalKind::LookAtPlayer(LookAtPlayerGoal::new(EntityClass::Player, 8.0));
    let idle_goal = GoalKind::RandomLookAround(RandomLookAroundGoal::default());
    let retaliation = HurtByTargetGoal::new(Vec::new()).alert_others(Vec::new());
    let player_hunt = NearestAttackableTargetGoal::simple(EntityClass::Player, true);
    let behaviour = &mut ai.goals;
    behaviour.add(1, GoalKind::Float(swim_goal));
    behaviour.add(1, climb_goal);
    behaviour.add(2, melee_goal);
    behaviour.add(3, stroll_goal);
    behaviour.add(7, watch_goal);
    behaviour.add(8, idle_goal);
    let hunting = &mut ai.targets;
    hunting.add(1, GoalKind::HurtByTarget(retaliation));
    hunting.add(2, GoalKind::NearestAttackableTarget(player_hunt));
}

/// The constructor's species draws from `E` after the goals.
pub fn constructor_draws(ai: &mut MobAi, e: &mut JavaRandom) {
    let _ = (ai, e);
}

/// `finalizeSpawn`: the generic finalize until the kind has its own.
pub(crate) fn finalize(
    fin: &mut Finalize<'_, '_>,
    group: &mut SpawnGroupData,
    pos: Vec3,
    yaw: f32,
) {
    let _ = (pos, yaw);
    fin.generic(group);
}

/// The synched values the record decides.
pub fn sync_data(type_id: i32, data: &EndermiteData, synched: &mut SynchedData) {
    let _ = (type_id, data, synched);
}

/// `Endermite.checkEndermiteSpawnRules`: the silverfish's rule.
pub fn check_spawn_rules(
    world: &dyn BlockWorld,
    type_id: i32,
    reason: crate::hooks::SpawnReason,
    pos: plank_types::BlockPos,
    l: &mut dyn crate::loot::random::RandomSource,
) -> bool {
    let _ = l;
    super::silverfish::any_light_rule(world, type_id, reason, pos)
}

/// `customServerAiStep`.
pub fn custom_server_ai_step(cx: &mut AiCx<'_, '_>, brain: Option<&mut Brain>) {
    let _ = (cx, brain);
}

/// The species part of `aiStep` before `LivingEntity.aiStep`.
pub fn pre_ai_step(cx: &mut MobCtx<'_>) {
    let _ = cx;
}

/// The species part of `aiStep`: the lifetime, and the removal at 2400 (not while persistence
/// is required, which stops the count).
pub fn ai_step(cx: &mut MobCtx<'_>) {
    if cx.entity().is_none() {
        return;
    }
    let persistent = cx.mob().mob.persistence_required;
    let mut expired = false;
    if let Species::Endermite(data) = &mut cx.mob_mut().species {
        if !persistent {
            data.life += 1;
        }
        expired = data.life >= MAX_LIFE;
    }
    if expired {
        super::super::remove_mob(cx.world, cx.id, RemovalReason::Despawn);
    }
}

/// `Endermite.tick` before the living tick: `yBodyRot = getYRot()`.
pub fn pre_tick(cx: &mut MobCtx<'_>) -> bool {
    let yaw = cx.base().yaw;
    cx.mob_mut().mob.body.body_yaw = yaw;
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
        ambient: sound("minecraft:entity.endermite.ambient"),
        hurt: sound("minecraft:entity.endermite.hurt"),
        death: sound("minecraft:entity.endermite.death"),
        step: sound("minecraft:entity.endermite.step"),
    }
}

/// `getBaseExperienceReward`.
pub fn experience_reward(cx: &mut MobCtx<'_>) -> i32 {
    let reward = xp_reward(&cx.mob().species).unwrap_or(0);
    super::super::drops::mob_experience_reward(cx, reward)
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

/// Paper's pearl endermite: one at `feet` with the owner's rotation (reason `ENDER_PEARL`, not
/// finalized) when the level spawns monsters (both rules on and the difficulty not peaceful).
pub fn spawn_from_pearl(world: &mut dyn BlockWorld, feet: Vec3, yaw: f32, pitch: f32) {
    let rules = world.context_ref().rules;
    // `isSpawningMonsters` reads both rules as they are now, not the level's stored flag.
    if !(rules.spawn_mobs && rules.spawn_monsters)
        || world.context_ref().environment.difficulty == 0
    {
        return;
    }
    let Some(type_id) = crate::entity::types::type_id("minecraft:endermite") else {
        return;
    };
    let mut mob = super::super::spawn::create(world, type_id, feet);
    mob.base.yaw = yaw;
    mob.base.pitch = pitch;
    super::super::spawn::add_mob(world, mob, crate::hooks::SpawnReason::EnderPearl);
}
