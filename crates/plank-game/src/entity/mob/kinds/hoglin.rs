//! `minecraft:hoglin` (M11c1 HG): its brain (`HoglinAi`), the hoglin base shared with the
//! zoglin (`HoglinBase`: the hit that throws its target), zombification, breeding and the
//! hooks.
//!
//! **Brain.** Sensors, in order: nearest living entities, nearest players, nearest adult, the
//! hoglin sensor ([`crate::entity::ai::brain::sensors::hoglin`]). CORE (0, 1): look at the
//! target (45..90), move to the walk target (150..250). IDLE (10..17): become passive near a
//! repellent (200 ticks), make love (0.6, 2), walk away from a repellent (1.0, 8, may
//! interrupt), start attacking the nearest visible attackable player (not while pacified or
//! breeding), an adult walks away from an adult piglin (0.4, 8), look at a living entity
//! within 8 every 30..60 ticks, a baby follows an adult (5..16, 0.6), run one of stroll (0.4,
//! weight 2), walk to the look target (0.4, 3, weight 2) and do nothing (30..60, weight 1).
//! FIGHT (an attack target; erased on stop; 10..16): become passive, make love, walk to the
//! target (1.0), melee every 40 ticks (an adult) or 15 (a baby), stop attacking an invalid
//! target, forget the target while breeding. AVOID (an avoid target; erased on stop; 10..13):
//! walk away from it (1.3, 15), the idle movements, look around, forget it when an adult is
//! no longer outnumbered by adult piglins. After each brain tick the activity is the first
//! valid of FIGHT, AVOID and IDLE; a change plays the activity's sound
//! (`sound_for_activity`, voice pitch from `E`); the aggressive flag and the target
//! (`getTarget` is the brain's attack target) follow the attack target.
//!
//! **Hits** (`doHurtTarget`, from the brain's melee): attack animation 10 ticks, entity event
//! 4, `entity.hoglin.attack`, the retreat or attack broadcast (`onHitTarget`), then the hoglin
//! base hit ([`hurt_and_throw_target`]): an adult deals `attack / 2 + L.nextInt(attack)`
//! (`mob_attack`), the post-attack effects, and throws the target (`throwTarget`: the
//! knockback left after the target's resistance, a horizontal push rotated by `L.nextInt(21) −
//! 10` radians, scaled by `0.2 + 0.5 L.nextFloat()`, and `0.5 L.nextFloat()` up).
//!
//! **Hurt** (`wasHurtBy`, by a living entity): forgets `pacified` and the breed target; a baby
//! retreats from the nearest of its avoid target, its attack target and the attacker (5..20
//! seconds from `L`); an adult not avoiding a piglin attacker retaliates against anything but
//! a hoglin (not much further than its target, attackable) for 200 ticks and broadcasts the
//! target to the visible adult hoglins (each keeps the nearer one unless pacified). While the
//! hoglin's own AI is out (a hurt during its own tick) its memories are written through the
//! AI inbox and read from the mirrors kept in [`HoglinData`] (the attack target from the mob's
//! target): the avoid target is not read there.
//!
//! **Zombification.** Not immune, with AI, where `piglins_zombify` holds (outside the nether):
//! `TimeInOverworld` counts up each AI step and past 300 the hoglin plays
//! `entity.hoglin.converted_to_zombified` and becomes a zoglin (`PIGLIN_ZOMBIFIED`, keeping its
//! equipment, nausea 200 on the zoglin); Paper resets the time when the conversion fails.
//!
//! **Other.** Health 40, speed 0.3, attack 6 (a baby 0.5), knockback resistance 0.6, attack
//! knockback 1; a baby is 0.75 × 0.85. A fifth of the finalized hoglins are babies (`L`, before
//! `AgeableMob`'s roll). Food `#hoglin_food` (crimson fungus), never while pacified; a feeding
//! makes it persistent, as does being bred. Spawn rule: not on a nether wart block. It always
//! despawns far away, gives 5 experience (a baby 3), its sounds are hostile, its walk target
//! value is −1 within 8 blocks of its repellent, 10 over crimson nylium and 0 elsewhere.
//!
//! Known differences: Paper's `EntityKnockbackByEntityEvent` on the throw is not fired; a
//! player's knockback resistance reads 0 (as for arrows); a shield's `blockedByItem` throw is
//! not modelled.

use plank_items::{ItemId, ItemStack};
use plank_nbt::Compound;
use plank_types::{BlockPos, Vec3};

