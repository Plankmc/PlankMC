//! `minecraft:zombie_nautilus` (M11d NT, the M11c1 stub completed): the hostile nautilus.
//!
//! **Record** ([`ZombieNautilusData`]): the shared nautilus base ([`NautilusBase`]) and the
//! `variant` key (a `minecraft:zombie_nautilus_variant` registry name; `temperate` by
//! default).
//!
//! **Synched** ([`sync_data`]): `DASH` from the base and `DATA_VARIANT_ID` (the registry id,
//! unset for the default).
//!
//! **Spawn** ([`finalize`]): the variant by the spawn conditions from `L`, then the brain's
//! attack target cooldown from `L`, then the ageable and `Mob` parts. No spawn placement is
//! registered for it: it appears as a drowned's jockey or from a spawner.
//!
//! **Behaviour**: the hostile brain, the shared tameable base's interaction and riding, and
//! the drowned jockey in [`super::drowned`].

use plank_items::ItemId;
use plank_nbt::Compound;
use plank_types::Vec3;

use super::abstract_nautilus::{self, NautilusBase};
use super::super::sounds::MobSoundSet;
use super::super::spawn::{Finalize, SpawnGroupData};
use super::super::species::Species;
use super::super::{Mob, MobCtx};
use crate::entity::EntityRef;
use crate::entity::ai::{AiCx, LivingFacts, MobAi};
use crate::entity::data::{DataValue, SynchedData, index};
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::InteractionResult;
use crate::loot::random::RandomSource;
use crate::world::BlockWorld;

/// The `minecraft:zombie_nautilus_variant` registry.
pub const VARIANT_REGISTRY: &str = "minecraft:zombie_nautilus_variant";
/// `ZombieNautilusVariants.DEFAULT`: the temperate fallback.
pub const DEFAULT_VARIANT: &str = "minecraft:temperate";
/// The warm (coral) variant.
pub const WARM_VARIANT: &str = "minecraft:warm";

/// `ZombieNautilus`'s fields.
#[derive(Debug, Clone, PartialEq)]
pub struct ZombieNautilusData {
    /// `AbstractNautilus`'s shared state.
    pub base: NautilusBase,
    /// `variant`: a `minecraft:zombie_nautilus_variant` registry name.
    pub variant: &'static str,
}

impl Default for ZombieNautilusData {
    fn default() -> Self {
        Self {
            base: NautilusBase::default(),
            variant: DEFAULT_VARIANT,
        }
    }
}

impl ZombieNautilusData {
    /// `readAdditionalSaveData`: the shared base and the `variant` key (an unknown name keeps
    /// the current variant, as the codec's registry holder read does).
    pub fn load(&mut self, nbt: &Compound) {
        self.base.load(nbt);
        let Some(name) = nbt.string("variant") else {
            return;
        };
        let name = if name.contains(':') {
            name.to_owned()
        } else {
            format!("minecraft:{name}")
        };
        if let Some(found) = plank_data::registry::synced_registry(VARIANT_REGISTRY).and_then(
            |registry| {
                registry
                    .entries
                    .iter()
                    .find(|entry| **entry == name.as_str())
            },
        ) {
            self.variant = found;
        }
    }

    /// `addAdditionalSaveData`: the shared base and `variant`.
    pub fn save(&self, out: &mut Compound) {
        self.base.save(out);
        out.insert(
            "variant",
            plank_nbt::Tag::String(self.variant.to_owned()),
        );
    }
}

/// The NBT keys the kind's codec owns: the shared base's and the variant.
pub const KEYS: &[&str] = &["Owner", "Sitting", "variant"];

/// `registerGoals` (the brain of a brain mob).
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    super::nautilus::ai::register_zombie_goals(ai, type_id);
}

/// The constructor's species draws from `E` after the goals.
pub fn constructor_draws(ai: &mut MobAi, e: &mut crate::util::java_random::JavaRandom) {
    let _ = (ai, e);
}

