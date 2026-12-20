//! `minecraft:elder_guardian` (M11c1 GS): a guardian ([`super::guardian`] holds what they
//! share) with health 80, speed 0.3, attack damage 8, a beam of 60 ticks that adds 2 magic
//! damage and keeps going within 3 blocks, a stroll interval of 400, its own sounds, and
//! persistence from its constructor.
//!
//! **The curse** ([`custom_server_ai_step`]): when `(tickCount + id) % 1200 == 0`, every
//! survival or adventure player within 50 blocks whose mining fatigue is missing, weaker than
//! amplifier 2 or ending within 1199 ticks gets mining fatigue III for 6000 ticks (the elder as
//! the source) and the game event 10 (`GUARDIAN_ELDER_EFFECT`; value 0 when the elder is
//! silent, 1 otherwise). Paper's `ElderGuardianAppearanceEvent` is not modelled (no hook).
//! Then, without a home, the elder makes its block its home with radius 16.

use plank_items::{ItemId, ItemStack};
use plank_types::{BlockPos, Vec3};

use super::super::sounds::MobSoundSet;
use super::super::spawn::{Finalize, SpawnGroupData};
use super::super::{Mob, MobCtx};
use super::guardian;
use crate::entity::EntityRef;
use crate::entity::ai::brain::Brain;
use crate::entity::ai::control::{JumpControl, MoveControl};
use crate::entity::ai::{AiCx, LivingFacts, MobAi};
use crate::entity::data::SynchedData;
use crate::entity::events::EntityEvent;
use crate::entity::lightning::ThunderOutcome;
use crate::entity::physics::movement::Landing;
use crate::entity::players::PlayerChange;
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::InteractionResult;
use crate::living::damage::{DamageSource, HurtOutcome};
use crate::living::effects::{INFINITE_DURATION, MobEffectInstance};
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;

/// `ElderGuardian`'s fields: the guardian's.
pub type ElderGuardianData = guardian::GuardianData;

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &[];

/// The curse's period in ticks.
pub const CURSE_PERIOD: i32 = 1200;
/// The curse's reach in blocks.
pub const CURSE_RADIUS: f64 = 50.0;
/// The curse's mining fatigue duration.
pub const CURSE_DURATION: i32 = 6000;
/// The curse's mining fatigue amplifier (level III).
pub const CURSE_AMPLIFIER: i32 = 2;
/// `EFFECT_DISPLAY_LIMIT`: a curse lasting longer than this is left alone.
pub const EFFECT_DISPLAY_LIMIT: i32 = 1200;
/// `ClientboundGameEventPacket.GUARDIAN_ELDER_EFFECT`.
pub const ELDER_EFFECT_GAME_EVENT: u8 = 10;
/// The home radius the elder takes.
const HOME_RADIUS: i32 = 16;

/// `registerGoals`: the guardian's.
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    guardian::register_goals(ai, type_id);
}

/// The constructor's draws from `E` after the goals: the guardian's.
pub fn constructor_draws(ai: &mut MobAi, e: &mut JavaRandom) {
    guardian::constructor_draws(ai, e);
}

/// `finalizeSpawn`: the generic one.
pub(crate) fn finalize(
    fin: &mut Finalize<'_, '_>,
    group: &mut SpawnGroupData,
    pos: Vec3,
    yaw: f32,
) {
    guardian::finalize(fin, group, pos, yaw);
}

/// The synched values the record decides.
pub fn sync_data(type_id: i32, data: &ElderGuardianData, synched: &mut SynchedData) {
    guardian::sync_data(type_id, data, synched);
}

/// The guardian's spawn rule.
pub fn check_spawn_rules(
    world: &dyn BlockWorld,
    type_id: i32,
    reason: crate::hooks::SpawnReason,
    pos: BlockPos,
    l: &mut dyn crate::loot::random::RandomSource,
) -> bool {
    guardian::check_spawn_rules(world, type_id, reason, pos, l)
}