use super::super::sounds::{MobSoundSet, sound_id, voice_pitch};
use super::super::spawn::{Finalize, SpawnGroupData};
use super::super::species::Species;
use super::super::state::AiNote;
use super::super::{Mob, MobCtx};
use crate::attribute::definitions::names;
use crate::entity::ai::brain::activity::{Activity, ActivitySpec};
use crate::entity::ai::brain::behavior::{BehaviorNode, GateBehavior};
use crate::entity::ai::brain::behaviors::avoid::SetWalkTargetAwayFrom;
use crate::entity::ai::brain::behaviors::combat::{
    MeleeAttack, MeleeCondition, SetWalkTargetFromAttackTargetIfTargetOutOfReach, StartAttacking,
    StopAttackingIfTargetInvalid, TargetFinder,
};
use crate::entity::ai::brain::behaviors::look::{LookAtTargetSink, SetEntityLookTargetSometimes};
use crate::entity::ai::brain::behaviors::love::AnimalMakeLove;
use crate::entity::ai::brain::behaviors::memory_ops::{
    EraseMemoryIf, MobPredicate, is_adult, nearest_target, other_target_much_further_away,
};
use crate::entity::ai::brain::behaviors::passive::BecomePassiveIfMemoryPresent;
use crate::entity::ai::brain::behaviors::stroll::RandomStroll;
use crate::entity::ai::brain::behaviors::walk::{
    BabyFollowAdult, MoveToTargetSink, SetWalkTargetFromLookTarget,
};
use crate::entity::ai::brain::memory::{Memories, MemoryId, MemoryValue};
use crate::entity::ai::brain::sensor::SensorKind;
use crate::entity::ai::brain::sensors::players::is_entity_attackable;
use crate::entity::ai::brain::{Brain, BrainSpec};
use crate::entity::ai::control::{JumpControl, MoveControl};
use crate::entity::ai::sensing::Sensing;
use crate::entity::ai::{AiCx, LivingFacts, MobAi};
use crate::entity::data::{DataValue, SynchedData, index};
use crate::entity::lightning::ThunderOutcome;
use crate::entity::physics::movement::Landing;
use crate::entity::players::PlayerChange;
use crate::entity::{EntityKind, EntityRef};
use crate::hooks::TransformReason;
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::InteractionResult;
use crate::living::damage::{DamageSource, HurtOutcome};
use crate::loot::random::RandomSource;
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;

/// `Hoglin`'s fields (the mirrors are not saved).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HoglinData {
    /// `DATA_IMMUNE_TO_ZOMBIFICATION` (saved `IsImmuneToZombification`).
    pub immune_to_zombification: bool,
    /// `timeInOverworld` (saved `TimeInOverworld`).
    pub time_in_overworld: i32,
    /// `cannotBeHunted` (saved `CannotBeHunted`).
    pub cannot_be_hunted: bool,
    /// `attackAnimationRemainingTicks`.
    pub attack_animation_remaining_ticks: i32,
    /// Mirror: the brain's active non-core activity after the last activity update.
    pub activity: Option<Activity>,
    /// Mirror: the brain's `nearest_repellent` (the hoglin sensor writes both).
    pub repellent: Option<BlockPos>,
    /// Mirror: the brain's `nearest_visible_adult_hoglins`.
    pub visible_adult_hoglins: Vec<EntityRef>,
}

impl HoglinData {
    /// `readAdditionalSaveData`'s species part.
    pub fn load(&mut self, nbt: &Compound) {
        self.immune_to_zombification = nbt.boolean("IsImmuneToZombification").unwrap_or(false);
        self.time_in_overworld = nbt.int("TimeInOverworld").unwrap_or(0);
        self.cannot_be_hunted = nbt.boolean("CannotBeHunted").unwrap_or(false);
    }

    /// `addAdditionalSaveData`'s species part.
    pub fn save(&self, out: &mut Compound) {
        out.insert("IsImmuneToZombification", self.immune_to_zombification);
        out.insert("TimeInOverworld", self.time_in_overworld);
        out.insert("CannotBeHunted", self.cannot_be_hunted);
    }
}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &[
    "IsImmuneToZombification",
    "TimeInOverworld",
    "CannotBeHunted",
];

/// `Hoglin.CONVERSION_TIME`.
pub const CONVERSION_TIME: i32 = 300;
/// `HoglinBase.ATTACK_ANIMATION_DURATION`.
pub const ATTACK_ANIMATION_DURATION: i32 = 10;
/// The attack entity event (`broadcastEntityEvent(this, 4)`).
pub const ATTACK_EVENT: i8 = 4;
/// `HoglinBase.PROBABILITY_OF_SPAWNING_AS_BABY`.
pub const BABY_CHANCE: f32 = 0.2;
/// The adult's attack damage.
pub const ATTACK_DAMAGE: f64 = 6.0;
/// The baby's attack damage.
pub const BABY_ATTACK_DAMAGE: f64 = 0.5;
/// `HoglinAi.RETREAT_DURATION` (5 to 20 seconds).
const RETREAT_DURATION: (i32, i32) = (100, 400);
/// `HoglinAi.ATTACK_DURATION`: an attack target set by a hurt or a broadcast.
const ATTACK_DURATION: i64 = 200;
/// `HoglinAi.REPELLENT_PACIFY_TIME`.
const REPELLENT_PACIFY_TIME: i32 = 200;
/// `HoglinAi.ADULT_FOLLOW_RANGE`.
const ADULT_FOLLOW_RANGE: (i32, i32) = (5, 16);
/// The sensors, in list order.
const SENSORS: &[SensorKind] = &[
    SensorKind::NearestLivingEntities,
    SensorKind::NearestPlayers,
    SensorKind::NearestAdult,
    SensorKind::HoglinSpecific,
];

// =============================================================================================
// The brain
// =============================================================================================

