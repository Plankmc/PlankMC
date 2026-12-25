//! The camel base (M11c1 design 4.7, MR): what `Camel` and `AbstractHorse` give the camel husk
//! here and the camel species in M11d.
//!
//! * **State** ([`CamelState`]): `AbstractHorse`'s saved keys (`EatingHaystack`, `Bred`,
//!   `Temper`, `Tame`, always written true: a camel `isTamed`, and `Owner`, the horse
//!   base's `EntityReference` UUID) and the camel's synched `LastPoseTick`
//!   (`LAST_POSE_CHANGE_TICK`: negative while it sits) and `DASH`.
//! * **Pose**: `sitDown`, `standUp` and `standUpInstantly` set the pose, the synched tick and
//!   the box (sitting: the camel's width and its height minus 1.43, eyes at 0.845);
//!   `refuseToMove` while sitting or in a pose transition (40 ticks sitting down, 52 standing
//!   up). Its travel then keeps only the vertical part on the ground, the head is clamped to
//!   the body, and its move control stands it up when it has a wanted position.
//! * **Brain** ([`brain_spec`]): `CamelAi`'s core (swim, `CamelPanic`, look and walk sinks,
//!   the temptation and gaze cooldowns) and idle activities (look at players, make love,
//!   temptation or follow an adult, look around, then a stroll, a walk to the look target,
//!   `RandomSitting` or nothing); the walks are `triggerIf(!refuseToMove)`.
//! * **Ticks**: `AbstractHorse.aiStep`'s draws (the tail `nextInt(200)` before the living
//!   step, then the heal `nextInt(900)` and the grass eating `nextInt(300)` on a grass block);
//!   `Camel.tick`'s dash reset and cooldown, head clamp and standing up in water; the look
//!   control does nothing while a passenger controls it.
//! * **Riders**: up to three passengers (`canAddPassenger`: at most two before), the driver at
//!   the front (`z` 0.5), the others behind (`−0.7`, an animal `+0.2`), at the body anchor
//!   height of the pose animation.
//!
//! Not here (M11d): player riding, saddles, the dash input, leashing, feeding and breeding
//! interactions, and the camel species itself.

use plank_nbt::Compound;

use super::super::species::Species;
use super::super::{Mob, MobCtx};
use crate::entity::ai::brain::activity::{Activity, ActivitySpec};
use crate::entity::ai::brain::behavior::{BehaviorKind, BehaviorNode, GateBehavior, OneShotKind};
use crate::entity::ai::brain::behaviors::cooldown::CountDownCooldownTicks;
use crate::entity::ai::brain::behaviors::look::{
    LookAtTargetSink, RandomLookAround, SetEntityLookTargetSometimes, player_type,
};
use crate::entity::ai::brain::behaviors::love::AnimalMakeLove;
use crate::entity::ai::brain::behaviors::memory_ops::MobPredicate;
use crate::entity::ai::brain::behaviors::panic::{AnimalPanic, PanicCauses};
use crate::entity::ai::brain::behaviors::stroll::RandomStroll;
use crate::entity::ai::brain::behaviors::swim::Swim;
use crate::entity::ai::brain::behaviors::temptation::FollowTemptation;
use crate::entity::ai::brain::behaviors::walk::{
    BabyFollowAdult, MoveToTargetSink, SetWalkTargetFromLookTarget,
};
use crate::entity::ai::brain::memory::{Memories, MemoryId, MemoryStatus};
use crate::entity::ai::brain::sensor::SensorKind;
use crate::entity::ai::brain::{Brain, BrainSpec};
use crate::entity::ai::{AiCx, MobAi};
use crate::entity::data::{DataValue, SynchedData, index};
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;
use crate::world::game_event::GameEvent;

/// `SITDOWN_DURATION_TICKS`.
pub const SIT_DOWN_TICKS: i64 = 40;
/// `STANDUP_DURATION_TICKS`.
pub const STAND_UP_TICKS: i64 = 52;
/// `MAX_HEAD_Y_ROT`.
pub const MAX_HEAD_YAW: f32 = 30.0;
/// `DASH_COOLDOWN_TICKS`.
pub const DASH_COOLDOWN_TICKS: i32 = 55;
/// `SITTING_HEIGHT_DIFFERENCE`.
const SITTING_HEIGHT_DIFFERENCE: f32 = 1.43;
/// `Pose.SITTING`'s id.
const POSE_SITTING: i32 = 10;
/// `AbstractHorse`'s eating flag in `DATA_ID_FLAGS`.
const FLAG_EATING: u8 = 16;
/// `AbstractHorse`'s tamed flag in `DATA_ID_FLAGS`.
const FLAG_TAME: u8 = 2;

/// The state of a camel (and of a camel husk).
#[derive(Debug, Clone, Default, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent flags of the camel and the horse base"
)]
pub struct CamelState {
    /// `LAST_POSE_CHANGE_TICK`: the game time of the last pose change, negated while sitting.
    pub last_pose_tick: i64,
    /// `DASH`.
    pub dashing: bool,
    /// `dashCooldown`.
    pub dash_cooldown: i32,
    /// `refuseToMove()` as the last tick left it (the riding hooks run during the next tick).
    pub refusing: bool,
    /// `isEating` (`EatingHaystack`).
    pub eating: bool,
    /// `eatingCounter`.
    pub eating_counter: i32,
    /// `isBred` (`Bred`).
    pub bred: bool,
    /// `Temper`.
    pub temper: i32,
    /// The `DATA_ID_FLAGS` tamed bit as loaded (`Tame`; a camel answers `isTamed` anyway).
    pub tame_flag: bool,
    /// The owner (`OwnableEntity.getOwner`'s UUID), when `Owner` is a canonical
    /// four-int array.
    pub owner: Option<u128>,
    /// The `Owner` tag exactly as read when it is not a canonical UUID (kept verbatim,
    /// like [`super::super::tame::TameData`]'s).
    raw_owner: Option<plank_nbt::Tag>,
    /// `tailCounter`.
    pub tail_counter: i32,
}

/// The keys the camel base owns.
pub const KEYS: &[&str] = &[
    "EatingHaystack",
    "Bred",
    "Temper",
    "Tame",
    "Owner",
    "LastPoseTick",
];

impl CamelState {
    /// `readAdditionalSaveData` of `AbstractHorse` and `Camel`.
    pub fn load(&mut self, nbt: &Compound) {
        self.eating = nbt.boolean("EatingHaystack").unwrap_or(false);
        self.bred = nbt.boolean("Bred").unwrap_or(false);
        self.temper = nbt.int("Temper").unwrap_or(0);
        self.tame_flag = nbt.boolean("Tame").unwrap_or(false);
        self.owner = None;
        self.raw_owner = None;
        if let Some(tag) = nbt.get("Owner") {
            match super::super::tame::owner_of(tag) {
                Some(uuid) => self.owner = Some(uuid),
                None => self.raw_owner = Some(tag.clone()),
            }
        }
        self.last_pose_tick = nbt.long("LastPoseTick").unwrap_or(0);
    }

    /// `addAdditionalSaveData` of `AbstractHorse` and `Camel`.
    pub fn save(&self, out: &mut Compound) {
        out.insert("EatingHaystack", self.eating);
        out.insert("Bred", self.bred);
        out.insert("Temper", self.temper);
        out.insert("Tame", true);
        match (&self.raw_owner, self.owner) {
            (Some(raw), _) => {
                out.insert("Owner", raw.clone());
            }
            (None, Some(uuid)) => {
                out.insert(
                    "Owner",
                    plank_nbt::Tag::IntArray(super::super::anger::uuid_to_ints(uuid).to_vec()),
                );
            }
            (None, None) => {}
        }
        out.insert("LastPoseTick", self.last_pose_tick);
    }

    /// `OwnableEntity.getOwner`'s UUID.
    pub const fn owner(&self) -> Option<u128> {
        self.owner
    }

    /// The `Owner` tag kept verbatim, when it was not a canonical UUID.
    pub fn raw_owner(&self) -> Option<&plank_nbt::Tag> {
        self.raw_owner.as_ref()
    }

    /// `isCamelSitting`.
    pub const fn sitting(&self) -> bool {
        self.last_pose_tick < 0
    }

    /// `getPoseTime` at `game_time`.
    pub const fn pose_time(&self, game_time: i64) -> i64 {
        game_time - self.last_pose_tick.abs()
    }