/// `ElderGuardian.customServerAiStep`: the curse, then the home (see the module
/// documentation).
pub fn custom_server_ai_step(cx: &mut AiCx<'_, '_>, brain: Option<&mut Brain>) {
    guardian::custom_server_ai_step(cx, brain);
    let base = cx.mob.base();
    if base.tick_count.wrapping_add(cx.mob.id) % CURSE_PERIOD == 0 {
        curse(cx.mob);
    }
    if cx.mob.entity().is_none() {
        return;
    }
    if cx.mob.mob().mob.home.is_none() {
        let block = cx.mob.base().block_pos();
        cx.mob.mob_mut().mob.home = Some((block, HOME_RADIUS));
    }
}

/// Whether a player's mining fatigue `(amplifier, duration)` lets the curse through: missing,
/// weaker, or ending within `EFFECT_DISPLAY_LIMIT − 1` ticks (an infinite one never ends).
pub fn curse_applies(current: Option<(i32, i32)>) -> bool {
    current.is_none_or(|(amplifier, duration)| {
        amplifier < CURSE_AMPLIFIER
            || (duration != INFINITE_DURATION && duration < EFFECT_DISPLAY_LIMIT)
    })
}

/// `MobEffectUtil.addEffectToPlayersAround` with the curse, then the game event to each
/// player it reached.
pub fn curse(cx: &mut MobCtx<'_>) {
    let Some(fatigue) = plank_data::effects::mob_effect_id("minecraft:mining_fatigue") else {
        return;
    };
    let fatigue = u32::from(fatigue);
    let pos = cx.base().pos;
    let silent = cx.base().silent;
    let candidates: Vec<i32> = cx
        .world
        .players()
        .iter()
        .filter(|player| {
            matches!(
                player.game_mode,
                plank_types::GameMode::Survival | plank_types::GameMode::Adventure
            ) && {
                let (dx, dy, dz) = (
                    player.feet.x - pos.x,
                    player.feet.y - pos.y,
                    player.feet.z - pos.z,
                );
                dx * dx + dy * dy + dz * dz < CURSE_RADIUS * CURSE_RADIUS
            }
        })
        .map(|player| player.entity_id)
        .collect();
    let affected: Vec<i32> = candidates
        .into_iter()
        // `addEffectToPlayersAround`: the curse never reaches the elder's allies.
        .filter(|&player| {
            !crate::combat::sweep::is_allied_ref(
                cx.world.as_dyn(),
                EntityRef::Stored(cx.id),
                EntityRef::Player(player),
            )
        })
        .filter(|&player| {
            let current = cx.players.living(player).and_then(|living| {
                living
                    .effect_levels
                    .iter()
                    .find(|(effect, _, _)| *effect == fatigue)
                    .map(|&(_, amplifier, duration)| (amplifier, duration))
            });
            curse_applies(current)
        })
        .collect();
    let source = Some(EntityRef::Stored(cx.id));
    for &player in &affected {
        let effect = MobEffectInstance::new(fatigue, CURSE_DURATION, CURSE_AMPLIFIER);
        cx.players.apply(
            &mut *cx.world,
            player,
            PlayerChange::AddEffect { effect, source },
        );
    }
    let value = if silent { 0.0 } else { 1.0 };
    for player in affected {
        cx.world
            .context()
            .events
            .entities
            .push(EntityEvent::GameEventTo {
                player,
                event: ELDER_EFFECT_GAME_EVENT,
                value,
            });
    }
}

/// The guardian's `aiStep` part before `LivingEntity.aiStep`.
pub fn pre_ai_step(cx: &mut MobCtx<'_>) {
    guardian::pre_ai_step(cx);
}

/// The species part of `aiStep`.
pub fn ai_step(cx: &mut MobCtx<'_>) {
    guardian::ai_step(cx);
}

/// The species part of `tick` before the living tick: `true` when the mob left the level.
pub fn pre_tick(cx: &mut MobCtx<'_>) -> bool {
    guardian::pre_tick(cx)
}

/// The species part of `tick` after the living tick.
pub fn post_tick(cx: &mut MobCtx<'_>) {
    guardian::post_tick(cx);
}

/// The species part of `actuallyHurt` after a hurt.
pub fn on_hurt(cx: &mut MobCtx<'_>, source: &DamageSource, outcome: &HurtOutcome) {
    guardian::on_hurt(cx, source, outcome);
}