/// The `RunOne` of `createIdleMovementBehaviors` (the zoglin's idle has the same).
pub fn idle_movement() -> BehaviorNode {
    BehaviorNode::Gate(GateBehavior::run_one(
        Vec::new(),
        vec![
            (RandomStroll::node(0.4), 2),
            (SetWalkTargetFromLookTarget::node(0.4, 3), 2),
            (BehaviorNode::do_nothing(30, 60), 1),
        ],
    ))
}

/// The brain spec of a hoglin of type `type_id` (see the module documentation).
pub fn brain_spec(type_id: i32) -> BrainSpec {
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
            BecomePassiveIfMemoryPresent::node(MemoryId::NearestRepellent, REPELLENT_PACIFY_TIME),
            AnimalMakeLove::node(type_id, 0.6, 2),
            SetWalkTargetAwayFrom::node(SetWalkTargetAwayFrom::pos(
                MemoryId::NearestRepellent,
                1.0,
                8,
                true,
            )),
            StartAttacking::node(TargetFinder(find_nearest_valid_attack_target)),
            SetWalkTargetAwayFrom::node(
                SetWalkTargetAwayFrom::entity(MemoryId::NearestVisibleAdultPiglin, 0.4, 8, false)
                    .trigger_if(MobPredicate(is_adult)),
            ),
            SetEntityLookTargetSometimes::node(None, 8.0, (30, 60)),
            BabyFollowAdult::node(ADULT_FOLLOW_RANGE, 0.6),
            idle_movement(),
        ],
    );
    let fight = ActivitySpec::from_priority(
        Activity::Fight,
        10,
        vec![
            BecomePassiveIfMemoryPresent::node(MemoryId::NearestRepellent, REPELLENT_PACIFY_TIME),
            AnimalMakeLove::node(type_id, 0.6, 2),
            SetWalkTargetFromAttackTargetIfTargetOutOfReach::node(1.0),
            MeleeAttack::node_if(MeleeCondition(adult), 40),
            MeleeAttack::node_if(MeleeCondition(baby), 15),
            StopAttackingIfTargetInvalid::node(),
            EraseMemoryIf::node(MobPredicate(is_breeding), MemoryId::AttackTarget),
        ],
    )
    .with_requirements(vec![(
        MemoryId::AttackTarget,
        crate::entity::ai::brain::memory::MemoryStatus::ValuePresent,
    )])
    .with_erase_on_stop(vec![MemoryId::AttackTarget]);
    let avoid = ActivitySpec::from_priority(
        Activity::Avoid,
        10,
        vec![
            SetWalkTargetAwayFrom::node(SetWalkTargetAwayFrom::entity(
                MemoryId::AvoidTarget,
                1.3,
                15,
                false,
            )),
            idle_movement(),
            SetEntityLookTargetSometimes::node(None, 8.0, (30, 60)),
            EraseMemoryIf::node(MobPredicate(wants_to_stop_fleeing), MemoryId::AvoidTarget),
        ],
    )
    .with_requirements(vec![(
        MemoryId::AvoidTarget,
        crate::entity::ai::brain::memory::MemoryStatus::ValuePresent,
    )])
    .with_erase_on_stop(vec![MemoryId::AvoidTarget]);
    BrainSpec {
        sensors: SENSORS,
        activities: vec![core, idle, fight, avoid],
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

/// `HoglinAi.isBreeding`: a breed target is remembered.
fn is_breeding(_: &mut AiCx<'_, '_>, memories: &mut Memories) -> bool {
    memories.has(MemoryId::BreedTarget)
}

/// `HoglinAi.findNearestValidAttackTarget`: the nearest visible attackable player, unless
/// pacified or breeding.
fn find_nearest_valid_attack_target(
    _: &mut AiCx<'_, '_>,
    memories: &mut Memories,
) -> Option<EntityRef> {
    if memories.has(MemoryId::Pacified) || memories.has(MemoryId::BreedTarget) {
        return None;
    }
    memories.entity(MemoryId::NearestVisibleAttackablePlayer)
}

/// `HoglinAi.piglinsOutnumberHoglins`: an adult sees more adult piglins than adult hoglins
/// (itself included).
fn piglins_outnumber_hoglins(baby: bool, memories: &Memories) -> bool {
    if baby {
        return false;
    }
    let piglins = memories.int(MemoryId::VisibleAdultPiglinCount).unwrap_or(0);
    let hoglins = memories.int(MemoryId::VisibleAdultHoglinCount).unwrap_or(0) + 1;
    piglins > hoglins
}

/// `HoglinAi.wantsToStopFleeing`.
fn wants_to_stop_fleeing(cx: &mut AiCx<'_, '_>, memories: &mut Memories) -> bool {
    let baby = cx.mob.mob().is_baby();
    !baby && !piglins_outnumber_hoglins(baby, memories)
}

/// `registerGoals` of a fresh hoglin: its brain (built without drawing: the constructor
/// draws the sensor delays from the entity random next).
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    ai.brain = Some(Box::new(Brain::new(
        &brain_spec(type_id),
        &mut JavaRandom::new(0),
    )));
}

/// The constructor's species draws from `E` after the goals: none (the sensor delays are the
/// shared constructor's).
pub fn constructor_draws(ai: &mut MobAi, e: &mut JavaRandom) {
    let _ = (ai, e);
}

// =============================================================================================
// State helpers
// =============================================================================================