/// `finalizeSpawn`: the variant from `L`, then the shared base's finalize.
pub(crate) fn finalize(
    fin: &mut Finalize<'_, '_>,
    group: &mut SpawnGroupData,
    pos: Vec3,
    yaw: f32,
) {
    let _ = yaw;
    let block = crate::entity::ai::goal::target::block_of(pos);
    let moon_brightness = fin.world.context_ref().environment.moon_brightness;
    let biome_id = crate::environment::biome_zoom::biome_at(&*fin.world, block);
    let biome = plank_data::registry::synced_registry("minecraft:worldgen/biome")
        .and_then(|registry| registry.entry(biome_id))
        .unwrap_or("minecraft:plains");
    let context = super::super::variant::VariantContext {
        biome,
        structure: None,
        moon_brightness,
    };
    let variant = super::super::variant::pick(VARIANT_REGISTRY, &context, fin.l())
        .unwrap_or(DEFAULT_VARIANT);
    if let Species::ZombieNautilus(data) = &mut fin.mob.species {
        data.variant = variant;
    }
    abstract_nautilus::finalize(fin, group);
}

/// The synched values the record decides.
pub fn sync_data(type_id: i32, data: &ZombieNautilusData, synched: &mut SynchedData) {
    abstract_nautilus::sync_data(type_id, &data.base, synched);
    if let Some(slot) = index(type_id, "DATA_VARIANT_ID") {
        if data.variant == DEFAULT_VARIANT {
            synched.reset(slot);
        } else {
            match plank_data::registry::synced_registry(VARIANT_REGISTRY)
                .and_then(|registry| registry.id_of(data.variant))
            {
                Some(id) => synched.set(slot, DataValue::Encoded(super::cat::varint(id))),
                None => synched.reset(slot),
            }
        }
    }
}

/// The type's spawn rule: no placement is registered for the zombie nautilus (it is a
/// jockey), so a natural spawn is refused.
pub fn check_spawn_rules(
    world: &dyn BlockWorld,
    type_id: i32,
    reason: crate::hooks::SpawnReason,
    pos: plank_types::BlockPos,
    l: &mut dyn RandomSource,
) -> bool {
    let _ = (world, type_id, reason, pos, l);
    false
}

/// `customServerAiStep`: the brain tick, then the activity update.
pub fn custom_server_ai_step(
    cx: &mut AiCx<'_, '_>,
    brain: Option<&mut crate::entity::ai::brain::Brain>,
) {
    if let Some(brain) = brain {
        brain.tick(cx);
        super::nautilus::ai::update_zombie_activity(brain);
    }
    // `AbstractNautilus.customServerAiStep`'s checkRestriction after the brain.
    abstract_nautilus::check_restriction(&mut *cx.mob);
}

/// The species part of `aiStep` before `LivingEntity.aiStep`.
pub fn pre_ai_step(cx: &mut MobCtx<'_>) {
    let _ = cx;
}

/// The species part of `aiStep`.
pub fn ai_step(cx: &mut MobCtx<'_>) {
    let _ = cx;
}

/// The species part of `tick` before the living tick: remember the fluid state for the
/// ridden speed.
pub fn pre_tick(cx: &mut MobCtx<'_>) -> bool {
    abstract_nautilus::pre_tick(cx);
    false
}

/// The species part of `tick` after the living tick: the dash timers and the rider effect.
pub fn post_tick(cx: &mut MobCtx<'_>) {
    abstract_nautilus::post_tick(cx);
}

/// The species part of `actuallyHurt` after a hurt.
pub fn on_hurt(
    cx: &mut MobCtx<'_>,
    source: &crate::living::damage::DamageSource,
    outcome: &crate::living::damage::HurtOutcome,
) {
    let _ = (cx, source, outcome);
}

/// The species part of `hurtServer` after the living one: an attacker is an anger target.
pub fn after_hurt(
    cx: &mut MobCtx<'_>,
    source: &crate::living::damage::DamageSource,
    outcome: &crate::living::damage::HurtOutcome,
) {
    if outcome.hurt {
        abstract_nautilus::anger_at_attacker(cx, source);
    }
}

/// The species part of `hurtServer` before the living one: `Some` answers the hurt.
pub fn before_hurt(
    world: &mut dyn BlockWorld,
    id: i32,
    source: &crate::living::damage::DamageSource,
    amount: f32,
) -> Option<crate::living::damage::HurtOutcome> {
    let _ = (world, id, source, amount);
    None
}

