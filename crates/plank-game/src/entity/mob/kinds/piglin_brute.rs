//! `minecraft:piglin_brute` (M11c1 PG): its brain (`PiglinBruteAi`), its home and
//! zombification.
//!
//! **Brain.** Sensors, in order: nearest living entities, nearest players, nearest items, hurt
//! by, the brute sensor; also registered: `nearest_visible_adult_piglins`. CORE (0..3): look at
//! the target (45..90), move to the walk target, open doors, stop being angry at a dead target.
//! IDLE (10..13): attack the nearest valid target ([`find_nearest_valid_attack_target`]: the
//! anger target, the nearest visible targetable player, the nemesis; no gold rule), one of the
//! look one-shots (a player, a piglin, a brute, anyone within 8) or nothing (30..60), one of
//! stroll (0.6), walk to a piglin or a brute (8, 0.6, 2), stroll to its home (0.6, 2, within
//! 100), stroll around its home (0.6, within 5) or nothing (30..60), look at and interact with a
//! player within 4. FIGHT (an attack target): stop attacking a target that is no longer the
//! nearest valid one, walk to the target (1.0), melee every 20 ticks. After each brain tick the
//! activity is the first valid of FIGHT and IDLE; entering FIGHT, and each tick with chance
//! 0.0125 (`L`) while fighting, it plays its angry sound.
//!
//! **Hurt** by a living entity that is no piglin or brute: it retaliates
//! ([`super::piglin_ai::maybe_retaliate`]).
//!
//! **Other.** Health 50, attack 7, follow range 12; `finalizeSpawn` remembers the spawn block
//! as its `home` and gives it a golden axe, then `Mob`'s part. It never barters, only picks up
//! golden axes, gives 20 experience plus the equipment bonus, and zombifies like the piglin
//! (without an inventory).

use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ItemId, ItemStack};
use plank_nbt::Compound;
use plank_types::Vec3;

use super::super::sounds::{MobSoundSet, sound_id};
use super::super::spawn::{Finalize, SpawnGroupData};
use super::super::species::Species;
use super::super::{Mob, MobCtx};
use super::piglin_ai as ai;
use super::piglin_brute_ai::{StrollAroundPoi, StrollToPoi};
use crate::entity::EntityRef;
use crate::entity::ai::brain::activity::{Activity, ActivitySpec};
use crate::entity::ai::brain::behavior::{BehaviorNode, GateBehavior};
use crate::entity::ai::brain::behaviors::anger::StopBeingAngryIfTargetDead;
use crate::entity::ai::brain::behaviors::combat::{
    MeleeAttack, SetWalkTargetFromAttackTargetIfTargetOutOfReach, StartAttacking,
    StopAttackingIfTargetInvalid, StopCondition, TargetFinder,
};
use crate::entity::ai::brain::behaviors::door::InteractWithDoor;
use crate::entity::ai::brain::behaviors::interact::{
    EntityFilter, InteractWith, SetEntityLookTarget, SetLookAndInteract,
};
use crate::entity::ai::brain::behaviors::look::LookAtTargetSink;
use crate::entity::ai::brain::behaviors::stroll::RandomStroll;
use crate::entity::ai::brain::behaviors::walk::MoveToTargetSink;
use crate::entity::ai::brain::memory::{Memories, MemoryId, MemoryStatus, MemoryValue};
use crate::entity::ai::brain::sensor::SensorKind;
use crate::entity::ai::brain::{Brain, BrainSpec};
use crate::entity::ai::control::{JumpControl, MoveControl};
use crate::entity::ai::{AiCx, LivingFacts, MobAi};
use crate::entity::data::{DataValue, SynchedData, index};
use crate::entity::lightning::ThunderOutcome;
use crate::entity::physics::movement::Landing;
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::InteractionResult;
use crate::living::damage::{DamageSource, HurtOutcome};
use crate::loot::random::RandomSource;
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;

/// `PiglinBrute`'s and `AbstractPiglin`'s fields (the mirror is not saved).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PiglinBruteData {
    /// `DATA_IMMUNE_TO_ZOMBIFICATION` (saved `IsImmuneToZombification`).
    pub immune_to_zombification: bool,
    /// `timeInOverworld` (saved `TimeInOverworld`).
    pub time_in_overworld: i32,
    /// Mirror: the brain's active non-core activity after the last activity update.
    pub activity: Option<Activity>,
}

impl PiglinBruteData {
    /// `readAdditionalSaveData`'s species part.
    pub fn load(&mut self, nbt: &Compound) {
        self.immune_to_zombification = nbt.boolean("IsImmuneToZombification").unwrap_or(false);
        self.time_in_overworld = nbt.int("TimeInOverworld").unwrap_or(0);
    }

    /// `addAdditionalSaveData`'s species part.
    pub fn save(&self, out: &mut Compound) {
        out.insert("IsImmuneToZombification", self.immune_to_zombification);
        out.insert("TimeInOverworld", self.time_in_overworld);
    }
}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &["IsImmuneToZombification", "TimeInOverworld"];