    /// `isInPoseTransition` at `game_time`.
    pub const fn in_pose_transition(&self, game_time: i64) -> bool {
        let limit = if self.sitting() {
            SIT_DOWN_TICKS
        } else {
            STAND_UP_TICKS
        };
        self.pose_time(game_time) < limit
    }

    /// `refuseToMove` at `game_time`.
    pub const fn refuses_to_move(&self, game_time: i64) -> bool {
        self.sitting() || self.in_pose_transition(game_time)
    }
}

/// The camel state of `mob`, if it is a camel or a camel husk.
pub fn state(mob: &Mob) -> Option<&CamelState> {
    match &mob.species {
        Species::CamelHusk(data) => Some(&data.camel),
        Species::Camel(data) => Some(&data.camel),
        _ => None,
    }
}

fn state_mut(mob: &mut Mob) -> Option<&mut CamelState> {
    match &mut mob.species {
        Species::CamelHusk(data) => Some(&mut data.camel),
        Species::Camel(data) => Some(&mut data.camel),
        _ => None,
    }
}

/// Whether `mob` is a camel that refuses to move at `game_time`.
pub fn refuses_to_move(mob: &Mob, game_time: i64) -> bool {
    state(mob).is_some_and(|camel| camel.refuses_to_move(game_time))
}

/// The box of a camel in its pose (`getDefaultDimensions`): `None` while standing.
pub fn sitting_dimensions(species: &Species, width: f32, height: f32) -> Option<(f32, f32, f32)> {
    let camel = match species {
        Species::CamelHusk(data) => &data.camel,
        Species::Camel(data) => &data.camel,
        _ => return None,
    };
    if camel.sitting() {
        Some((width, height - SITTING_HEIGHT_DIFFERENCE, 0.845))
    } else {
        None
    }
}

/// The synched values of the camel base.
pub fn sync_data(type_id: i32, camel: &CamelState, synched: &mut SynchedData) {
    if let Some(slot) = index(type_id, "DASH") {
        if camel.dashing {
            synched.set(slot, DataValue::Boolean(true));
        } else {
            synched.reset(slot);
        }
    }
    if let Some(slot) = index(type_id, "LAST_POSE_CHANGE_TICK") {
        if camel.last_pose_tick == 0 {
            synched.reset(slot);
        } else {
            synched.set(slot, DataValue::Encoded(varlong(camel.last_pose_tick)));
        }
    }
    if let Some(slot) = index(type_id, "DATA_ID_FLAGS") {
        let flags = if camel.tame_flag { FLAG_TAME } else { 0 }
            | if camel.eating { FLAG_EATING } else { 0 };
        if flags == 0 {
            synched.reset(slot);
        } else {
            synched.set(slot, DataValue::Byte(flags));
        }
    }
    if let Some(slot) = index(type_id, "DATA_POSE") {
        if camel.sitting() {
            synched.set(slot, DataValue::Int(POSE_SITTING));
        } else {
            synched.reset(slot);
        }
    }
}

/// A `VarLong`'s wire bytes.
fn varlong(value: i64) -> Vec<u8> {
    #[allow(clippy::cast_sign_loss, reason = "the two's complement bits")]
    let mut bits = value as u64;
    let mut out = Vec::new();
    loop {
        #[allow(clippy::cast_possible_truncation, reason = "seven bits")]
        let byte = (bits & 0x7f) as u8;
        bits >>= 7;
        if bits == 0 {
            out.push(byte);
            return out;
        }
        out.push(byte | 0x80);
    }
}

/// Writes the camel's synched values and box into the stored record of `cx`.
fn refresh(cx: &mut MobCtx<'_>) {
    let type_id = cx.type_id();
    let Some(camel) = state(cx.mob()).cloned() else {
        return;
    };
    let species = cx.mob().species.clone();
    let (width, height, _) = super::super::scaled_dimensions(
        type_id,
        &species,
        cx.mob().is_baby(),
        super::super::scale_of(cx.mob()),
    );
    let base = cx.base_mut();
    base.width = width;
    base.height = height;
    sync_data(type_id, &camel, &mut base.data);
}

/// `resetLastPoseChangeTickToFullStand(time)`: `max(0, time − 53)`.
pub const fn full_stand_tick(time: i64) -> i64 {
    let tick = time - STAND_UP_TICKS - 1;
    if tick < 0 { 0 } else { tick }
}

fn set_pose_tick(cx: &mut MobCtx<'_>, tick: i64) {
    if let Some(camel) = state_mut(cx.mob_mut()) {
        camel.last_pose_tick = tick;
    }
    refresh(cx);
}

/// `sitDown`: the sit sound (`makeSound`), the entity action, the pose and the tick `−time`.
pub fn sit_down(cx: &mut MobCtx<'_>) {
    if state(cx.mob()).is_none_or(CamelState::sitting) {
        return;
    }
    make_sound(cx, sit_sound(cx.mob()));
    cx.game_event(GameEvent::ENTITY_ACTION);
    let time = cx.game_time();
    set_pose_tick(cx, -time);
}

/// `standUp`: the stand sound, the entity action, the pose and the tick `time`.
pub fn stand_up(cx: &mut MobCtx<'_>) {
    if !state(cx.mob()).is_some_and(CamelState::sitting) {
        return;
    }
    make_sound(cx, stand_sound(cx.mob()));
    cx.game_event(GameEvent::ENTITY_ACTION);
    let time = cx.game_time();
    set_pose_tick(cx, time);
}

/// `standUpInstantly`: standing, as if it stood up long ago.
pub fn stand_up_instantly(cx: &mut MobCtx<'_>) {
    if state(cx.mob()).is_none() {
        return;
    }
    cx.game_event(GameEvent::ENTITY_ACTION);
    let time = cx.game_time();
    set_pose_tick(cx, full_stand_tick(time));
}

/// `canCamelChangePose`: the box of the other pose is free of collisions
/// (`wouldNotSuffocateAtTargetPose`).
pub fn can_change_pose(cx: &MobCtx<'_>) -> bool {
    let Some(camel) = state(cx.mob()) else {
        return false;
    };
    let type_id = cx.type_id();
    let Some(info) = crate::entity::types::info(type_id) else {
        return false;
    };
    let height = if camel.sitting() {
        info.height
    } else {
        info.height - SITTING_HEIGHT_DIFFERENCE
    };
    let pos = cx.base().pos;
    let (half, height) = (f64::from(info.width) / 2.0, f64::from(height));
    // `makeBoundingBox` of the target pose, deflated by 1e-7.
    let aabb = [
        pos.x - half + 1.0e-7,
        pos.y + 1.0e-7,
        pos.z - half + 1.0e-7,
        pos.x + half - 1.0e-7,
        pos.y + height - 1.0e-7,
        pos.z + half - 1.0e-7,
    ];
    crate::entity::physics::collide::no_collision(
        cx.world.as_dyn(),
        &aabb,
        &crate::entity::physics::shapes::CollisionContext::empty(),
    )
}

fn sit_sound(mob: &Mob) -> &'static str {
    match mob.species {
        Species::CamelHusk(_) => "minecraft:entity.camel_husk.sit",
        _ => "minecraft:entity.camel.sit",
    }
}

fn stand_sound(mob: &Mob) -> &'static str {
    match mob.species {
        Species::CamelHusk(_) => "minecraft:entity.camel_husk.stand",
        _ => "minecraft:entity.camel.stand",
    }
}

fn dash_ready_sound(mob: &Mob) -> &'static str {
    match mob.species {
        Species::CamelHusk(_) => "minecraft:entity.camel_husk.dash_ready",
        _ => "minecraft:entity.camel.dash_ready",
    }
}

fn dash_sound(mob: &Mob) -> &'static str {
    match mob.species {
        Species::CamelHusk(_) => "minecraft:entity.camel_husk.dash",
        _ => "minecraft:entity.camel.dash",
    }
}

/// `makeSound(sound)`: the mob's volume and voice pitch (two entity random floats).
fn make_sound(cx: &mut MobCtx<'_>, name: &str) {
    let pitch = super::super::sounds::voice_pitch(cx);
    if let Some(sound) = super::super::sounds::sound_id(name) {
        let volume = super::super::living::sound_volume(cx.type_id());
        cx.sound(sound, volume, pitch);
    }
}

// =============================================================================================
// The brain
// =============================================================================================

