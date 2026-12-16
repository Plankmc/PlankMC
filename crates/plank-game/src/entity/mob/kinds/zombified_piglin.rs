//! `minecraft:zombified_piglin` (M11c1 ZF): the neutral zombie of the nether.
//!
//! **Goals** ([`register_goals`]): the zombie's turtle egg attack 4, look at player 8, random
//! look 8, then spear use 1, zombie attack 2, water-avoiding stroll 7; targets: hurt by 1
//! (alerting the zombified piglins around), players it is angry at 2 (`isAngryAt`), reset
//! universal anger 3 (alerting the others).
//!
//! **Anger** (`NeutralMob`, [`super::super::anger`]): `customServerAiStep` adds the transient
//! `attacking` speed bonus (+0.05) while angry (not to a baby), counts down to the first angry
//! sound, updates the persistent anger (staying angry while the target is present) and, with a
//! target, every 4 to 6 seconds (`E.nextInt(41) + 80` ticks) alerts the zombified piglins
//! within the follow range (±10 vertically) without a target when it sees its target
//! (`TARGET_ATTACKED_NEARBY_ENTITY`). Taking a first target draws the first anger sound delay
//! (`E.nextInt(21)`) and the alert delay, before the change ([`before_target_set`]). The angry
//! sound plays at twice the volume and 1.8 × the voice pitch.
//!
//! **Spawning**: not in peaceful, not on a nether wart block. `finalizeSpawn` is the zombie's,
//! with a golden sword (a golden spear on `L.nextInt(20) == 0`) and no armour; its
//! `handleAttributes` sets no reinforcement chance (no draw). It is fire immune, does not burn
//! in daylight and does not convert in water.
//!
//! Known difference: Paper's `PigZombieAngerEvent` has no hook; zombified piglins do not keep
//! players from sleeping.
use plank_items::{ItemId, ItemStack};
use plank_nbt::Compound;
use plank_types::Vec3;

use super::super::anger::{self, NeutralAnger, ResetUniversalAngerGoal};
use super::super::sounds::MobSoundSet;
use super::super::spawn::{Finalize, SpawnGroupData};
use super::super::species::ZombieData;
use super::super::{Mob, MobCtx};
use crate::attribute::{AttributeModifier, Operation};
use crate::entity::EntityRef;
use crate::entity::ai::brain::Brain;
use crate::entity::ai::control::{JumpControl, MoveControl};
use crate::entity::ai::goal::combat::{MeleeAttackGoal, MeleeKind, SpearUseGoal};
use crate::entity::ai::goal::movement::RandomStrollGoal;
use crate::entity::ai::goal::target::{
    EntityClass, HurtByTargetGoal, NearestAttackableTargetGoal, TargetSelector,
};
use crate::entity::ai::goal::{Flags, GoalKind};
use crate::entity::ai::{AiCx, LivingFacts, MobAi};
use crate::entity::data::SynchedData;
use crate::entity::lightning::ThunderOutcome;
use crate::entity::physics::movement::Landing;
use crate::hooks::TargetReason;
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::InteractionResult;
use crate::living::damage::{DamageSource, HurtOutcome};
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;
use plank_items::components::equippable::EquipmentSlot;

/// `ZombifiedPiglin`'s fields.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ZombifiedPiglinData {
    /// The zombie fields.
    pub zombie: ZombieData,
    /// `NeutralMob`'s persistent anger.
    pub anger: NeutralAnger,
    /// `playFirstAngerSoundIn`.
    pub first_anger_sound_in: i32,
    /// `ticksUntilNextAlert`.
    pub ticks_until_next_alert: i32,
    /// `isAngry()` at the last server AI step (the ambient sound reads it).
    pub angry: bool,
}

impl ZombifiedPiglinData {
    /// `readAdditionalSaveData`: the zombie's keys, then the anger.
    pub fn load(&mut self, nbt: &Compound) {
        super::zombie::load_data_with(&mut self.zombie, nbt, false, false);
        self.anger.load(nbt);
    }

    /// `addAdditionalSaveData`: the zombie's keys, then the anger.
    pub fn save(&self, out: &mut Compound) {
        super::zombie::save_data_with(&self.zombie, out, false, false);
        self.anger.save(out);
    }
}

/// The NBT keys the kind's codec owns (the anger's; the zombie's are in the species keys).
pub const KEYS: &[&str] = anger::KEYS;

/// `SPEED_MODIFIER_ATTACKING_ID`.
const ATTACKING: &str = "minecraft:attacking";
/// `minecraft:movement_speed`.
const MOVEMENT_SPEED: &str = "minecraft:movement_speed";

fn data_mut<'a>(cx: &'a mut MobCtx<'_>) -> Option<&'a mut ZombifiedPiglinData> {
    match &mut cx.mob_mut().species {
        super::super::species::Species::ZombifiedPiglin(data) => Some(data),
        _ => None,
    }
}

