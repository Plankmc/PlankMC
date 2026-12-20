//! `minecraft:zoglin` (M11c1 HG): its brain, the hoglin base hit and the hooks.
//!
//! **Brain.** Sensors, in order: nearest living entities, nearest players. CORE (0, 1): look
//! at the target (45..90), move to the walk target (150..250). IDLE (10..12): start attacking
//! the nearest visible living entity that is no zoglin, no creeper and attackable
//! (`Sensor.isEntityAttackable`), look at a living entity within 8 every 30..60 ticks, the
//! hoglin's idle movements. FIGHT (an attack target; erased on stop; 10..13): walk to the
//! target (1.0), melee every 40 ticks (an adult) or 15 (a baby), stop attacking an invalid
//! target. After each brain tick the activity is the first valid of FIGHT and IDLE; entering
//! FIGHT plays `entity.zoglin.angry` (voice pitch from `E`); the aggressive flag and the
//! target follow the attack target.
//!
//! **Hits**: attack animation 10 ticks, entity event 4, `entity.zoglin.attack`, then the hoglin
//! base hit ([`super::hoglin::hurt_and_throw_target`]). **Hurt** by a living entity it can
//! attack, not much further (4 blocks) than its target: that entity becomes its attack target
//! for 200 ticks (the "can't reach" memory erased; through the AI inbox while its own AI is
//! out).
//!
//! **Other.** Health 40, speed 0.3, attack 6, knockback resistance 0.6, attack knockback 1;
//! `IsBaby` (synched `DATA_BABY_ID`): a fifth of the finalized zoglins (`L`), 0.75 × 0.85,
//! attack 0.5 (a zoglin made an adult again keeps it, as in vanilla). No spawn rule of its
//! own (none registered). Ambient sound: angry with an attack target. A zoglin never breeds.

use plank_items::{ItemId, ItemStack};
use plank_nbt::Compound;
use plank_types::Vec3;

use super::super::sounds::{MobSoundSet, sound_id};
use super::super::spawn::{Finalize, SpawnGroupData};
use super::super::species::Species;
use super::super::{Mob, MobCtx};
use super::hoglin::{
    ATTACK_ANIMATION_DURATION, ATTACK_EVENT, BABY_ATTACK_DAMAGE, BABY_CHANCE, Own,
    hurt_and_throw_target, idle_movement, make_sound, sync_brain_target, with_own,
};
use crate::attribute::definitions::names;
use crate::entity::EntityRef;
use crate::entity::ai::brain::activity::{Activity, ActivitySpec};
use crate::entity::ai::brain::behaviors::combat::{
    MeleeAttack, MeleeCondition, SetWalkTargetFromAttackTargetIfTargetOutOfReach, StartAttacking,
    StopAttackingIfTargetInvalid, TargetFinder,
};
use crate::entity::ai::brain::behaviors::look::{LookAtTargetSink, SetEntityLookTargetSometimes};
use crate::entity::ai::brain::behaviors::memory_ops::other_target_much_further_away;
use crate::entity::ai::brain::behaviors::walk::MoveToTargetSink;
use crate::entity::ai::brain::memory::{Memories, MemoryId, MemoryStatus, MemoryValue};
use crate::entity::ai::brain::sensor::SensorKind;
use crate::entity::ai::brain::sensors::players::is_entity_attackable;
use crate::entity::ai::brain::{Brain, BrainSpec};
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

/// `Zoglin`'s fields.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ZoglinData {
    /// `DATA_BABY_ID` (saved `IsBaby`).
    pub baby: bool,
    /// `attackAnimationRemainingTicks`.
    pub attack_animation_remaining_ticks: i32,
}

impl ZoglinData {
    /// `readAdditionalSaveData`'s species part (`setBaby`; the baby's attack damage comes
    /// back with the saved attributes).
    pub fn load(&mut self, nbt: &Compound) {
        self.baby = nbt.boolean("IsBaby").unwrap_or(false);
    }

    /// `addAdditionalSaveData`'s species part.
    pub fn save(&self, out: &mut Compound) {
        out.insert("IsBaby", self.baby);
    }
}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &["IsBaby"];

/// `Zoglin`'s attack target time to live (`ATTACK_DURATION`).
const ATTACK_DURATION: i64 = 200;
/// The sensors, in list order.
const SENSORS: &[SensorKind] = &[
    SensorKind::NearestLivingEntities,
    SensorKind::NearestPlayers,
];