fn data(mob: &Mob) -> Option<&HoglinData> {
    match &mob.species {
        Species::Hoglin(data) => Some(data),
        _ => None,
    }
}

fn data_mut<'a>(cx: &'a mut MobCtx<'_>) -> Option<&'a mut HoglinData> {
    match &mut cx.mob_mut().species {
        Species::Hoglin(data) => Some(data),
        _ => None,
    }
}

/// `Hoglin.isConverting`: not immune, with AI, where piglins zombify.
pub fn is_converting(cx: &MobCtx<'_>) -> bool {
    let mob = cx.mob();
    data(mob).is_some_and(|data| !data.immune_to_zombification)
        && !mob.mob.no_ai
        && cx.environment().piglins_zombify
}

/// `Hoglin.canBeHunted`: an adult that may be hunted.
pub fn can_be_hunted(mob: &Mob) -> bool {
    data(mob).is_some_and(|data| !data.cannot_be_hunted) && !mob.is_baby()
}

/// `makeSound(sound)`: the sound with the voice pitch (two entity random floats).
pub(crate) fn make_sound(cx: &mut MobCtx<'_>, name: &str) {
    let pitch = voice_pitch(cx);
    if let Some(sound) = sound_id(name) {
        cx.sound(sound, 1.0, pitch);
    }
}

/// `ageBoundaryReached` of a hoglin (and a zoglin's `setBaby`): the attack damage of a baby
/// or an adult. Other mobs are left alone.
pub fn age_boundary_reached(mob: &mut Mob) {
    if !matches!(mob.species, Species::Hoglin(_)) {
        return;
    }
    let damage = if mob.is_baby() {
        BABY_ATTACK_DAMAGE
    } else {
        ATTACK_DAMAGE
    };
    mob.living.attributes.set_base(names::ATTACK_DAMAGE, damage);
}

/// `getBreedOffspring`'s part for a hoglin child: it is persistent.
pub fn breed_offspring(child: &mut crate::entity::Entity) {
    if let EntityKind::Mob(mob) = &mut child.kind
        && matches!(mob.species, Species::Hoglin(_))
    {
        mob.mob.persistence_required = true;
    }
}

/// `Hoglin.xpReward` (`getBaseExperienceReward` returns it, with no equipment bonus): 5, a
/// baby 3; `None` for other mobs.
pub fn xp_reward(mob: &Mob) -> Option<i32> {
    matches!(mob.species, Species::Hoglin(_)).then(|| if mob.is_baby() { 3 } else { 5 })
}

/// `canFallInLove`'s hoglin part: not while pacified (true for every other mob).
pub fn allows_love(mob: &Mob) -> bool {
    if !matches!(mob.species, Species::Hoglin(_)) {
        return true;
    }
    !mob.ai
        .as_deref()
        .and_then(|ai| ai.brain.as_deref())
        .is_some_and(|brain| brain.memories.has(MemoryId::Pacified))
}

/// `Hoglin.getWalkTargetValue(pos)`: −1 within 8 blocks of the nearest repellent, 10 over
/// crimson nylium, else 0. `None` for other mobs.
pub fn walk_target_value(cx: &MobCtx<'_>, pos: BlockPos) -> Option<f32> {
    let data = data(cx.mob())?;
    if let Some(repellent) = data.repellent
        && super::super::super::ai::brain::behaviors::block_distance_sqr(repellent, pos) < 64.0
    {
        return Some(-1.0);
    }
    let below = BlockPos::new(pos.x, pos.y - 1, pos.z);
    let nylium = plank_data::blocks::block_of_state(cx.world.as_dyn().state(below))
        .is_some_and(|block| block.name == "minecraft:crimson_nylium");
    Some(if nylium { 10.0 } else { 0.0 })
}

// =============================================================================================
// Own memories, attached or detached
// =============================================================================================

/// The hoglin's own memories during a hook: its brain when the AI is attached, else the AI
/// inbox for writes and the record's mirrors for reads.
pub(crate) enum Own<'m> {
    /// The attached brain's memories.
    Brain(&'m mut Memories),
    /// The AI inbox (writes) and the record's mirrors (reads).
    Inbox,
}

impl Own<'_> {
    /// The entity in `memory` (detached: only the attack target, from the mob's target).
    pub(crate) fn entity(&self, cx: &MobCtx<'_>, memory: MemoryId) -> Option<EntityRef> {
        match self {
            Self::Brain(memories) => memories.entity(memory),
            Self::Inbox if memory == MemoryId::AttackTarget => cx.mob().mob.target,
            Self::Inbox => None,
        }
    }

    /// `eraseMemory`.
    pub(crate) fn erase(&mut self, cx: &mut MobCtx<'_>, memory: MemoryId) {
        match self {
            Self::Brain(memories) => memories.erase(memory),
            Self::Inbox => cx.mob_mut().mob.ai_inbox.push(AiNote::EraseMemory(memory)),
        }
    }

    /// `setMemoryWithExpiry`.
    pub(crate) fn set(
        &mut self,
        cx: &mut MobCtx<'_>,
        memory: MemoryId,
        value: MemoryValue,
        ttl: i64,
    ) {
        match self {
            Self::Brain(memories) => memories.set_with_expiry(memory, value, ttl),
            Self::Inbox => {
                cx.mob_mut()
                    .mob
                    .ai_inbox
                    .push(AiNote::SetMemory(memory, value, Some(ttl)));
            }
        }
    }

    fn visible_adult_hoglins(&self, cx: &MobCtx<'_>) -> Vec<EntityRef> {
        match self {
            Self::Brain(memories) => memories
                .entities(MemoryId::NearestVisibleAdultHoglins)
                .to_vec(),
            Self::Inbox => {
                data(cx.mob()).map_or_else(Vec::new, |d| d.visible_adult_hoglins.clone())
            }
        }
    }
}