/// `triggerIf(not(Camel::refuseToMove))`.
fn moves_freely(cx: &mut AiCx<'_, '_>, _: &mut Memories) -> bool {
    let time = cx.mob.game_time();
    !refuses_to_move(cx.mob.mob(), time)
}

/// The one-shot `node` run only while the camel does not refuse to move.
fn unless_refusing(node: BehaviorNode) -> BehaviorNode {
    match node {
        BehaviorNode::OneShot(kind) => BehaviorNode::OneShot(OneShotKind::TriggerIf(
            MobPredicate(moves_freely),
            Box::new(kind),
        )),
        other => other,
    }
}

const SENSORS: &[SensorKind] = &[
    SensorKind::NearestLivingEntities,
    SensorKind::HurtBy,
    SensorKind::FoodTemptations,
    SensorKind::NearestAdult,
];

/// `CamelAi`'s brain for a camel of type `type_id` (see the module documentation).
pub fn brain_spec(type_id: i32) -> BrainSpec {
    let _ = type_id;
    let camel_type = crate::entity::types::type_id("minecraft:camel").unwrap_or(-1);
    let core = ActivitySpec::from_priority(
        Activity::Core,
        0,
        vec![
            Swim::node(0.8),
            BehaviorNode::leaf(
                BehaviorKind::CamelPanic(CamelPanic(AnimalPanic::new(4.0, PanicCauses::All))),
                100,
                120,
            ),
            LookAtTargetSink::node(45, 90),
            MoveToTargetSink::node(150, 250),
            CountDownCooldownTicks::node(MemoryId::TemptationCooldownTicks),
            CountDownCooldownTicks::node(MemoryId::GazeCooldownTicks),
        ],
    );
    let tempted = FollowTemptation {
        baby_close_enough: 2.5,
        ..FollowTemptation::new(2.5, 3.5)
    };
    let idle = ActivitySpec::new(
        Activity::Idle,
        vec![
            (
                0,
                SetEntityLookTargetSometimes::node(player_type(), 6.0, (30, 60)),
            ),
            (1, AnimalMakeLove::node(camel_type, 1.0, 2)),
            (
                2,
                BehaviorNode::Gate(GateBehavior::run_one(
                    Vec::new(),
                    vec![
                        (FollowTemptation::node(tempted), 1),
                        (unless_refusing(BabyFollowAdult::node((5, 16), 2.5)), 1),
                    ],
                )),
            ),
            (3, RandomLookAround::node((150, 250), 30.0, 0.0, 0.0)),
            (
                4,
                BehaviorNode::Gate(GateBehavior::run_one(
                    vec![(MemoryId::WalkTarget, MemoryStatus::ValueAbsent)],
                    vec![
                        (unless_refusing(RandomStroll::node(2.0)), 1),
                        (
                            unless_refusing(SetWalkTargetFromLookTarget::node(2.0, 3)),
                            1,
                        ),
                        (
                            BehaviorNode::leaf(
                                BehaviorKind::CamelRandomSitting(RandomSitting),
                                60,
                                60,
                            ),
                            1,
                        ),
                        (BehaviorNode::do_nothing(30, 60), 1),
                    ],
                )),
            ),
        ],
    );
    BrainSpec {
        sensors: SENSORS,
        activities: vec![core, idle],
        core: Activity::Core,
        default: Activity::Idle,
    }
}

/// `registerGoals` of a fresh camel: its navigation floats and walks over fences (the
/// constructor's `setCanWalkOverFences(true)`), and its brain (built
/// without drawing: the constructor draws the sensor delays from the entity random next).
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    crate::entity::ai::Navigator::set_can_float(&mut ai.navigation, true);
    ai.navigation.set_can_walk_over_fences(true);
    ai.brain = Some(Box::new(Brain::new(
        &brain_spec(type_id),
        &mut JavaRandom::new(0),
    )));
}

/// `Camel.customServerAiStep`: the brain, then `updateActivity` (idle only).
pub fn custom_server_ai_step(cx: &mut AiCx<'_, '_>, brain: Option<&mut Brain>) {
    if let Some(brain) = brain {
        brain.tick(cx);
        brain.set_active_activity_to_first_valid(&[Activity::Idle]);
    }
}

/// `CamelAi.CamelPanic`: `AnimalPanic(4)` that does not start while a mob controls the camel,
/// and stands the camel up first.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CamelPanic(pub AnimalPanic);

impl CamelPanic {
    /// `entryCondition`.
    pub fn entry_condition(&self) -> &'static [(MemoryId, MemoryStatus)] {
        self.0.entry_condition()
    }

    /// `checkExtraStartConditions`: the panic's, and no mob controls it (`isMobControlled`).
    pub fn check_extra_start_conditions(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
    ) -> bool {
        self.0.check_extra_start_conditions(cx, memories) && !is_mob_controlled(cx.mob)
    }

    /// `start`: `standUpInstantly`, then the panic's start.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {
        stand_up_instantly(cx.mob);
        self.0.start(cx, memories, time);
    }

    /// `canStillUse`.
    pub fn can_still_use(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
        time: i64,
    ) -> bool {
        self.0.can_still_use(cx, memories, time)
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {
        self.0.tick(cx, memories, time);
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {
        self.0.stop(cx, memories, time);
    }
}

/// `isMobControlled`: the camel husk's first passenger is a mob (the camel's own answer, a
/// controlling mob passenger, is the same here).
pub fn is_mob_controlled(cx: &MobCtx<'_>) -> bool {
    cx.base().passenger_ids.first().is_some_and(|id| {
        matches!(
            cx.world.context_ref().entities.get(*id).map(|e| &e.kind),
            Some(crate::entity::EntityKind::Mob(_))
        )
    })
}

/// `CamelAi.RandomSitting(20)`: out of water, posed for 20 seconds, on the ground, with no
/// controlling passenger and room for the other pose, sits down (or stands up). It runs one
/// tick (no `canStillUse`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RandomSitting;

/// `minimalPoseTicks`.
const MINIMAL_POSE_TICKS: i64 = 20 * 20;

/// The start conditions of `RandomSitting`. A camel on a lead keeps its pose.
fn may_change_pose_at_random(cx: &mut MobCtx<'_>) -> bool {
    let time = cx.game_time();
    let Some(camel) = state(cx.mob()) else {
        return false;
    };
    let base = cx.base();
    !base.physics.in_water
        && camel.pose_time(time) >= MINIMAL_POSE_TICKS
        && !crate::entity::mob::leash::is_leashed(cx.mob())
        && base.on_ground
        && crate::entity::mount::controlling_passenger(cx.world.as_dyn(), cx.id).is_none()
        && can_change_pose(cx)
}

/// `Camel.onElasticLeashPull`: a pulled camel stops eating (the horse base), and a sitting
/// one that is not between poses and has room stands up.
pub fn on_elastic_pull(cx: &mut MobCtx<'_>) {
    if state(cx.mob()).is_some_and(|camel| camel.eating) {
        if let Some(camel) = state_mut(cx.mob_mut()) {
            camel.eating = false;
        }
        refresh(cx);
    }
    let time = cx.game_time();
    if state(cx.mob()).is_some_and(|camel| camel.sitting() && !camel.in_pose_transition(time))
        && can_change_pose(cx)
    {
        stand_up(cx);
    }
}

impl RandomSitting {
    /// `entryCondition`: none.
    pub fn entry_condition(&self) -> &'static [(MemoryId, MemoryStatus)] {
        let _ = self;
        &[]
    }

    /// `checkExtraStartConditions`.
    pub fn check_extra_start_conditions(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
    ) -> bool {
        let _ = (self, memories);
        may_change_pose_at_random(cx.mob)
    }

    /// `start`: stands up when sitting, else sits down unless panicking.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {
        let _ = (self, time);
        if state(cx.mob.mob()).is_some_and(CamelState::sitting) {
            stand_up(cx.mob);
        } else if !memories.has(MemoryId::IsPanicking) {
            sit_down(cx.mob);
        }
    }

    /// `canStillUse`: no.
    pub fn can_still_use(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
        time: i64,
    ) -> bool {
        let _ = (self, cx, memories, time);
        false
    }

    /// `tick`: nothing.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {
        let _ = (self, cx, memories, time);
    }

    /// `stop`: nothing.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {
        let _ = (self, cx, memories, time);
    }
}