/// The brain spec of a zoglin (see the module documentation).
pub fn brain_spec() -> BrainSpec {
    let core = ActivitySpec::from_priority(
        Activity::Core,
        0,
        vec![
            LookAtTargetSink::node(45, 90),
            MoveToTargetSink::node(150, 250),
        ],
    );
    let idle = ActivitySpec::from_priority(
        Activity::Idle,
        10,
        vec![
            StartAttacking::node(TargetFinder(find_nearest_valid_attack_target)),
            SetEntityLookTargetSometimes::node(None, 8.0, (30, 60)),
            idle_movement(),
        ],
    );
    let fight = ActivitySpec::from_priority(
        Activity::Fight,
        10,
        vec![
            SetWalkTargetFromAttackTargetIfTargetOutOfReach::node(1.0),
            MeleeAttack::node_if(MeleeCondition(adult), 40),
            MeleeAttack::node_if(MeleeCondition(baby), 15),
            StopAttackingIfTargetInvalid::node(),
        ],
    )
    .with_requirements(vec![(MemoryId::AttackTarget, MemoryStatus::ValuePresent)])
    .with_erase_on_stop(vec![MemoryId::AttackTarget]);
    BrainSpec {
        sensors: SENSORS,
        activities: vec![core, idle, fight],
        core: Activity::Core,
        default: Activity::Idle,
    }
}

fn adult(cx: &mut AiCx<'_, '_>) -> bool {
    !cx.mob.mob().is_baby()
}

fn baby(cx: &mut AiCx<'_, '_>) -> bool {
    cx.mob.mob().is_baby()
}

/// `Zoglin.findNearestValidAttackTarget`: the nearest visible living entity that is no
/// zoglin and no creeper and that the zoglin may attack (the type test first, then
/// `isEntityAttackable`, then the visibility test, nearest first).
fn find_nearest_valid_attack_target(
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
) -> Option<EntityRef> {
    let Some(MemoryValue::Visible(visible)) = memories.get(MemoryId::NearestVisibleLivingEntities)
    else {
        return None;
    };
    let candidates = visible.entities.clone();
    let (zoglin, creeper) = (
        crate::entity::types::type_id("minecraft:zoglin"),
        crate::entity::types::type_id("minecraft:creeper"),
    );
    let attack_target = memories.entity(MemoryId::AttackTarget);
    for entity in candidates {
        let Some(facts) = cx.mob.living(entity) else {
            continue;
        };
        if Some(facts.type_id) == zoglin || Some(facts.type_id) == creeper {
            continue;
        }
        if !is_entity_attackable(cx.mob, cx.sensing, attack_target, &facts) {
            continue;
        }
        if memories.contains_visible(cx, entity) {
            return Some(entity);
        }
    }
    None
}

/// `registerGoals` of a fresh zoglin: its brain (the sensor delays are drawn by the shared
/// constructor).
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    let _ = type_id;
    ai.brain = Some(Box::new(Brain::new(&brain_spec(), &mut JavaRandom::new(0))));
}

/// The constructor's species draws from `E` after the goals: none.
pub fn constructor_draws(ai: &mut MobAi, e: &mut JavaRandom) {
    let _ = (ai, e);
}

fn data_mut<'a>(cx: &'a mut MobCtx<'_>) -> Option<&'a mut ZoglinData> {
    match &mut cx.mob_mut().species {
        Species::Zoglin(data) => Some(data),
        _ => None,
    }
}

/// `Zoglin.setBaby(baby)` on a record: the flag, and a baby's attack damage.
pub fn set_baby(mob: &mut Mob, baby: bool) {
    if let Species::Zoglin(data) = &mut mob.species {
        data.baby = baby;
        if baby {
            mob.living
                .attributes
                .set_base(names::ATTACK_DAMAGE, BABY_ATTACK_DAMAGE);
        }
    }
}

/// `finalizeSpawn`: a baby a fifth of the time (`L`), then `Mob`'s part.
pub(crate) fn finalize(
    fin: &mut Finalize<'_, '_>,
    group: &mut SpawnGroupData,
    pos: Vec3,
    yaw: f32,
) {
    let _ = (pos, yaw, group);
    if fin.l().next_float() < BABY_CHANCE {
        set_baby(fin.mob, true);
    }
    fin.mob_part();
}