/// Runs `f` with the hoglin's own memories ([`Own`]).
pub(crate) fn with_own<R>(
    cx: &mut MobCtx<'_>,
    f: impl FnOnce(&mut MobCtx<'_>, &mut Own<'_>) -> R,
) -> R {
    let ai = cx.mob_mut().ai.take();
    let Some(mut ai) = ai else {
        return f(cx, &mut Own::Inbox);
    };
    let result = match ai.brain.as_deref_mut() {
        Some(brain) => f(cx, &mut Own::Brain(&mut brain.memories)),
        None => f(cx, &mut Own::Inbox),
    };
    if let Some(EntityKind::Mob(mob)) = cx
        .world
        .context()
        .entities
        .get_mut(cx.id)
        .map(|e| &mut e.kind)
    {
        mob.ai = Some(ai);
    }
    result
}

/// What another hoglin's brain answers about itself: `(pacified, attack target, avoid
/// target, position)`; `None` when it is no hoglin with a reachable brain.
fn other_hoglin(
    cx: &mut MobCtx<'_>,
    id: i32,
) -> Option<(bool, Option<EntityRef>, Option<EntityRef>, Vec3)> {
    let pos = cx.world.context_ref().entities.get(id)?.base.pos;
    cx.with_other_ai(id, |ai, mob| {
        if !matches!(mob.species, Species::Hoglin(_)) {
            return None;
        }
        let brain = ai.brain.as_deref()?;
        Some((
            brain.memories.has(MemoryId::Pacified),
            brain.memories.entity(MemoryId::AttackTarget),
            brain.memories.entity(MemoryId::AvoidTarget),
            pos,
        ))
    })
    .flatten()
}

/// Runs `f` on another mob's brain memories.
fn with_other_memories(cx: &mut MobCtx<'_>, id: i32, f: impl FnOnce(&mut Memories)) {
    cx.with_other_ai(id, |ai, _| {
        if let Some(brain) = ai.brain.as_deref_mut() {
            f(&mut brain.memories);
        }
    });
}

/// `HoglinAi.setAttackTarget` on memories.
fn set_attack_target_on(cx: &mut MobCtx<'_>, own: &mut Own<'_>, target: EntityRef) {
    own.erase(cx, MemoryId::CantReachWalkTargetSince);
    own.erase(cx, MemoryId::BreedTarget);
    own.set(
        cx,
        MemoryId::AttackTarget,
        MemoryValue::Entity(target),
        ATTACK_DURATION,
    );
}

/// `HoglinAi.setAvoidTarget` (the duration from `L`).
fn set_avoid_target_on(cx: &mut MobCtx<'_>, own: &mut Own<'_>, target: EntityRef) {
    own.erase(cx, MemoryId::AttackTarget);
    own.erase(cx, MemoryId::WalkTarget);
    let ttl = retreat_duration(cx);
    own.set(cx, MemoryId::AvoidTarget, MemoryValue::Entity(target), ttl);
}

fn retreat_duration(cx: &mut MobCtx<'_>) -> i64 {
    let (min, max) = RETREAT_DURATION;
    i64::from(cx.l().next_int_bounded(max - min + 1) + min)
}

/// `broadcastAttackTarget`: every visible adult hoglin not pacified takes the nearer of its
/// attack target and `target` (`setAttackTargetIfCloserThanCurrent`).
fn broadcast_attack_target(cx: &mut MobCtx<'_>, hoglins: &[EntityRef], target: EntityRef) {
    for &hoglin in hoglins {
        let EntityRef::Stored(id) = hoglin else {
            continue;
        };
        let Some((pacified, current, _, pos)) = other_hoglin(cx, id) else {
            continue;
        };
        if pacified {
            continue;
        }
        let nearest = nearest_target(cx, pos, current, target);
        with_other_memories(cx, id, |memories| {
            memories.erase(MemoryId::CantReachWalkTargetSince);
            memories.erase(MemoryId::BreedTarget);
            memories.set_with_expiry(
                MemoryId::AttackTarget,
                MemoryValue::Entity(nearest),
                ATTACK_DURATION,
            );
        });
    }
}

/// `broadcastRetreat`: every visible adult hoglin retreats from the nearest of its avoid
/// target, its attack target and `target` (`retreatFromNearestTarget`).
fn broadcast_retreat(cx: &mut MobCtx<'_>, hoglins: &[EntityRef], target: EntityRef) {
    for &hoglin in hoglins {
        let EntityRef::Stored(id) = hoglin else {
            continue;
        };
        let Some((_, attack, avoid, pos)) = other_hoglin(cx, id) else {
            continue;
        };
        let nearest = nearest_target(cx, pos, avoid, target);
        let nearest = nearest_target(cx, pos, attack, nearest);
        let ttl = retreat_duration(cx);
        with_other_memories(cx, id, |memories| {
            memories.erase(MemoryId::AttackTarget);
            memories.erase(MemoryId::WalkTarget);
            memories.set_with_expiry(MemoryId::AvoidTarget, MemoryValue::Entity(nearest), ttl);
        });
    }
}