/// `ZombifiedPiglin.populateDefaultEquipmentSlots`: a golden sword, a golden spear on
/// `L.nextInt(20) == 0`.
pub(crate) fn populate_equipment(fin: &mut Finalize<'_, '_>) {
    let item = if fin.l().next_int_bounded(20) == 0 {
        "minecraft:golden_spear"
    } else {
        "minecraft:golden_sword"
    };
    fin.equip(EquipmentSlot::Mainhand, item);
}

/// `ZombifiedPiglin.setTarget`'s part before the change: taking a first target (no valid one
/// before) draws the first anger sound delay (0 to 20 ticks) and the alert delay (80 to 120).
pub fn before_target_set(cx: &mut MobCtx<'_>, target: Option<EntityRef>) {
    if cx.entity().is_none()
        || !matches!(
            cx.mob().species,
            super::super::species::Species::ZombifiedPiglin(_)
        )
    {
        return;
    }
    if cx.target().is_some() || target.is_none() {
        return;
    }
    let first = cx.e().next_int(21);
    let alert = cx.e().next_int(41) + 80;
    if let Some(data) = data_mut(cx) {
        data.first_anger_sound_in = first;
        data.ticks_until_next_alert = alert;
    }
}

/// `playAngerSound`: the angry sound at twice the volume, 1.8 × the voice pitch.
fn play_anger_sound(cx: &mut MobCtx<'_>) {
    let pitch = super::super::sounds::voice_pitch(cx) * 1.8;
    if let Some(sound) = super::zombie::sound("minecraft:entity.zombified_piglin.angry") {
        cx.sound(sound, 2.0, pitch);
    }
}

/// `maybeAlertOthers`: the countdown, then with the target in sight `alertOthers`, and a new
/// delay.
fn maybe_alert_others(cx: &mut AiCx<'_, '_>) {
    let ticks = data_mut(cx.mob).map_or(0, |data| data.ticks_until_next_alert);
    if ticks > 0 {
        if let Some(data) = data_mut(cx.mob) {
            data.ticks_until_next_alert -= 1;
        }
        return;
    }
    if let Some(target) = cx.mob.target()
        && cx.sensing.has_line_of_sight(cx.mob, target)
    {
        alert_others(cx.mob, target);
    }
    let next = cx.mob.e().next_int(41) + 80;
    if let Some(data) = data_mut(cx.mob) {
        data.ticks_until_next_alert = next;
    }
}

/// `alertOthers`: every other zombified piglin in the follow range box (±10 vertically) around
/// the unit cube at the mob, without a target, gets `target` (`TARGET_ATTACKED_NEARBY_ENTITY`;
/// scoreboard teams are not modelled).
pub fn alert_others(cx: &mut MobCtx<'_>, target: EntityRef) {
    let type_id = cx.type_id();
    for id in anger::same_type_nearby(cx, type_id) {
        let mut other = MobCtx {
            world: &mut *cx.world,
            players: &mut *cx.players,
            id,
        };
        if other.target().is_none() {
            other.set_target(Some(target), TargetReason::TargetAttackedNearbyEntity);
        }
    }
}

/// `registerGoals`: see the module documentation.
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    let _ = type_id;
    super::zombie::register_base_goals(ai);
    let goals = &mut ai.goals;
    goals.add(
        1,
        GoalKind::SpearUse(SpearUseGoal::new(1.0, 1.0, 10.0, 2.0)),
    );
    goals.add(
        2,
        GoalKind::MeleeAttack(MeleeAttackGoal::new(MeleeKind::Zombie, 1.0, false)),
    );
    goals.add(
        7,
        GoalKind::RandomStroll(RandomStrollGoal::water_avoiding(1.0)),
    );
    let targets = &mut ai.targets;
    targets.add(
        1,
        GoalKind::HurtByTarget(HurtByTargetGoal::new(Vec::new()).alert_others(Vec::new())),
    );
    targets.add(
        2,
        GoalKind::NearestAttackableTarget(NearestAttackableTargetGoal::new(
            EntityClass::Player,
            10,
            true,
            false,
            TargetSelector::AngryAt,
        )),
    );
    targets.add(
        3,
        GoalKind::ZombifiedPiglin(ZombifiedPiglinGoal::ResetUniversalAnger(
            ResetUniversalAngerGoal::new(true),
        )),
    );
}

/// The constructor's species draws from `E` after the goals.
pub fn constructor_draws(ai: &mut MobAi, e: &mut JavaRandom) {
    let _ = (ai, e);
}

/// `finalizeSpawn`: the zombie's (its own equipment and attributes: see the module
/// documentation).
pub(crate) fn finalize(
    fin: &mut Finalize<'_, '_>,
    group: &mut SpawnGroupData,
    pos: Vec3,
    yaw: f32,
) {
    fin.zombie(group, pos, yaw);
}

/// The synched values the record decides.
pub fn sync_data(type_id: i32, data: &ZombifiedPiglinData, synched: &mut SynchedData) {
    let _ = (type_id, data, synched);
}