/// The species part of `hurtServer` after the living one.
pub fn after_hurt(cx: &mut MobCtx<'_>, source: &DamageSource, outcome: &HurtOutcome) {
    guardian::after_hurt(cx, source, outcome);
}

/// The guardian's spikes and stroll trigger.
pub fn before_hurt(
    world: &mut dyn BlockWorld,
    id: i32,
    source: &DamageSource,
    amount: f32,
) -> Option<HurtOutcome> {
    guardian::before_hurt(world, id, source, amount)
}

/// `mobInteract`.
pub fn interact(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    guardian::interact(cx, player, hand)
}

/// The elder's sounds (water and land forms).
pub fn sounds(mob: &Mob, type_id: i32) -> MobSoundSet {
    guardian::sounds(mob, type_id)
}

/// `getBaseExperienceReward`: the guardian's 10.
pub fn experience_reward(cx: &mut MobCtx<'_>) -> i32 {
    guardian::experience_reward(cx)
}

/// `getMaxHeadYRot`.
pub fn max_head_yaw(mob: &Mob) -> f32 {
    guardian::max_head_yaw(mob)
}

/// `performRangedAttack(target, power)`.
pub fn perform_ranged_attack(cx: &mut AiCx<'_, '_>, target: EntityRef, power: f32) {
    guardian::perform_ranged_attack(cx, target, power);
}

/// The species' own move control through the shared hook (the guardian's runs from the mob
/// tick).
pub fn move_control_tick(
    cx: &mut MobCtx<'_>,
    moves: &mut MoveControl,
    jump: &mut JumpControl,
    nav_done: bool,
) -> bool {
    guardian::move_control_tick(cx, moves, jump, nav_done)
}

/// `isFood`.
pub fn is_food(item: ItemId) -> bool {
    guardian::is_food(item)
}

/// `canAttack(target)`.
pub fn can_attack(cx: &MobCtx<'_>, target: &LivingFacts) -> bool {
    guardian::can_attack(cx, target)
}

/// `canUseNonMeleeWeapon(stack)`.
pub fn can_use_non_melee_weapon(stack: &ItemStack) -> bool {
    guardian::can_use_non_melee_weapon(stack)
}

/// `thunderHit`: the base `Entity.thunderHit`.
pub fn thunder_hit(cx: &mut MobCtx<'_>, bolt: i32) -> ThunderOutcome {
    guardian::thunder_hit(cx, bolt)
}

/// `killedEntity` with this mob as the killer: whether the victim's death drops go on.
pub fn killed_entity(cx: &mut MobCtx<'_>, victim: i32, source: &DamageSource) -> bool {
    guardian::killed_entity(cx, victim, source)
}

/// Whether the kind replaces the ground `travel`.
pub fn overrides_travel(mob: &Mob) -> bool {
    guardian::overrides_travel(mob)
}

/// The kind's own `travel` of the stored mob `id`.
pub fn travel(world: &mut dyn BlockWorld, id: i32) -> Option<Landing> {
    guardian::travel(world, id)
}

/// `canStandOnFluid(fluid)`.
pub fn can_stand_on_fluid(mob: &Mob, fluid_state: u16) -> bool {
    guardian::can_stand_on_fluid(mob, fluid_state)
}

/// `isSensitiveToWater`'s damage at the tail of `aiStep`.
pub fn hurt_by_water(cx: &mut MobCtx<'_>) {
    guardian::hurt_by_water(cx);
}

/// The kind's part of `setTarget` once the target changed.
pub fn on_target_set(cx: &mut MobCtx<'_>) {
    guardian::on_target_set(cx);
}

/// The kind's part of `remove`, before the record leaves.
pub fn before_remove(world: &mut dyn BlockWorld, id: i32) {
    guardian::before_remove(world, id);
}

/// `removeWhenFarAway`: `None` keeps the shared rule (the constructor's persistence keeps
/// the elder).
pub fn remove_when_far_away(
    species: &crate::entity::mob::species::Species,
    named: bool,
) -> Option<bool> {
    guardian::remove_when_far_away(species, named)
}