/// The synched values the record decides (the baby flag is the shared `DATA_BABY_ID`).
pub fn sync_data(type_id: i32, data: &ZoglinData, synched: &mut SynchedData) {
    let _ = (type_id, data, synched);
}

/// The type's spawn rule: none registered (`SpawnPlacements` lets it spawn).
pub fn check_spawn_rules(
    world: &dyn BlockWorld,
    type_id: i32,
    reason: crate::hooks::SpawnReason,
    pos: plank_types::BlockPos,
    l: &mut dyn crate::loot::random::RandomSource,
) -> bool {
    let _ = (world, type_id, reason, pos, l);
    true
}

/// `customServerAiStep`: the brain tick, then `updateActivity`.
pub fn custom_server_ai_step(cx: &mut AiCx<'_, '_>, brain: Option<&mut Brain>) {
    let Some(brain) = brain else {
        return;
    };
    brain.tick(cx);
    let old = brain.active_non_core();
    brain.set_active_activity_to_first_valid(&[Activity::Fight, Activity::Idle]);
    let new = brain.active_non_core();
    if new == Some(Activity::Fight) && old != Some(Activity::Fight) {
        make_sound(cx.mob, "minecraft:entity.zoglin.angry");
    }
    sync_brain_target(cx.mob, &brain.memories);
}

/// `Zoglin.doHurtTarget` (see the module documentation).
pub fn do_hurt_target(cx: &mut MobCtx<'_>, target: EntityRef) -> bool {
    if cx.living(target).is_none() {
        return false;
    }
    if let Some(data) = data_mut(cx) {
        data.attack_animation_remaining_ticks = ATTACK_ANIMATION_DURATION;
    }
    cx.entity_event(ATTACK_EVENT);
    make_sound(cx, "minecraft:entity.zoglin.attack");
    hurt_and_throw_target(cx, target)
}

/// The species part of `aiStep` before `LivingEntity.aiStep`: the attack animation counts
/// down.
pub fn pre_ai_step(cx: &mut MobCtx<'_>) {
    if let Some(data) = data_mut(cx)
        && data.attack_animation_remaining_ticks > 0
    {
        data.attack_animation_remaining_ticks -= 1;
    }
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

/// `Zoglin.hurtServer`'s part after the living one (see the module documentation).
pub fn after_hurt(cx: &mut MobCtx<'_>, source: &DamageSource, outcome: &HurtOutcome) {
    let Some(attacker) = hurt_attacker(cx, source, outcome) else {
        return;
    };
    with_own(cx, |cx, own| {
        let body = cx.base().pos;
        let current = own.entity(cx, MemoryId::AttackTarget);
        if !other_target_much_further_away(cx, body, current, attacker, 4.0) {
            set_attack_target(cx, own, attacker);
        }
    });
}

/// The attacker worth striking back at after a hurt: the hurt must have gone
/// through, have a causing entity, and that entity must be attackable.
fn hurt_attacker(
    cx: &mut MobCtx<'_>,
    source: &DamageSource,
    outcome: &HurtOutcome,
) -> Option<EntityRef> {
    if !outcome.hurt {
        return None;
    }
    let attacker = source.causing?;
    let facts = cx.living(attacker)?;
    super::can_attack(cx, &facts).then_some(attacker)
}

/// `Zoglin.setAttackTarget`.
fn set_attack_target(cx: &mut MobCtx<'_>, own: &mut Own<'_>, target: EntityRef) {
    own.erase(cx, MemoryId::CantReachWalkTargetSince);
    own.set(
        cx,
        MemoryId::AttackTarget,
        MemoryValue::Entity(target),
        ATTACK_DURATION,
    );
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

/// The mob's sound events: the ambient sound is angry with an attack target (the brain's,
/// mirrored in the mob's target).
pub fn sounds(mob: &Mob, type_id: i32) -> MobSoundSet {
    let _ = type_id;
    MobSoundSet {
        ambient: sound_id(if mob.mob.target.is_some() {
            "minecraft:entity.zoglin.angry"
        } else {
            "minecraft:entity.zoglin.ambient"
        }),
        hurt: sound_id("minecraft:entity.zoglin.hurt"),
        death: sound_id("minecraft:entity.zoglin.death"),
        step: sound_id("minecraft:entity.zoglin.step"),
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

/// `thunderHit`: the base `Entity.thunderHit`.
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