// =============================================================================================
// Ticks and controls
// =============================================================================================

/// `AbstractHorse.aiStep` before the living step: the tail roll (`nextInt(200)`).
pub fn pre_ai_step(cx: &mut MobCtx<'_>) {
    if state(cx.mob()).is_none() {
        return;
    }
    if cx.e().next_int(200) == 0
        && let Some(camel) = state_mut(cx.mob_mut())
    {
        camel.tail_counter = 1;
    }
}

/// `AbstractHorse.aiStep` after the living step (alive only): the heal roll
/// (`nextInt(900)`, while not dying) and the grass eating (`nextInt(300)` when not eating and
/// carrying no one, on a grass block).
pub fn ai_step(cx: &mut MobCtx<'_>) {
    if state(cx.mob()).is_none() || !cx.entity().is_some_and(|e| e.base.is_alive()) {
        return;
    }
    roll_heal(cx, cx.mob().living.death_time);
    // Snapshot the eating and carrying state before the grazing attempt: the
    // refresh at the end still answers to the state as it was before this step.
    let was_eating = state(cx.mob()).is_some_and(|camel| camel.eating);
    let carrying_rider = !cx.base().passenger_ids.is_empty();
    maybe_begin_eating(cx, was_eating, carrying_rider);
    if advance_eating_counter(cx) || was_eating {
        refresh(cx);
    }
}

/// The heal roll: the draw always happens, and only a winning roll on a camel that
/// is not dying heals it.
fn roll_heal(cx: &mut MobCtx<'_>, death_time: i32) {
    if cx.e().next_int(900) == 0 && death_time == 0 {
        let id = cx.id;
        super::super::living::with_living(&mut *cx.world, id, |state, ctx| {
            crate::living::damage::heal(state, ctx, 1.0);
        });
    }
}

/// Starts eating when the camel is neither eating nor carrying anyone, its draw
/// wins, and the block below its feet is grass. The draw is skipped entirely while
/// eating or carrying.
fn maybe_begin_eating(cx: &mut MobCtx<'_>, already_eating: bool, carrying_rider: bool) {
    if already_eating || carrying_rider {
        return;
    }
    if cx.e().next_int(300) != 0 {
        return;
    }
    let feet = cx.base().block_pos();
    let below = plank_types::BlockPos::new(feet.x, feet.y - 1, feet.z);
    let grass = plank_data::blocks::block_of_state(cx.world.state(below))
        .is_some_and(|block| block.name == "minecraft:grass_block");
    if grass && let Some(camel) = state_mut(cx.mob_mut()) {
        camel.eating = true;
    }
}

/// Advances an eating camel's counter, ending the meal past fifty ticks; reports
/// whether the counter moved.
fn advance_eating_counter(cx: &mut MobCtx<'_>) -> bool {
    let Some(camel) = state_mut(cx.mob_mut()) else {
        return false;
    };
    if !camel.eating {
        return false;
    }
    camel.eating_counter += 1;
    if camel.eating_counter > 50 {
        camel.eating_counter = 0;
        camel.eating = false;
    }
    true
}

/// `Camel.tick` after the living tick (and `AbstractHorse.tick`'s tail counter): the dash ends
/// on the ground, in a liquid or riding once the cooldown is under 50; the cooldown counts
/// down and plays the dash-ready sound at 0; the head is clamped while it refuses to move; a
/// camel sitting in water stands up at once.
pub fn post_tick(cx: &mut MobCtx<'_>) {
    let Some(camel) = state(cx.mob()).cloned() else {
        return;
    };
    let base = cx.base();
    let (on_ground, in_liquid, riding) = (
        base.on_ground,
        // Lava is not tracked between ticks; the dash only starts
        // from a player (M11d).
        base.physics.in_water,
        base.vehicle.is_some(),
    );
    let mut ready = false;
    if let Some(state) = state_mut(cx.mob_mut()) {
        if state.tail_counter > 0 {
            state.tail_counter += 1;
            if state.tail_counter > 8 {
                state.tail_counter = 0;
            }
        }
        if state.dashing && state.dash_cooldown < 50 && (on_ground || in_liquid || riding) {
            state.dashing = false;
            // `onSyncedDataUpdated` of the flag: a cooldown that ran out starts again.
            if state.dash_cooldown == 0 {
                state.dash_cooldown = DASH_COOLDOWN_TICKS;
            }
        }
        if state.dash_cooldown > 0 {
            state.dash_cooldown -= 1;
            ready = state.dash_cooldown == 0;
        }
    }
    if camel.dashing != state(cx.mob()).is_some_and(|s| s.dashing) {
        refresh(cx);
    }
    if ready && let Some(sound) = super::super::sounds::sound_id(dash_ready_sound(cx.mob())) {
        // `level.playSound(null, blockPosition, sound, NEUTRAL, 1, 1)`: at the block centre.
        let block = cx.base().block_pos();
        let pos = plank_types::Vec3::new(
            f64::from(block.x) + 0.5,
            f64::from(block.y) + 0.5,
            f64::from(block.z) + 0.5,
        );
        cx.world
            .context()
            .events
            .entities
            .push(crate::entity::events::EntityEvent::Sound {
                sound,
                source: crate::world::events::SoundSource::Neutral,
                pos,
                volume: 1.0,
                pitch: 1.0,
                except: None,
            });
    }
    let time = cx.game_time();
    if refuses_to_move(cx.mob(), time) {
        crate::entity::ai::control::clamp_head_rotation_to_body(
            &mut cx.mob_mut().mob.body,
            MAX_HEAD_YAW,
        );
    }
    if state(cx.mob()).is_some_and(CamelState::sitting) && cx.base().physics.in_water {
        stand_up_instantly(cx);
    }
    // Cache the refusal for the riding hooks, which run without the game time.
    let time = cx.game_time();
    if let Some(state) = state_mut(cx.mob_mut()) {
        state.refusing = state.refuses_to_move(time);
    }
}

/// `Camel.travel`'s refusal: on the ground while it refuses to move, the horizontal motion and
/// input are dropped. Whether it applied.
pub fn refuse_travel(mob: &Mob, on_ground: bool, game_time: i64) -> bool {
    on_ground && refuses_to_move(mob, game_time)
}

/// `CamelMoveControl.tick`'s head: with a wanted position, unleashed, sitting, not in a pose
/// transition and with room, the camel stands up before the default move control runs.
pub fn move_control_tick(cx: &mut MobCtx<'_>, moves: &crate::entity::ai::control::MoveControl) {
    let time = cx.game_time();
    let Some(camel) = state(cx.mob()) else {
        return;
    };
    if moves.has_wanted()
        && !crate::entity::mob::leash::is_leashed(cx.mob())
        && camel.sitting()
        && !camel.in_pose_transition(time)
        && can_change_pose(cx)
    {
        stand_up(cx);
    }
}

/// `CamelLookControl.tick`: nothing while a passenger controls the camel.
pub fn look_control_frozen(world: &dyn BlockWorld, id: i32) -> bool {
    let camel = world.context_ref().entities.get(id).is_some_and(
        |e| matches!(&e.kind, crate::entity::EntityKind::Mob(mob) if state(mob).is_some()),
    );
    camel && crate::entity::mount::controlling_passenger(world, id).is_some()
}

/// `actuallyHurt`: a hurt that goes through stands the camel up at once; a refused hit
/// (cooldown, invulnerability, death) does nothing.
pub fn on_hurt(cx: &mut MobCtx<'_>, outcome: &crate::living::damage::HurtOutcome) {
    if outcome.hurt {
        stand_up_instantly(cx);
    }
}

/// `CamelBodyRotationControl`: the body does not turn while the camel refuses to move (it
/// sits or is in a pose transition).
pub fn body_rotation_frozen(mob: &Mob, game_time: i64) -> bool {
    state(mob).is_some_and(|camel| camel.refuses_to_move(game_time))
}

/// `Camel.finalizeSpawn`'s own part: the pose tick of a camel that stood up long ago.
pub fn finalize(mob: &mut Mob, game_time: i64) {
    if let Some(camel) = state_mut(mob) {
        camel.last_pose_tick = full_stand_tick(game_time);
    }
}

// =============================================================================================
// Riders
// =============================================================================================