/// `checkZombifiedPiglinSpawnRules`: not peaceful, not on a nether wart block.
pub fn check_spawn_rules(
    world: &dyn BlockWorld,
    type_id: i32,
    reason: crate::hooks::SpawnReason,
    pos: plank_types::BlockPos,
    l: &mut dyn crate::loot::random::RandomSource,
) -> bool {
    let _ = (type_id, reason, l);
    let below = world.state(plank_types::BlockPos::new(pos.x, pos.y - 1, pos.z));
    world.context_ref().environment.difficulty != 0
        && crate::blocks::families::state::name(below) != "minecraft:nether_wart_block"
}

/// `customServerAiStep`: see the module documentation.
#[allow(
    clippy::needless_pass_by_value,
    reason = "the dispatch's signature; a goal mob has no brain"
)]
pub fn custom_server_ai_step(cx: &mut AiCx<'_, '_>, brain: Option<&mut Brain>) {
    debug_assert!(brain.is_none());
    let angry = anger::is_angry(cx.mob);
    let baby = cx.mob.mob().is_baby();
    if let Some(data) = data_mut(cx.mob) {
        data.angry = angry;
    }
    let has = cx
        .mob
        .mob()
        .living
        .attributes
        .has_modifier(MOVEMENT_SPEED, ATTACKING);
    if angry {
        if !baby && !has {
            cx.mob.mob_mut().living.attributes.add_modifier(
                MOVEMENT_SPEED,
                AttributeModifier::new(ATTACKING, 0.05, Operation::AddValue),
                false,
            );
        }
        let first = data_mut(cx.mob).map_or(0, |data| data.first_anger_sound_in);
        if first > 0 {
            if let Some(data) = data_mut(cx.mob) {
                data.first_anger_sound_in -= 1;
            }
            if first == 1 {
                play_anger_sound(cx.mob);
            }
        }
    } else if has {
        cx.mob
            .mob_mut()
            .living
            .attributes
            .remove_modifier(MOVEMENT_SPEED, ATTACKING);
    }
    anger::update_persistent_anger(cx.mob, true);
    if cx.mob.entity().is_some() && cx.mob.target().is_some() {
        maybe_alert_others(cx);
    }
}

/// The species part of `aiStep` before `LivingEntity.aiStep`: Paper's initial anger of a
/// loaded mob (and the legacy `AngerTime`).
pub fn pre_ai_step(cx: &mut MobCtx<'_>) {
    anger::tick_initial(cx);
}

/// The species part of `aiStep` (`Zombie.tick`'s tail): no drowning conversion, the living
/// flags.
pub fn ai_step(cx: &mut MobCtx<'_>) {
    super::skeleton::sync_living_flags(cx);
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

/// The species part of `hurtServer` after the living one: the zombie's reinforcements (its
/// chance is 0: only the roll is drawn on hard).
pub fn after_hurt(cx: &mut MobCtx<'_>, source: &DamageSource, outcome: &HurtOutcome) {
    super::zombie::on_hurt(cx, source, outcome);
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

/// The mob's sound events (the angry ambient sound while angry).
pub fn sounds(mob: &Mob, type_id: i32) -> MobSoundSet {
    let _ = type_id;
    let sound = super::zombie::sound;
    let angry = matches!(
        &mob.species,
        super::super::species::Species::ZombifiedPiglin(data) if data.angry
    );
    MobSoundSet {
        ambient: sound(if angry {
            "minecraft:entity.zombified_piglin.angry"
        } else {
            "minecraft:entity.zombified_piglin.ambient"
        }),
        hurt: sound("minecraft:entity.zombified_piglin.hurt"),
        death: sound("minecraft:entity.zombified_piglin.death"),
        step: sound("minecraft:entity.zombie.step"),
    }
}

/// `getBaseExperienceReward`: the zombie's.
pub fn experience_reward(cx: &mut MobCtx<'_>) -> i32 {
    super::zombie::experience_reward(cx)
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

/// The kind's own goals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ZombifiedPiglinGoal {
    /// `ResetUniversalAngerTargetGoal` (alerting the others).
    ResetUniversalAnger(ResetUniversalAngerGoal),
}

impl ZombifiedPiglinGoal {
    /// Every goal of the enum, in declaration order.
    pub const ALL: &'static [Self] = &[Self::ResetUniversalAnger(ResetUniversalAngerGoal::new(
        true,
    ))];

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        match self {
            Self::ResetUniversalAnger(goal) => goal.flags(),
        }
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        match self {
            Self::ResetUniversalAnger(goal) => goal.java_name(),
        }
    }

    /// `canUse`.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::ResetUniversalAnger(goal) => goal.can_use(cx),
        }
    }

    /// `canContinueToUse` (`canUse`).
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.can_use(cx)
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::ResetUniversalAnger(goal) => goal.start(cx),
        }
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        let _ = (self, cx);
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        let _ = (self, cx);
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}