/// `mobInteract`: the shared nautilus interaction.
pub fn interact(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    abstract_nautilus::interact(cx, player, hand)
}

/// The mob's sound events.
pub fn sounds(mob: &Mob, type_id: i32) -> MobSoundSet {
    let _ = type_id;
    abstract_nautilus::sounds(mob, true)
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

/// The species' own move control: whether it ran instead of the default one.
pub fn move_control_tick(
    cx: &mut MobCtx<'_>,
    moves: &mut crate::entity::ai::control::MoveControl,
    jump: &mut crate::entity::ai::control::JumpControl,
    nav_done: bool,
) -> bool {
    let _ = (cx, moves, jump, nav_done);
    false
}

/// `isFood`: the shared nautilus food.
pub fn is_food(item: ItemId) -> bool {
    abstract_nautilus::is_food(item)
}

/// `canAttack(target)`.
pub fn can_attack(cx: &MobCtx<'_>, target: &LivingFacts) -> bool {
    crate::entity::ai::targeting::can_attack(cx, target)
}

/// `canUseNonMeleeWeapon(stack)`.
pub fn can_use_non_melee_weapon(stack: &plank_items::ItemStack) -> bool {
    let _ = stack;
    false
}

/// `thunderHit`: the base `Entity.thunderHit`.
pub fn thunder_hit(
    cx: &mut MobCtx<'_>,
    bolt: i32,
) -> crate::entity::lightning::ThunderOutcome {
    let _ = (cx, bolt);
    crate::entity::lightning::ThunderOutcome::Base
}

/// `killedEntity` with this mob as the killer: whether the victim's death drops go on.
pub fn killed_entity(
    cx: &mut MobCtx<'_>,
    victim: i32,
    source: &crate::living::damage::DamageSource,
) -> bool {
    let _ = (cx, victim, source);
    true
}

/// Whether the kind replaces the ground `travel` (no: the water travel is the living
/// travel's nautilus swim).
pub fn overrides_travel(mob: &Mob) -> bool {
    let _ = mob;
    false
}

/// The kind's own `travel` of the stored mob `id`; the landing with a fall it made.
pub fn travel(
    world: &mut dyn BlockWorld,
    id: i32,
) -> Option<crate::entity::physics::movement::Landing> {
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

/// `removeWhenFarAway`: always, like the abstract nautilus.
pub fn remove_when_far_away(
    _species: &Species,
    _named: bool,
) -> Option<bool> {
    Some(true)
}

/// `getControllingPassenger`'s player gate: a saddled zombie nautilus (the same abstract base).
pub fn player_controls(mob: &Mob) -> bool {
    super::super::saddle::is_saddled(mob)
}

/// `getRiddenInput`: the shared nautilus steering.
pub fn ridden_input(
    mob: &Mob,
    input: crate::entity::riding::RideInput,
    game_time: i64,
) -> Vec3 {
    abstract_nautilus::ridden_input(mob, input, game_time)
}

/// `getRiddenSpeed`: the shared nautilus speed.
pub fn ridden_speed(mob: &Mob, rider_sprinting: bool) -> f32 {
    let _ = rider_sprinting;
    abstract_nautilus::ridden_speed(mob)
}

/// `tickRidden`: the shared nautilus rotation and dash.
pub fn tick_ridden(cx: &mut MobCtx<'_>, rider: i32, input: Vec3) {
    abstract_nautilus::tick_ridden(cx, rider, input);
}

/// `canJump`: saddled.
pub fn can_jump(mob: &Mob) -> bool {
    abstract_nautilus::can_jump(mob)
}

/// `onPlayerJump`: the shared dash charge.
pub fn on_player_jump(cx: &mut MobCtx<'_>, power: i32) {
    abstract_nautilus::on_player_jump(cx, power);
}

/// `handleStartJump`: the shared dash start.
pub fn handle_start_jump(cx: &mut MobCtx<'_>, scale: f32) {
    abstract_nautilus::handle_start_jump(cx, scale);
}

/// `handleStopJump`: nothing.
pub fn handle_stop_jump(cx: &mut MobCtx<'_>) {
    abstract_nautilus::handle_stop_jump(cx);
}