/// `getPassengerAttachmentPoint` of a camel `vehicle` for its passenger `index` of `count`
/// (before the yaw rotation); `animal` when the passenger is an `Animal`.
pub fn passenger_attachment(
    vehicle: &crate::entity::Entity,
    index: usize,
    count: usize,
    animal: bool,
    game_time: i64,
) -> Option<plank_types::Vec3> {
    let crate::entity::EntityKind::Mob(mob) = &vehicle.kind else {
        return None;
    };
    let camel = state(mob)?;
    let driver = index == 0;
    let mut offset = 0.5_f32;
    if count > 1 {
        if !driver {
            offset = -0.7;
        }
        if animal {
            offset += 0.2;
        }
    }
    // The passenger point's scale is `getScale × getAgeScale` (a baby camel's age
    // scale is 0.6); the anchor's sit offset is the baby's own.
    let baby = mob.is_baby();
    let scale = super::super::scale_of(mob) * if baby { 0.6 } else { 1.0 };
    let height = body_anchor_y(camel, driver, vehicle.base.height, game_time, scale, baby);
    Some(plank_types::Vec3::new(
        0.0,
        height,
        f64::from(offset * scale),
    ))
}

/// `getBodyAnchorAnimationYOffset(isFront, 0, dimensions, scale)`.
fn body_anchor_y(
    camel: &CamelState,
    front: bool,
    height: f32,
    game_time: i64,
    scale: f32,
    baby: bool,
) -> f64 {
    let mut base = f64::from(height) - if baby { 0.09375 } else { 0.375 };
    let sitting_difference = SITTING_HEIGHT_DIFFERENCE * scale;
    let vertical_drop = sitting_difference - 0.2 * scale;
    let bottom = sitting_difference - vertical_drop;
    let transition = camel.in_pose_transition(game_time);
    let sitting = camel.sitting();
    if transition {
        let duration = if sitting {
            SIT_DOWN_TICKS
        } else {
            STAND_UP_TICKS
        };
        let (half, flex_offset) = if sitting {
            (28.0_f32, if front { 0.5_f32 } else { 0.1 })
        } else if front {
            (24.0, 0.6)
        } else {
            (32.0, 0.35)
        };
        #[allow(clippy::cast_precision_loss, reason = "vanilla's (float) cast")]
        let pose_time = (camel.pose_time(game_time) as f32).clamp(0.0, duration as f32);
        let first = pose_time < half;
        #[allow(clippy::cast_precision_loss, reason = "a small tick count")]
        let part = if first {
            pose_time / half
        } else {
            (pose_time - half) / (duration as f32 - half)
        };
        let flex = sitting_difference - flex_offset * vertical_drop;
        let (from, to) = if sitting {
            if first {
                (sitting_difference, flex)
            } else {
                (flex, bottom)
            }
        } else if first {
            (bottom - sitting_difference, bottom - flex)
        } else {
            (bottom - flex, 0.0)
        };
        base += f64::from(from + part * (to - from));
    }
    if sitting && !transition {
        base += f64::from(bottom);
    }
    base
}

/// `canAddPassenger`: a camel takes passengers while it has at most two.
pub const MAX_PASSENGERS_BEFORE_ADD: usize = 2;

// =============================================================================================
// Riding (M11d RD)
// =============================================================================================

/// `Saddleable.isSaddleable`: the camel family (the helper checks adult and alive).
pub fn can_use_saddle(mob: &Mob) -> bool {
    state(mob).is_some()
}

/// `getControllingPassenger() instanceof Player`: a saddled camel.
pub fn player_controls(mob: &Mob) -> bool {
    super::super::saddle::is_saddled(mob)
}

/// `tickRidden`: the rider's rotation unless it refuses to move. The official method also
/// stands a sitting camel up on the controller's `zza`, which only the rider's client sets,
/// so a server never does (measured against Paper 26.3 and 26.4).
pub fn tick_ridden(cx: &mut MobCtx<'_>, rider: i32) {
    let Some(rider_living) = cx.players.living(rider) else {
        return;
    };
    let Some(camel) = state(cx.mob()).cloned() else {
        return;
    };
    let time = cx.game_time();
    let (yaw, pitch) = if camel.refuses_to_move(time) {
        (cx.base().yaw, cx.base().pitch)
    } else {
        (rider_living.yaw, rider_living.pitch * 0.5)
    };
    {
        let base = cx.base_mut();
        base.yaw = yaw;
        base.pitch = pitch;
        base.old_yaw = yaw;
    }
    {
        let body = &mut cx.mob_mut().mob.body;
        body.head_yaw = yaw;
        body.old_head_yaw = yaw;
        body.body_yaw = yaw;
        body.old_body_yaw = yaw;
    }
}

/// `PlayerRideableJumping.canJump`: not while refusing to move, and saddled.
pub fn can_jump(mob: &Mob) -> bool {
    state(mob).is_some_and(|camel| !camel.refusing) && super::super::saddle::is_saddled(mob)
}

/// `handleStartJump`: the dash sound, the entity-action game event and the dash flag, whose
/// change starts the cooldown (`onSyncedDataUpdated`). The dash itself is the client's.
pub fn handle_start_jump(cx: &mut MobCtx<'_>) {
    make_sound(cx, dash_sound(cx.mob()));
    cx.game_event(GameEvent::ENTITY_ACTION);
    if let Some(state) = state_mut(cx.mob_mut()) {
        if !state.dashing && state.dash_cooldown == 0 {
            state.dash_cooldown = DASH_COOLDOWN_TICKS;
        }
        state.dashing = true;
    }
    refresh(cx);
}

/// `handleStopJump`: nothing.
pub fn handle_stop_jump(cx: &mut MobCtx<'_>) {
    let _ = cx;
}

/// `getJumpCooldown`: the dash cooldown (the camel's jump cooldown).
pub fn jump_cooldown(mob: &Mob) -> i32 {
    state(mob).map_or(0, |camel| camel.dash_cooldown)
}

/// `Camel.mobInteract`: the held item (saddle equips), food, else a ride when fewer than two
/// passengers; a sneaking player would open the horse screen, which the menu package owns.
/// Uneaten food returns `fedFood`'s result directly (the no-super `Pass`); a ride consumes
/// even when the mount is refused; anything else that cannot ride fails outright, except a baby holding a golden dandelion, which alone
/// reaches the `Animal` super (the age lock).
pub fn interact(
    cx: &mut MobCtx<'_>,
    player: i32,
    hand: crate::interaction::place_context::Hand,
) -> crate::interaction::use_on::InteractionResult {
    use crate::interaction::use_on::{InteractionResult, SwingSource};
    let held = super::super::steer::held_item(cx.world.as_dyn(), player, hand);
    if super::super::saddle::try_equip_from_use(cx, player, hand) {
        return InteractionResult::Success(SwingSource::Client);
    }
    // `isFood` is the kind's own: a camel husk eats other things.
    if super::is_food_for_mob(cx.mob(), cx.type_id(), held) {
        return if handle_eating(cx, player) {
            cx.consume_held();
            InteractionResult::Success(SwingSource::Server)
        } else {
            InteractionResult::PassNoSuper
        };
    }
    let passengers = cx.base().passenger_ids.len();
    let baby = cx.mob().is_baby();
    if passengers < 2 && !baby {
        // `AbstractHorse.doPlayerRide`: the grazing ends before the player sits down.
        if let Some(camel) = state_mut(cx.mob_mut()) {
            camel.eating = false;
        }
        refresh(cx);
        // Consumed whether or not the mount is allowed.
        crate::entity::mount::mount_player(cx.world, cx.players, player, cx.id);
        return InteractionResult::Consume;
    }
    let golden_holding =
        super::super::steer::player_facts(cx.world.as_dyn(), player).is_some_and(|facts| {
            facts
                .hands
                .iter()
                .any(|item| item.name() == "minecraft:golden_dandelion")
        });
    if baby && golden_holding {
        InteractionResult::Pass
    } else {
        InteractionResult::Fail
    }
}