/// `HoglinAi.onHitTarget` with the hoglin's own memories.
fn on_hit_target(cx: &mut MobCtx<'_>, memories: &mut Memories, target: EntityRef) {
    if cx.mob().is_baby() {
        return;
    }
    let piglin = crate::entity::types::type_id("minecraft:piglin");
    let is_piglin = cx
        .living(target)
        .is_some_and(|facts| Some(facts.type_id) == piglin);
    let hoglins = memories
        .entities(MemoryId::NearestVisibleAdultHoglins)
        .to_vec();
    if is_piglin && piglins_outnumber_hoglins(false, memories) {
        set_avoid_target_on(cx, &mut Own::Brain(memories), target);
        broadcast_retreat(cx, &hoglins, target);
    } else {
        broadcast_attack_target(cx, &hoglins, target);
    }
}

/// `HoglinAi.wasHurtBy(attacker)` (see the module documentation).
fn was_hurt_by(cx: &mut MobCtx<'_>, attacker: EntityRef) {
    with_own(cx, |cx, own| {
        own.erase(cx, MemoryId::Pacified);
        own.erase(cx, MemoryId::BreedTarget);
        let body = cx.base().pos;
        if cx.mob().is_baby() {
            let avoid = own.entity(cx, MemoryId::AvoidTarget);
            let attack = own.entity(cx, MemoryId::AttackTarget);
            let nearest = nearest_target(cx, body, avoid, attacker);
            let nearest = nearest_target(cx, body, attack, nearest);
            set_avoid_target_on(cx, own, nearest);
            return;
        }
        let Some(facts) = cx.living(attacker) else {
            return;
        };
        let type_name = crate::entity::types::type_name(facts.type_id).unwrap_or("");
        let avoiding = data(cx.mob()).and_then(|d| d.activity) == Some(Activity::Avoid);
        if avoiding && type_name == "minecraft:piglin" {
            return;
        }
        if type_name == "minecraft:hoglin" {
            return;
        }
        let current = own.entity(cx, MemoryId::AttackTarget);
        if other_target_much_further_away(cx, body, current, attacker, 4.0) {
            return;
        }
        if !is_entity_attackable(cx, &mut Sensing::default(), current, &facts) {
            return;
        }
        set_attack_target_on(cx, own, attacker);
        let hoglins = own.visible_adult_hoglins(cx);
        broadcast_attack_target(cx, &hoglins, attacker);
    });
}

// =============================================================================================
// The hoglin base hit
// =============================================================================================

/// `doHurtTarget` of a brain mob's melee (`MeleeAttack`) with the brain's memories: the
/// hoglin's and the zoglin's own (see the module documentation), else `Mob.doHurtTarget`.
pub fn brain_hurt_target(
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
    target: EntityRef,
) -> bool {
    match cx.mob.mob().species {
        Species::Hoglin(_) => {
            if cx.mob.living(target).is_none() {
                return false;
            }
            if let Some(data) = data_mut(cx.mob) {
                data.attack_animation_remaining_ticks = ATTACK_ANIMATION_DURATION;
            }
            cx.mob.entity_event(ATTACK_EVENT);
            make_sound(cx.mob, "minecraft:entity.hoglin.attack");
            on_hit_target(cx.mob, memories, target);
            hurt_and_throw_target(cx.mob, target)
        }
        Species::Zoglin(_) => super::zoglin::do_hurt_target(cx.mob, target),
        _ => crate::entity::mob::attack::do_hurt_target(cx.mob, target),
    }
}

/// `HoglinBase.hurtAndThrowTarget`: whether the hit went through (see the module
/// documentation).
pub fn hurt_and_throw_target(cx: &mut MobCtx<'_>, target: EntityRef) -> bool {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "vanilla's (float) attribute and (int) damage"
    )]
    let (attack, whole) = {
        let attack = cx.attribute(names::ATTACK_DAMAGE) as f32;
        (attack, attack as i32)
    };
    let baby = cx.mob().is_baby();
    #[allow(clippy::cast_precision_loss, reason = "Java's int to float promotion")]
    let damage = if !baby && whole > 0 {
        attack / 2.0 + cx.l().next_int_bounded(whole) as f32
    } else {
        attack
    };
    let me = EntityRef::Stored(cx.id);
    let mut source = DamageSource::of("minecraft:mob_attack");
    source.direct = Some(me);
    source.causing = Some(me);
    let hurt = cx.hurt(target, &source, damage).hurt;
    if hurt {
        let weapon = cx
            .mob()
            .mob
            .equipment
            .get(plank_items::components::equippable::EquipmentSlot::Mainhand)
            .clone();
        crate::entity::mob::attack::post_attack(cx, target, &weapon, &source);
        if !baby {
            throw_target(cx, target);
        }
    }
    hurt
}

