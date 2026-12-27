//! `minecraft:magma_cube` (M11c1 CU): a slime-like `AbstractCubeMob` that shares the slime's
//! goals, hopping, squish, touch and split code ([`super::slime`]) and differs in these ways.
//!
//! * **Size**: the spawn roll is the slime's (1, 2 or 4, from `L`); the attack damage attribute
//!   is the size, the armor 3 × the size, the experience reward the size.
//! * **Touch**: it hurts at any size (`canDealDamage` is `isEffectiveAi`) by its attack damage
//!   plus 2.
//! * **Movement**: its jump delay is four times the slime's, the jump itself adds a tenth of
//!   the size ([`super::slime::jump_from_ground`]), in lava it swims up at `0.22 + 0.05 × size`
//!   ([`lava_swim_speed`]), the squish target decays by 0.9 instead of 0.6.
//! * **Spawn rule**: anything but peaceful (no floor or light check; the nether placement is the
//!   caller's).
//! * **Sounds**: its own hurt, death, squish and jump sounds (the jump has no small variant).
//!
//! Known differences: it is not marked fire immune on the entity but through its type
//! (`isOnFire` is not overridden), so it stays unburnt like every fire-immune type.
use plank_items::{ItemId, ItemStack};
use plank_nbt::Compound;
use plank_types::Vec3;

use super::super::sounds::MobSoundSet;
use super::super::spawn::{Finalize, SpawnGroupData};
use super::super::species::SlimeData;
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

/// `MagmaCube`'s fields.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MagmaCubeData {
    /// The `AbstractCubeMob` fields.
    pub cube: SlimeData,
}

impl MagmaCubeData {
    /// `readAdditionalSaveData`'s species part: the cube's keys.
    pub fn load(&mut self, nbt: &Compound) {
        self.cube.load(nbt);
    }

    /// `addAdditionalSaveData`'s species part: the cube's keys.
    pub fn save(&self, out: &mut Compound) {
        self.cube.save(out);
    }
}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &[];

/// `registerGoals` (or the brain of a brain mob).
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    super::slime::register_goals(ai, type_id);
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
    // `MagmaCube.finalizeSpawn`: a group that never spawns babies, `Mob`'s part, the spawn size.
    fin.slime(group);
}

/// The synched values the record decides.
pub fn sync_data(type_id: i32, data: &MagmaCubeData, synched: &mut SynchedData) {
    super::slime::sync_data(type_id, &data.cube, synched);
}

/// The type's spawn rule (`checkMagmaCubeSpawnRules`).
pub fn check_spawn_rules(
    world: &dyn BlockWorld,
    type_id: i32,
    reason: crate::hooks::SpawnReason,
    pos: plank_types::BlockPos,
    l: &mut dyn crate::loot::random::RandomSource,
) -> bool {
    // `checkMagmaCubeSpawnRules`: only the difficulty.
    let _ = (type_id, reason, pos, l);
    world.context_ref().environment.difficulty != 0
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
    super::slime::ai_step(cx);
}

/// The species part of `tick` before the living tick: `true` when the mob left the level.
pub fn pre_tick(cx: &mut MobCtx<'_>) -> bool {
    super::slime::before_tick(cx.world, cx.id);
    false
}

/// The species part of `tick` after the living tick.
pub fn post_tick(cx: &mut MobCtx<'_>) {
    super::slime::after_tick(cx.world, cx.players, cx.id);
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
    let _ = type_id;
    let tiny = mob.species.cube().is_none_or(SlimeData::is_tiny);
    let (hurt, death) = if tiny {
        (
            "minecraft:entity.magma_cube.hurt_small",
            "minecraft:entity.magma_cube.death_small",
        )
    } else {
        (
            "minecraft:entity.magma_cube.hurt",
            "minecraft:entity.magma_cube.death",
        )
    };
    MobSoundSet {
        ambient: None,
        hurt: super::super::sounds::sound_id(hurt),
        death: super::super::sounds::sound_id(death),
        step: None,
    }
}

/// `getBaseExperienceReward`.
pub fn experience_reward(cx: &mut MobCtx<'_>) -> i32 {
    let size = super::slime::xp_reward(&cx.mob().species).unwrap_or(0);
    super::super::drops::mob_experience_reward(cx, size)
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
    let _ = nav_done;
    super::slime::move_control_tick(cx, moves, jump);
    true
}

/// `MagmaCube.jumpInLiquid` in lava: the vertical motion becomes `0.22 + 0.05 × size` (the
/// float arithmetic of the source).
pub fn lava_swim_speed(size: i32) -> f64 {
    #[allow(clippy::cast_precision_loss, reason = "a size of at most 127")]
    let speed = 0.22_f32 + size as f32 * 0.05_f32;
    f64::from(speed)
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