/// `Camel.handleEating`: heals 2, sets a tamed adult in love, ages a baby up by 10 seconds;
/// the camel's eat sound (two `E` floats for its pitch) and the EAT game event when anything
/// happened. Whether it did.
fn handle_eating(cx: &mut MobCtx<'_>, player: i32) -> bool {
    use crate::entity::mob::breeding;
    let (could_heal, could_love, could_age) = {
        let mob = cx.mob();
        #[allow(
            clippy::cast_possible_truncation,
            reason = "the health attribute is float"
        )]
        let max_health = mob.living.attributes.value("minecraft:max_health") as f32;
        let age = mob.mob.ageable.map_or(0, |ageable| ageable.age);
        (
            mob.living.health < max_health,
            age == 0 && super::can_fall_in_love(mob),
            breeding::can_age_up(mob),
        )
    };
    if could_heal {
        let id = cx.id;
        super::super::living::with_living(&mut *cx.world, id, |state, ctx| {
            crate::living::damage::heal(state, ctx, 2.0);
        });
    }
    if could_love {
        breeding::set_in_love(cx, Some(player));
    }
    if could_age {
        breeding::age_up(cx, 10, false);
    }
    if !could_heal && !could_love && !could_age {
        return false;
    }
    play_eating_sound(cx);
    cx.game_event(GameEvent::EAT);
    true
}

/// `getEatingSound` at `1 + (E.nextFloat() - E.nextFloat()) * 0.2`.
fn play_eating_sound(cx: &mut MobCtx<'_>) {
    let name = match cx.mob().species {
        Species::CamelHusk(_) => "minecraft:entity.camel_husk.eat",
        _ => "minecraft:entity.camel.eat",
    };
    let pitch = 1.0 + (cx.e().next_float() - cx.e().next_float()) * 0.2;
    if let Some(sound) = super::super::sounds::sound_id(name) {
        cx.sound(sound, 1.0, pitch);
    }
}

/// `isFood`: `#minecraft:camel_food`.
pub fn is_food(item: plank_items::ItemId) -> bool {
    super::cow::item_tagged(item, "minecraft:camel_food")
}