/// `HoglinBase.throwTarget` (see the module documentation).
pub fn throw_target(cx: &mut MobCtx<'_>, target: EntityRef) {
    let knockback = cx.attribute(names::ATTACK_KNOCKBACK);
    let resistance = match target {
        EntityRef::Stored(id) => match cx.world.context_ref().entities.get(id).map(|e| &e.kind) {
            Some(EntityKind::Mob(mob)) => mob.living.attributes.value(names::KNOCKBACK_RESISTANCE),
            _ => 0.0,
        },
        EntityRef::Player(_) => 0.0,
    };
    let effective = knockback - resistance;
    if effective <= 0.0 {
        return;
    }
    let Some(facts) = cx.living(target) else {
        return;
    };
    let body = cx.base().pos;
    let (xd, zd) = (facts.pos.x - body.x, facts.pos.z - body.z);
    #[allow(clippy::cast_precision_loss, reason = "Java's int to float promotion")]
    let angle = (cx.l().next_int_bounded(21) - 10) as f32;
    let horizontal = effective * f64::from(cx.l().next_float() * 0.5 + 0.2);
    let length = (xd * xd + zd * zd).sqrt();
    let (nx, nz) = if length < f64::from(1.0e-5_f32) {
        (0.0, 0.0)
    } else {
        (xd / length, zd / length)
    };
    let (sx, sz) = (nx * horizontal, nz * horizontal);
    // `Vec3.yRot(angle)` through `Mth`'s table.
    let (cos, sin) = (
        f64::from(crate::util::mth::cos(angle)),
        f64::from(crate::util::mth::sin(angle)),
    );
    let (px, pz) = (sx * cos + sz * sin, sz * cos - sx * sin);
    let vertical = effective * f64::from(cx.l().next_float()) * 0.5;
    let push = Vec3::new(px, vertical, pz);
    match target {
        EntityRef::Player(player) => {
            cx.players
                .apply(&mut *cx.world, player, PlayerChange::Push(push));
        }
        EntityRef::Stored(id) => {
            if let Some(entity) = cx.world.context().entities.get_mut(id) {
                let m = entity.base.motion;
                entity.base.motion = Vec3::new(m.x + push.x, m.y + push.y, m.z + push.z);
                entity.base.sync_velocity = true;
            }
        }
    }
}

// =============================================================================================
// The species hooks
// =============================================================================================

/// `finalizeSpawn`: a baby a fifth of the time (`L`), then `AgeableMob`'s and `Mob`'s parts;
/// a baby's attack damage.
pub(crate) fn finalize(
    fin: &mut Finalize<'_, '_>,
    group: &mut SpawnGroupData,
    pos: Vec3,
    yaw: f32,
) {
    let _ = (pos, yaw);
    if fin.l().next_float() < BABY_CHANCE
        && let Some(ageable) = fin.mob.mob.ageable.as_mut()
    {
        ageable.age = crate::entity::mob::breeding::BABY_START_AGE;
    }
    fin.generic(group);
    // `setBaby(true)` crossed the age boundary: the baby's attack damage (an adult's stays
    // the type's default, unsaved).
    if fin.mob.is_baby() {
        age_boundary_reached(fin.mob);
    }
}

/// The synched values the record decides: `DATA_IMMUNE_TO_ZOMBIFICATION`.
pub fn sync_data(type_id: i32, data: &HoglinData, synched: &mut SynchedData) {
    let Some(slot) = index(type_id, "DATA_IMMUNE_TO_ZOMBIFICATION") else {
        return;
    };
    if data.immune_to_zombification {
        synched.set(slot, DataValue::Boolean(true));
    } else {
        synched.reset(slot);
    }
}

/// `Hoglin.checkHoglinSpawnRules`: not over a nether wart block.
pub fn check_spawn_rules(
    world: &dyn BlockWorld,
    type_id: i32,
    reason: crate::hooks::SpawnReason,
    pos: plank_types::BlockPos,
    l: &mut dyn crate::loot::random::RandomSource,
) -> bool {
    let _ = (type_id, reason, l);
    let below = BlockPos::new(pos.x, pos.y - 1, pos.z);
    plank_data::blocks::block_of_state(world.state(below))
        .is_none_or(|block| block.name != "minecraft:nether_wart_block")
}

/// The sound of the active non-core activity `activity` (`getSoundForActivity`).
fn sound_for_activity(mob: &Mob, converting: bool, activity: Activity) -> &'static str {
    let repellent = data(mob).is_some_and(|data| data.repellent.is_some());
    if activity == Activity::Avoid || converting {
        "minecraft:entity.hoglin.retreat"
    } else if activity == Activity::Fight {
        "minecraft:entity.hoglin.angry"
    } else if repellent {
        "minecraft:entity.hoglin.retreat"
    } else {
        "minecraft:entity.hoglin.ambient"
    }
}

/// `customServerAiStep`: the brain tick, the activity update, then the zombification.
pub fn custom_server_ai_step(cx: &mut AiCx<'_, '_>, brain: Option<&mut Brain>) {
    run_brain_phase(cx, brain);
    advance_conversion_clock(cx);
}

/// The brain phase of the server step: tick the brain, then refresh its activity.
fn run_brain_phase(cx: &mut AiCx<'_, '_>, brain: Option<&mut Brain>) {
    if let Some(brain) = brain {
        brain.tick(cx);
        update_activity(cx.mob, brain);
    }
}