/// `PiglinBruteAi.ACTIVITY_SOUND_LIKELIHOOD_PER_TICK`.
const ACTIVITY_SOUND_CHANCE: f64 = 0.0125;
/// The sensors, in list order.
const SENSORS: &[SensorKind] = &[
    SensorKind::NearestLivingEntities,
    SensorKind::NearestPlayers,
    SensorKind::NearestItems,
    SensorKind::HurtBy,
    SensorKind::PiglinBruteSpecific,
];

/// The brain spec of a brute (see the module documentation).
pub fn brain_spec() -> BrainSpec {
    let core = ActivitySpec::from_priority(
        Activity::Core,
        0,
        vec![
            LookAtTargetSink::node(45, 90),
            MoveToTargetSink::node(150, 250),
            InteractWithDoor::node(),
            StopBeingAngryIfTargetDead::node(),
        ],
    );
    let look = |name: &'static str| SetEntityLookTarget::node(EntityFilter::Type(name), 8.0);
    let idle = ActivitySpec::from_priority(
        Activity::Idle,
        10,
        vec![
            StartAttacking::node(TargetFinder(find_nearest_valid_attack_target)),
            BehaviorNode::Gate(GateBehavior::run_one(
                Vec::new(),
                vec![
                    (look("minecraft:player"), 1),
                    (look("minecraft:piglin"), 1),
                    (look("minecraft:piglin_brute"), 1),
                    (SetEntityLookTarget::node(EntityFilter::Any, 8.0), 1),
                    (BehaviorNode::do_nothing(30, 60), 1),
                ],
            )),
            BehaviorNode::Gate(GateBehavior::run_one(
                Vec::new(),
                vec![
                    (RandomStroll::node(0.6), 2),
                    (InteractWith::node("minecraft:piglin", 8, 0.6, 2), 2),
                    (InteractWith::node("minecraft:piglin_brute", 8, 0.6, 2), 2),
                    (StrollToPoi::node(0.6, 2, 100), 2),
                    (StrollAroundPoi::node(0.6, 5), 2),
                    (BehaviorNode::do_nothing(30, 60), 1),
                ],
            )),
            SetLookAndInteract::node("minecraft:player", 4),
        ],
    );
    let fight = ActivitySpec::from_priority(
        Activity::Fight,
        10,
        vec![
            StopAttackingIfTargetInvalid::node_with(StopAttackingIfTargetInvalid {
                stop_when: Some(StopCondition(not_nearest_valid_attack_target)),
                ..StopAttackingIfTargetInvalid::default()
            }),
            SetWalkTargetFromAttackTargetIfTargetOutOfReach::node(1.0),
            MeleeAttack::node(20),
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

/// `PiglinBruteAi.findNearestValidAttackTarget` (see the module documentation).
pub fn find_nearest_valid_attack_target(
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
) -> Option<EntityRef> {
    let mem = ai::Mem::Brain(memories, None);
    if let Some(angry) = ai::angry_at(cx.mob, &mem)
        && ai::attackable_ignoring_sight(cx.mob, &mem, angry)
    {
        return Some(angry);
    }
    memories
        .entity(MemoryId::NearestVisibleAttackablePlayer)
        .or_else(|| memories.entity(MemoryId::NearestVisibleNemesis))
}

fn not_nearest_valid_attack_target(
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
    target: &LivingFacts,
) -> bool {
    find_nearest_valid_attack_target(cx, memories) != Some(target.entity)
}

/// `registerGoals` of a fresh brute: its brain (built without drawing) and `AbstractPiglin`'s
/// navigation.
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    let _ = type_id;
    let mut brain = Brain::new(&brain_spec(), &mut JavaRandom::new(0));
    brain
        .memories
        .register(MemoryId::NearestVisibleAdultPiglins);
    ai.brain = Some(Box::new(brain));
    super::piglin::abstract_piglin_navigation(ai);
}

/// The constructor's species draws from `E` after the goals: none.
pub fn constructor_draws(ai: &mut MobAi, e: &mut JavaRandom) {
    let _ = (ai, e);
}

fn data(mob: &Mob) -> Option<&PiglinBruteData> {
    match &mob.species {
        Species::PiglinBrute(data) => Some(data),
        _ => None,
    }
}

fn data_mut<'a>(cx: &'a mut MobCtx<'_>) -> Option<&'a mut PiglinBruteData> {
    match &mut cx.mob_mut().species {
        Species::PiglinBrute(data) => Some(data),
        _ => None,
    }
}

/// The brute's `xpReward` (20, the equipment bonus on top); `None` for other mobs.
pub fn xp_reward(mob: &Mob) -> Option<i32> {
    matches!(mob.species, Species::PiglinBrute(_)).then_some(20)
}

/// `finalizeSpawn`: the home at the spawn block, a golden axe, then `Mob`'s part.
pub(crate) fn finalize(
    fin: &mut Finalize<'_, '_>,
    group: &mut SpawnGroupData,
    pos: Vec3,
    yaw: f32,
) {
    let _ = yaw;
    let dimension = fin.world.context_ref().environment.dimension.to_owned();
    let home = MemoryValue::GlobalPos {
        dimension,
        pos: crate::entity::ai::brain::behaviors::containing(pos),
    };
    if let Some(brain) = fin
        .mob
        .ai
        .as_deref_mut()
        .and_then(|ai| ai.brain.as_deref_mut())
    {
        brain.memories.set(MemoryId::Home, home);
    }
    fin.equip(EquipmentSlot::Mainhand, "minecraft:golden_axe");
    fin.generic(group);
}

/// The synched values the record decides: `DATA_IMMUNE_TO_ZOMBIFICATION`.
pub fn sync_data(type_id: i32, data: &PiglinBruteData, synched: &mut SynchedData) {
    if let Some(slot) = index(type_id, "DATA_IMMUNE_TO_ZOMBIFICATION") {
        if data.immune_to_zombification {
            synched.set(slot, DataValue::Boolean(true));
        } else {
            synched.reset(slot);
        }
    }
}

/// The brute's spawn rule: none is registered (`SpawnPlacements` lets it spawn anywhere a
/// spawner or an egg asks; no biome spawns it naturally).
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

/// `playActivitySound`: the angry sound while fighting.
fn play_activity_sound(cx: &mut MobCtx<'_>, activity: Option<Activity>) {
    if activity == Some(Activity::Fight) {
        super::hoglin::make_sound(cx, "minecraft:entity.piglin_brute.angry");
    }
}

/// `customServerAiStep`: the brain tick, the activity update, the chance of an activity sound,
/// then the zombification.
pub fn custom_server_ai_step(cx: &mut AiCx<'_, '_>, brain: Option<&mut Brain>) {
    let Some(brain) = brain else {
        return;
    };
    brain.tick(cx);
    let old = brain.active_non_core();
    brain.set_active_activity_to_first_valid(&[Activity::Fight, Activity::Idle]);
    let new = brain.active_non_core();
    if let Some(data) = data_mut(cx.mob) {
        data.activity = new;
    }
    if old != new {
        play_activity_sound(cx.mob, new);
    }
    super::hoglin::sync_brain_target(cx.mob, &brain.memories);
    if f64::from(cx.mob.l().next_float()) < ACTIVITY_SOUND_CHANCE {
        play_activity_sound(cx.mob, new);
    }
    let immune = data(cx.mob.mob()).is_some_and(|d| d.immune_to_zombification);
    let converting = super::piglin::is_converting(cx.mob, immune);
    let time = data_mut(cx.mob).map_or(0, |data| {
        data.time_in_overworld = if converting {
            data.time_in_overworld + 1
        } else {
            0
        };
        data.time_in_overworld
    });
    if time > super::piglin::CONVERSION_TIME {
        if cx.mob.environment().difficulty != 0 {
            super::hoglin::make_sound(
                cx.mob,
                "minecraft:entity.piglin_brute.converted_to_zombified",
            );
        }
        super::piglin::finish_conversion(cx.mob, &brain.memories);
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

/// `PiglinBrute.hurtServer`'s part after the living one: an attacker that is no piglin or
/// brute is retaliated against.
pub fn after_hurt(cx: &mut MobCtx<'_>, source: &DamageSource, outcome: &HurtOutcome) {
    if !outcome.hurt {
        return;
    }
    let Some(attacker) = source.causing else {
        return;
    };
    let Some(facts) = cx.living(attacker) else {
        return;
    };
    if matches!(
        crate::entity::types::type_name(facts.type_id),
        Some("minecraft:piglin" | "minecraft:piglin_brute")
    ) {
        return;
    }
    ai::with_own(cx, |cx, mem| ai::maybe_retaliate(cx, mem, attacker, false));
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

/// The mob's sound events: the ambient sound only while idle.
pub fn sounds(mob: &Mob, type_id: i32) -> MobSoundSet {
    let _ = type_id;
    let idle = data(mob)
        .and_then(|d| d.activity)
        .is_none_or(|a| a == Activity::Idle);
    MobSoundSet {
        ambient: idle
            .then(|| sound_id("minecraft:entity.piglin_brute.ambient"))
            .flatten(),
        hurt: sound_id("minecraft:entity.piglin_brute.hurt"),
        death: sound_id("minecraft:entity.piglin_brute.death"),
        step: sound_id("minecraft:entity.piglin_brute.step"),
    }
}

/// `getBaseExperienceReward`: 20 plus the equipment bonus (the death path reads
/// [`xp_reward`]).
pub fn experience_reward(cx: &mut MobCtx<'_>) -> i32 {
    let reward = xp_reward(cx.mob()).unwrap_or(0);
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

/// `removeWhenFarAway`: the shared rule.
pub fn remove_when_far_away(
    species: &crate::entity::mob::species::Species,
    named: bool,
) -> Option<bool> {
    let _ = (species, named);
    None
}