/// `Camel.canMate`'s own part: both parents must be able to parent — a camel is always
/// tamed, so adult, of full health, not a vehicle and carrying nobody, and in love; the
/// species pair and the love are the shared checks.
pub fn can_mate(cx: &MobCtx<'_>, partner: i32) -> bool {
    fn can_parent(mob: &Mob, vehicle: bool, has_passengers: bool) -> bool {
        !mob.is_baby()
            && !vehicle
            && !has_passengers
            && mob.living.health >= mob.living.max_health()
            && mob.mob.ageable.is_some_and(|ageable| ageable.in_love > 0)
    }
    if partner == cx.id {
        return false;
    }
    let own = can_parent(
        cx.mob(),
        cx.base().vehicle.is_some(),
        !cx.base().passenger_ids.is_empty(),
    );
    let Some(entity) = cx.world.context_ref().entities.get(partner) else {
        return false;
    };
    let crate::entity::EntityKind::Mob(other) = &entity.kind else {
        return false;
    };
    own && can_parent(
        other,
        entity.base.vehicle.is_some(),
        !entity.base.passenger_ids.is_empty(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pose_times_and_refusal() {
        let mut camel = CamelState {
            last_pose_tick: full_stand_tick(1000),
            ..CamelState::default()
        };
        assert_eq!(camel.last_pose_tick, 947);
        assert!(!camel.sitting());
        assert!(!camel.refuses_to_move(1000));
        camel.last_pose_tick = -1000;
        assert!(camel.sitting());
        assert!(camel.in_pose_transition(1039));
        assert!(!camel.in_pose_transition(1040));
        assert!(camel.refuses_to_move(5000), "sitting");
        camel.last_pose_tick = 2000;
        assert!(camel.refuses_to_move(2051), "standing up");
        assert!(!camel.refuses_to_move(2052));
        assert_eq!(full_stand_tick(10), 0);
    }

    /// `AbstractHorse`'s `Owner` (an `EntityReference` UUID): a canonical four-int
    /// array loads as the owner and saves back in place (after `Tame`, before
    /// `LastPoseTick`); a non-canonical tag is kept verbatim and names no owner.
    #[test]
    fn the_owner_loads_and_saves_like_the_horse_base() {
        use plank_nbt::Tag;
        let owner = [0x0123_4567i32, -0x1111_2222, 0x3333_4444, -0x5555_6666];
        let nbt = Compound::new()
            .with("EatingHaystack", true)
            .with("Bred", false)
            .with("Temper", 7)
            .with("Tame", true)
            .with("Owner", Tag::IntArray(owner.to_vec()))
            .with("LastPoseTick", 42_i64);
        let mut camel = CamelState::default();
        camel.load(&nbt);
        assert_eq!(
            camel.owner(),
            Some(crate::entity::mob::anger::uuid_from_ints(owner))
        );
        let mut out = Compound::new();
        camel.save(&mut out);
        assert_eq!(out.get("Owner"), Some(&Tag::IntArray(owner.to_vec())));
        let keys: Vec<&str> = out.iter().map(|(key, _)| key).collect();
        assert_eq!(
            keys,
            [
                "EatingHaystack",
                "Bred",
                "Temper",
                "Tame",
                "Owner",
                "LastPoseTick"
            ]
        );

        let raw = Tag::String("Notch".to_owned());
        let mut camel = CamelState::default();
        camel.load(&Compound::new().with("Owner", raw.clone()));
        assert_eq!(camel.owner(), None, "a legacy name is not a UUID here");
        let mut out = Compound::new();
        camel.save(&mut out);
        assert_eq!(out.get("Owner"), Some(&raw), "the raw tag round trips");
    }

    #[test]
    fn varlong_bytes() {
        assert_eq!(varlong(0), [0]);
        assert_eq!(varlong(300), [0xac, 0x02]);
        assert_eq!(varlong(-1).len(), 10);
    }

    #[test]
    fn rider_heights_follow_the_pose() {
        let standing = CamelState::default();
        let y = body_anchor_y(&standing, true, 2.375, 10_000, 1.0, false);
        assert_eq!(y, f64::from(2.375_f32) - 0.375);
        let sitting = CamelState {
            last_pose_tick: -10,
            ..CamelState::default()
        };
        let low = body_anchor_y(&sitting, true, 2.375 - 1.43, 10_000, 1.0, false);
        let bottom = 1.43_f32 - (1.43_f32 - 0.2);
        assert_eq!(low, f64::from(2.375_f32 - 1.43) - 0.375 + f64::from(bottom));
    }

    // M11d RD: the camel riding half.

    const M11D_PLAYER: i32 = 900;

    /// The mob of the world's `id`.
    fn m11d_mob(world: &crate::world::memory::MemoryWorld, id: i32) -> &Mob {
        match &world.context_ref().entities.get(id).unwrap().kind {
            crate::entity::EntityKind::Mob(mob) => mob,
            _ => panic!("a mob"),
        }
    }

    /// The mob of the world's `id`, mutable.
    fn m11d_mob_mut(world: &mut crate::world::memory::MemoryWorld, id: i32) -> &mut Mob {
        match &mut world.context().entities.get_mut(id).unwrap().kind {
            crate::entity::EntityKind::Mob(mob) => mob,
            _ => panic!("a mob"),
        }
    }

    /// A world with one player and `type_name` at the origin, saddled and ridden by the player.
    fn m11d_ridden(type_name: &str) -> (crate::world::memory::MemoryWorld, i32) {
        use crate::world::PlayerFacts;
        let mut world = crate::world::memory::MemoryWorld::new();
        world.set_game_time(1000);
        world.add_player(PlayerFacts::standing(
            M11D_PLAYER,
            plank_types::Vec3::new(2.5, 64.0, 0.5),
        ));
        let mob = world.add_mob(type_name, plank_types::Vec3::new(0.5, 64.0, 0.5));
        m11d_mob_mut(&mut world, mob).mob.equipment.set(
            plank_items::components::equippable::EquipmentSlot::Saddle,
            plank_items::ItemStack::of(
                plank_items::ItemId::from_name("minecraft:saddle").unwrap(),
                1,
            ),
        );
        let mut players = world.memory_players().clone();
        assert!(crate::entity::mount::mount_player(
            &mut world,
            &mut players,
            M11D_PLAYER,
            mob
        ));
        *world.memory_players_mut() = players;
        (world, mob)
    }

    /// Mounting a grazing camel ends the meal (`doPlayerRide`'s `setEating(false)`).
    #[test]
    fn mounting_a_grazing_camel_ends_the_meal() {
        use crate::world::PlayerFacts;
        let mut world = crate::world::memory::MemoryWorld::new();
        world.set_game_time(1000);
        world.add_player(PlayerFacts::standing(
            M11D_PLAYER,
            plank_types::Vec3::new(2.5, 64.0, 0.5),
        ));
        let id = world.add_mob("minecraft:camel", plank_types::Vec3::new(0.5, 64.0, 0.5));
        state_mut(m11d_mob_mut(&mut world, id)).unwrap().eating = true;
        let mut players = world.memory_players().clone();
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        };

        interact(
            &mut cx,
            M11D_PLAYER,
            crate::interaction::place_context::Hand::Main,
        );

        assert!(!state(m11d_mob(&world, id)).unwrap().eating);
    }

    /// A mount that is refused still consumes the click (`mobInteract` answers `CONSUME`
    /// whatever `startRiding` said).
    #[test]
    fn a_refused_camel_mount_still_consumes() {
        use crate::entity::players::PlayerPort;
        use crate::interaction::use_on::InteractionResult;
        use crate::world::PlayerFacts;
        let mut world = crate::world::memory::MemoryWorld::new();
        world.set_game_time(1000);
        world.add_player(PlayerFacts::standing(
            M11D_PLAYER,
            plank_types::Vec3::new(2.5, 64.0, 0.5),
        ));
        let id = world.add_mob("minecraft:camel", plank_types::Vec3::new(0.5, 64.0, 0.5));
        let mut players = world.memory_players().clone();
        players.set_boarding_cooldown(M11D_PLAYER, 20);
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        };

        let result = interact(
            &mut cx,
            M11D_PLAYER,
            crate::interaction::place_context::Hand::Main,
        );

        assert_eq!(result, InteractionResult::Consume);
        assert!(
            players.vehicle(M11D_PLAYER).is_none(),
            "the mount was refused"
        );
    }

    #[test]
    fn m11d_rd_camel_husk_rides_like_the_camel() {
        let (world, husk) = m11d_ridden("minecraft:camel_husk");
        let mob = m11d_mob(&world, husk);
        assert!(can_use_saddle(mob));
        assert!(player_controls(mob));
        assert!(can_jump(mob));
        assert_eq!(
            crate::entity::riding::controlling_player(&world, world.memory_players(), husk),
            Some(M11D_PLAYER)
        );
    }

    #[test]
    fn m11d_rd_camel_state_is_shared_with_the_husk() {
        let mut world = crate::world::memory::MemoryWorld::new();
        world.set_game_time(1000);
        let camel = world.add_mob("minecraft:camel", plank_types::Vec3::new(0.5, 64.0, 0.5));
        let husk = world.add_mob(
            "minecraft:camel_husk",
            plank_types::Vec3::new(2.5, 64.0, 0.5),
        );
        for id in [camel, husk] {
            let mut players = world.memory_players().clone();
            let mut cx = MobCtx {
                world: &mut world,
                players: &mut players,
                id,
            };
            sit_down(&mut cx);
        }
        for id in [camel, husk] {
            let state = state(m11d_mob(&world, id)).unwrap();
            assert!(state.sitting(), "entity {id}");
            let species = &m11d_mob(&world, id).species;
            assert!(
                sitting_dimensions(species, 1.7, 2.375).is_some(),
                "entity {id}"
            );
        }
    }

    #[test]
    fn m11d_rd_camel_start_jump_sets_the_dash_and_its_cooldown() {
        let (mut world, camel) = m11d_ridden("minecraft:camel");
        let mut players = world.memory_players().clone();
        assert!(crate::entity::riding::on_jump_command(
            &mut world,
            &mut players,
            M11D_PLAYER,
            true,
            100
        ));
        let state = self::state(m11d_mob(&world, camel)).unwrap().clone();
        assert!(state.dashing);
        assert_eq!(state.dash_cooldown, DASH_COOLDOWN_TICKS);
        // The dash itself is the client's: the server gives the camel no motion.
        let base = &world.context_ref().entities.get(camel).unwrap().base;
        assert_eq!(base.motion, plank_types::Vec3::ZERO);
    }

    #[test]
    fn m11d_rd_camel_feeding_heals_and_sets_in_love() {
        use crate::interaction::place_context::Hand;
        use crate::world::PlayerFacts;
        let (mut world, camel) = m11d_ridden("minecraft:camel");
        m11d_mob_mut(&mut world, camel).living.health = 10.0;
        let mut facts = PlayerFacts::standing(M11D_PLAYER, plank_types::Vec3::new(2.5, 64.0, 0.5));
        facts.hands[0] = plank_items::ItemId::from_name("minecraft:cactus").unwrap();
        world.set_players(vec![facts]);
        let mut players = world.memory_players().clone();
        let result = {
            let mut cx = MobCtx {
                world: &mut world,
                players: &mut players,
                id: camel,
            };
            interact(&mut cx, M11D_PLAYER, Hand::Main)
        };
        assert!(result.consumes_action());
        let mob = m11d_mob(&world, camel);
        assert!(mob.living.health > 10.0);
        assert!(mob.mob.ageable.unwrap().in_love > 0);
    }

    #[test]
    fn m11d_rd_camel_takes_two_players_and_stands_up_to_ride() {
        use crate::interaction::place_context::Hand;
        use crate::interaction::use_on::InteractionResult;
        use crate::world::PlayerFacts;
        let (mut world, camel) = m11d_ridden("minecraft:camel");
        world.add_player(PlayerFacts::standing(
            901,
            plank_types::Vec3::new(3.5, 64.0, 0.5),
        ));
        world.add_player(PlayerFacts::standing(
            902,
            plank_types::Vec3::new(4.5, 64.0, 0.5),
        ));
        // A second player mounts; with two riders aboard the next use fails outright
        // (`Camel.mobInteract`'s `FAIL`, with no super).
        for (player, expected) in [
            (901, InteractionResult::Consume),
            (902, InteractionResult::Fail),
        ] {
            let mut players = world.memory_players().clone();
            let result = {
                let mut cx = MobCtx {
                    world: &mut world,
                    players: &mut players,
                    id: camel,
                };
                interact(&mut cx, player, Hand::Main)
            };
            *world.memory_players_mut() = players;
            assert_eq!(result, expected, "{player}");
        }
        assert_eq!(
            world
                .context_ref()
                .entities
                .get(camel)
                .unwrap()
                .base
                .passenger_ids
                .len(),
            2
        );
    }

    // M11d RD: the rider seats, the pose animation and the dash.

    /// A camel at `pos` in a world whose game time is 1000, with no player.
    fn camel_world(pos: plank_types::Vec3) -> (crate::world::memory::MemoryWorld, i32) {
        let mut world = crate::world::memory::MemoryWorld::new();
        world.set_game_time(1000);
        let camel = world.add_mob("minecraft:camel", pos);
        (world, camel)
    }

    /// The passenger attachment point of the camel `camel` (before the yaw rotation).
    fn seat(
        world: &crate::world::memory::MemoryWorld,
        camel: i32,
        index: usize,
        count: usize,
        animal: bool,
    ) -> plank_types::Vec3 {
        let entity = world.context_ref().entities.get(camel).unwrap();
        passenger_attachment(entity, index, count, animal, world.game_time()).unwrap()
    }

    /// A grounded camel that sat (or stood) 500 ticks ago, leashed to a still holder
    /// `distance` blocks away.
    fn leashed_camel(sitting: bool, distance: f64) -> (crate::world::memory::MemoryWorld, i32) {
        use crate::world::BlockWorld;
        let mut world = crate::world::memory::MemoryWorld::new();
        world.set_game_time(1000);
        let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
        for x in -4..16 {
            for z in -4..4 {
                world.put(plank_types::BlockPos::new(x, 63, z), stone);
            }
        }
        let camel = world.add_mob("minecraft:camel", plank_types::Vec3::new(0.5, 64.0, 0.5));
        let holder = world.add_mob(
            "minecraft:chicken",
            plank_types::Vec3::new(0.5 + distance, 64.0, 0.5),
        );
        for id in [camel, holder] {
            m11d_mob_mut(&mut world, id).mob.no_ai = true;
        }
        world
            .context()
            .entities
            .get_mut(camel)
            .unwrap()
            .base
            .on_ground = true;
        state_mut(m11d_mob_mut(&mut world, camel))
            .unwrap()
            .last_pose_tick = if sitting { -500 } else { 500 };
        assert!(crate::entity::mob::leash::set_leashed_to(
            &mut world,
            camel,
            crate::entity::EntityRef::Stored(holder),
        ));
        (world, camel)
    }

    fn is_sitting(world: &crate::world::memory::MemoryWorld, id: i32) -> bool {
        state(m11d_mob(world, id)).unwrap().sitting()
    }

    #[test]
    fn a_leashed_camel_does_not_change_pose_at_random() {
        for sitting in [false, true] {
            let (mut world, id) = leashed_camel(sitting, 2.0);
            let mut players = world.memory_players().clone();
            let mut cx = MobCtx {
                world: &mut world,
                players: &mut players,
                id,
            };
            assert!(!may_change_pose_at_random(&mut cx), "sitting {sitting}");
            cx.mob_mut().mob.leash = None;
            assert!(may_change_pose_at_random(&mut cx), "sitting {sitting}");
        }
    }

    #[test]
    fn a_leashed_camel_does_not_stand_up_to_walk() {
        let (mut world, id) = leashed_camel(true, 2.0);
        let mut players = world.memory_players().clone();
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        let mut moves = crate::entity::ai::control::MoveControl::default();
        moves.set_wanted_position(5.0, 64.0, 0.5, 1.0);
        move_control_tick(&mut cx, &moves);
        assert!(state(cx.mob()).unwrap().sitting());
        cx.mob_mut().mob.leash = None;
        move_control_tick(&mut cx, &moves);
        assert!(!state(cx.mob()).unwrap().sitting());
    }

    #[test]
    fn the_elastic_pull_stands_a_sitting_camel_up() {
        let (mut world, id) = leashed_camel(true, 8.0);
        assert!(is_sitting(&world, id));
        world.step(1);
        assert!(!is_sitting(&world, id));
    }

    #[test]
    fn m11d_rd_camel_seats_by_pose_and_index() {
        let (mut world, camel) = camel_world(plank_types::Vec3::new(0.5, 64.0, 0.5));
        let mut players = world.memory_players().clone();
        // Standing: the body anchor is the box height minus the adult sit offset, both seats.
        assert_eq!(
            seat(&world, camel, 0, 2, false),
            plank_types::Vec3::new(0.0, 2.0, 0.5)
        );
        // An animal driver is 0.2 forward too (vanilla adds it to every passenger).
        assert_eq!(
            seat(&world, camel, 0, 2, true),
            plank_types::Vec3::new(0.0, 2.0, f64::from(0.7_f32))
        );
        assert_eq!(
            seat(&world, camel, 1, 2, false),
            plank_types::Vec3::new(0.0, 2.0, f64::from(-0.7_f32))
        );
        // An animal behind sits 0.2 forward of another mob.
        assert_eq!(
            seat(&world, camel, 1, 2, true),
            plank_types::Vec3::new(0.0, 2.0, f64::from(-0.5_f32))
        );
        // Alone, the driver takes the front seat.
        assert_eq!(
            seat(&world, camel, 0, 1, false),
            plank_types::Vec3::new(0.0, 2.0, 0.5)
        );
        // Sitting: the box is 1.43 shorter and the bottom point lifts the anchor.
        {
            let mut cx = MobCtx {
                world: &mut world,
                players: &mut players,
                id: camel,
            };
            sit_down(&mut cx);
        }
        // Past the sit-down animation (40 ticks), the anchor rests at its sitting point.
        world.set_game_time(1040);
        let expected = f64::from(2.375_f32 - 1.43) - 0.375 + f64::from(1.43_f32 - (1.43_f32 - 0.2));
        for index in 0..2 {
            assert!(
                (seat(&world, camel, index, 2, false).y - expected).abs() < 1.0e-6,
                "seat {index}"
            );
        }
    }

    #[test]
    fn m11d_rd_camel_seat_animation_is_continuous() {
        let standing_height = 2.375_f32;
        let sitting_height = standing_height - 1.43;
        let sitting_final = body_anchor_y(
            &CamelState {
                last_pose_tick: -10,
                ..CamelState::default()
            },
            true,
            sitting_height,
            10_000,
            1.0,
            false,
        );
        assert!((sitting_final - 0.77).abs() < 1.0e-6, "{sitting_final}");
        // Standing up starts where sitting ended and finishes at the standing anchor.
        let standing_up = CamelState {
            last_pose_tick: 10_000,
            ..CamelState::default()
        };
        assert!(
            (body_anchor_y(&standing_up, true, standing_height, 10_000, 1.0, false)
                - sitting_final)
                .abs()
                < 1.0e-6
        );
        assert!(
            (body_anchor_y(&standing_up, true, standing_height, 10_052, 1.0, false) - 2.0).abs()
                < 1.0e-6
        );
        // Sitting down starts at the standing anchor and finishes where sitting sits.
        let sitting_down = CamelState {
            last_pose_tick: -10_000,
            ..CamelState::default()
        };
        assert!(
            (body_anchor_y(&sitting_down, true, sitting_height, 10_000, 1.0, false) - 2.0).abs()
                < 1.0e-6
        );
        assert!(
            (body_anchor_y(&sitting_down, true, sitting_height, 10_040, 1.0, false)
                - sitting_final)
                .abs()
                < 1.0e-6
        );
    }

    /// A sit then stand sends the standing pose and the new pose tick to the client: the tracker
    /// packs reset slots with their defaults (`pack_dirty_typed`).
    #[test]
    fn m11d_rd_stand_up_resends_pose_and_pose_tick() {
        let (mut world, camel) = m11d_ridden("minecraft:camel");
        let mut players = world.memory_players().clone();
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id: camel,
        };
        let type_id = cx.type_id();
        let pose = index(type_id, "DATA_POSE").unwrap();
        let tick = index(type_id, "LAST_POSE_CHANGE_TICK").unwrap();
        sit_down(&mut cx);
        // The sit's own update goes out first, so the stand's is alone in the next pack.
        let _ = cx.base_mut().data.pack_dirty_typed(type_id);
        stand_up(&mut cx);
        let packed = cx.base_mut().data.pack_dirty_typed(type_id);
        assert!(
            packed.contains(&(pose, DataValue::Int(0))),
            "the standing pose is resent: {packed:?}"
        );
        assert_eq!(
            packed.iter().find(|(i, _)| *i == tick).map(|(_, v)| v),
            Some(&DataValue::Encoded(varlong(1000))),
            "the pose tick is resent: {packed:?}"
        );
    }

    #[test]
    fn m11d_rd_camel_dash_ready_sound() {
        let (mut world, camel) = m11d_ridden("minecraft:camel");
        {
            let mob = m11d_mob_mut(&mut world, camel);
            let camel_state = state_mut(mob).unwrap();
            camel_state.dash_cooldown = 1;
            camel_state.dashing = true;
        }
        let sound = crate::entity::mob::sounds::sound_id(dash_ready_sound(m11d_mob(&world, camel)));
        assert!(sound.is_some(), "the dash-ready sound is known");
        let mut players = world.memory_players().clone();
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id: camel,
        };
        post_tick(&mut cx);
        let heard = cx
            .world
            .context_ref()
            .events
            .entities
            .events()
            .iter()
            .filter(|e| {
                matches!(e, crate::entity::events::EntityEvent::Sound { sound: played, volume, pitch, .. }
                    if Some(*played) == sound
                        && volume.to_bits() == 1.0_f32.to_bits()
                        && pitch.to_bits() == 1.0_f32.to_bits())
            })
            .count();
        assert_eq!(heard, 1, "the dash-ready sound plays once");
        assert_eq!(state(cx.mob()).unwrap().dash_cooldown, 0);
    }

    /// `setDashing(false)` passes `onSyncedDataUpdated`, which starts the cooldown anew when
    /// it has already run out (a dash that stayed airborne past its cooldown).
    #[test]
    fn m11d_rd_camel_dash_ending_after_its_cooldown_starts_it_again() {
        let (mut world, camel) = m11d_ridden("minecraft:camel");
        {
            let camel_state = state_mut(m11d_mob_mut(&mut world, camel)).unwrap();
            camel_state.dash_cooldown = 0;
            camel_state.dashing = true;
        }
        world
            .context()
            .entities
            .get_mut(camel)
            .unwrap()
            .base
            .on_ground = true;
        let mut players = world.memory_players().clone();
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id: camel,
        };
        post_tick(&mut cx);
        let after = state(cx.mob()).unwrap();
        assert!(!after.dashing);
        assert_eq!(after.dash_cooldown, 54);
    }
}