/// The zombification phase: while converting, the overworld clock runs up and past
/// the threshold the conversion sound plays and the conversion finishes; otherwise
/// the clock is cleared.
fn advance_conversion_clock(cx: &mut AiCx<'_, '_>) {
    if !is_converting(cx.mob) {
        if let Some(data) = data_mut(cx.mob) {
            data.time_in_overworld = 0;
        }
        return;
    }
    let elapsed = match data_mut(cx.mob) {
        Some(data) => {
            data.time_in_overworld += 1;
            data.time_in_overworld
        }
        None => 0,
    };
    if elapsed > CONVERSION_TIME {
        make_sound(cx.mob, "minecraft:entity.hoglin.converted_to_zombified");
        finish_conversion(cx.mob);
    }
}

/// `HoglinAi.updateActivity` (see the module documentation).
fn update_activity(cx: &mut MobCtx<'_>, brain: &mut Brain) {
    let old = brain.active_non_core();
    brain.set_active_activity_to_first_valid(&[Activity::Fight, Activity::Avoid, Activity::Idle]);
    let new = brain.active_non_core();
    if let Some(data) = data_mut(cx) {
        data.activity = new;
    }
    if old != new
        && let Some(activity) = new
    {
        let converting = is_converting(cx);
        let sound = sound_for_activity(cx.mob(), converting, activity);
        make_sound(cx, sound);
    }
    sync_brain_target(cx, &brain.memories);
}

/// `setAggressive(attack target)` and the mob's target from the brain (`getTarget` is
/// `getTargetFromBrain`).
pub(crate) fn sync_brain_target(cx: &mut MobCtx<'_>, memories: &Memories) {
    let target = memories.entity(MemoryId::AttackTarget);
    let aggressive = target.is_some();
    cx.mob_mut().mob.target = target;
    if cx.mob().mob.aggressive != aggressive {
        crate::entity::ai::goal::combat::set_aggressive(cx, aggressive);
    }
}

/// `finishConversion` with Paper's reset when nothing converted.
fn finish_conversion(cx: &mut MobCtx<'_>) {
    let Some(zoglin) = crate::entity::types::type_id("minecraft:zoglin") else {
        return;
    };
    let converted = crate::entity::mob::convert::convert_to_with(
        cx,
        zoglin,
        TransformReason::PiglinZombified,
        crate::entity::mob::convert::ConversionParams::single(true, false),
        |_, new| {
            if let EntityKind::Mob(mob) = &mut new.kind
                && let Some(nausea) = plank_data::effects::mob_effect_id("minecraft:nausea")
            {
                mob.living
                    .effects
                    .add(crate::living::effects::MobEffectInstance::new(
                        u32::from(nausea),
                        200,
                        0,
                    ));
            }
        },
    );
    if converted.is_none()
        && let Some(data) = data_mut(cx)
    {
        data.time_in_overworld = 0;
    }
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

/// `Hoglin.hurtServer`'s part after the living one: a hurt by a living entity runs
/// `wasHurtBy`.
pub fn after_hurt(cx: &mut MobCtx<'_>, source: &DamageSource, outcome: &HurtOutcome) {
    if !outcome.hurt {
        return;
    }
    let Some(attacker) = source.causing.filter(|&entity| cx.living(entity).is_some()) else {
        return;
    };
    was_hurt_by(cx, attacker);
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

/// `mobInteract`: the breeding core (refused while pacified, see [`allows_love`]); a consumed
/// interaction makes the hoglin persistent.
pub fn interact(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    let result = super::super::breeding::interact(cx, player, hand);
    if result.consumes_action() {
        cx.mob_mut().mob.persistence_required = true;
    }
    result
}

/// The mob's sound events: the ambient sound of its activity (hostile category, see
/// [`crate::entity::mob::Mob::sound_source`]).
pub fn sounds(mob: &Mob, type_id: i32) -> MobSoundSet {
    let _ = type_id;
    // The ambient sound reads the converting flag without the level: the zombification
    // retreat sound needs `piglins_zombify`, so it is left to the activity update's sound.
    let ambient = data(mob)
        .and_then(|data| data.activity)
        .map(|activity| sound_for_activity(mob, false, activity));
    MobSoundSet {
        ambient: ambient.and_then(sound_id),
        hurt: sound_id("minecraft:entity.hoglin.hurt"),
        death: sound_id("minecraft:entity.hoglin.death"),
        step: sound_id("minecraft:entity.hoglin.step"),
    }
}

/// `getBaseExperienceReward`: 5, a baby 3 (the death path reads [`xp_reward`]).
pub fn experience_reward(cx: &mut MobCtx<'_>) -> i32 {
    xp_reward(cx.mob()).unwrap_or(0)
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

/// `isFood`: `#minecraft:hoglin_food`.
pub fn is_food(item: ItemId) -> bool {
    super::cow::item_tagged(item, "minecraft:hoglin_food")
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

/// `removeWhenFarAway`: always.
pub fn remove_when_far_away(
    species: &crate::entity::mob::species::Species,
    named: bool,
) -> Option<bool> {
    let _ = (species, named);
    Some(true)
}

#[cfg(test)]
#[path = "hoglin_tests.rs"]
mod tests;
