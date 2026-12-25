//! `minecraft:armadillo` (M11a design §5 CC, A8.4, M3.6): the brain mob reference: its brain
//! spec, the scare sensor's predicate, rolling up and out, the states, scutes, brushing, the
//! scared damage halving and its sounds.
//!
//! **Brain.** Sensors, in order: nearest living entities, hurt by, food temptations, nearest
//! adult, the scare detector (scan rate 5). CORE (priorities 0 to 6): swim (0.8), the
//! armadillo's panic (2.0, environmental causes; it rolls out before panicking), look at the
//! target (45..90), move to the walk target (150..250, refused while scared), the temptation
//! and gaze cooldowns, the rolling-out one-shot. IDLE: look at a player within 6 every 30..60
//! ticks (0), make love (1), run one of follow the temptation (1.25, close enough 2, a baby 1)
//! and follow an adult (5..16, 1.25) (2), look around (150..250, yaw ±30, pitch 0) (3), and with
//! no walk target run one of stroll (1.0), walk to the look target (1.0, 3) and do nothing
//! (30..60) (4). PANIC (danger detected and not panicking): [`ArmadilloBallUp`] (6000 ticks).
//! `register_goals` builds the brain without the entity random; the constructor draws the
//! sensor delays afterwards ([`crate::entity::ai::brain::Brain::delay_sensors`]). After each
//! brain tick the activity is the first valid of PANIC and IDLE.
//!
//! **States** (metadata `ARMADILLO_STATE`, saved as `state`): idle, rolling (10 ticks), scared
//! (50), unrolling (30); `inStateTicks` is reset by every change and counts up once per
//! `customServerAiStep`, after the brain (vanilla counts at the end of `tick`: the same value
//! for every read, except across ticks where the AI does not run).
//!
//! **Rolling up** (`rollUp`, unless scared): stop in place (navigation, inputs, motion), love
//! reset, `entity.armadillo.roll` with the voice pitch, state rolling. **Rolling out**
//! (`rollOut`, when scared): `entity.armadillo.unroll_finish` with the voice pitch, state idle.
//! Being hurt (Paper: only when the damage went through, the mob has AI and is alive) by a
//! living entity remembers the danger for 80 ticks and rolls up if it can stay rolled up (not
//! panicking, in no liquid, on no lead, neither riding nor ridden); an environmental panic
//! cause rolls it out.
//!
//! **Scutes**: after the activity update, `scuteTime` counts down; at 0, when the armadillo
//! drops loot (an adult with `mob_drops`), `gameplay/armadillo_shed` drops through
//! `spawnAtLocation` (`entity.drop_item`), `entity.armadillo.scute_drop` plays with a two-draw
//! pitch, and the timer is drawn again (`nextInt(6000) + 6000`).
//!
//! **Interaction**: a brush on an adult drops `brush/armadillo` and plays
//! `entity.armadillo.brush` (`Success`; the brush's 16 damage is the caller's, as for any
//! hand item); a scared armadillo refuses anything else (`Fail`); otherwise the breeding core
//! runs and a successful feeding plays `entity.armadillo.eat` with the voice pitch.
//!
//! **While scared**: no ambient sound, the reduced hurt sound, damage `(amount − 1) / 2`, no
//! falling in love, head yaw limit 0.
//!
//! Known differences: the body rotation freeze and the head clamp while scared and the game
//! events are not modelled.

use plank_items::ItemId;

use super::super::sounds::{MobSoundSet, sound_id};
use super::super::species::{ArmadilloData, ArmadilloState, Species};
use super::super::state::AiNote;
use super::super::{Mob, MobCtx};
use crate::entity::ai::brain::activity::{Activity, ActivitySpec};
use crate::entity::ai::brain::behavior::{BehaviorKind, BehaviorNode, GateBehavior, OneShotKind};
use crate::entity::ai::brain::behaviors::cooldown::CountDownCooldownTicks;
use crate::entity::ai::brain::behaviors::look::{
    LookAtTargetSink, RandomLookAround, SetEntityLookTargetSometimes, player_type,
};
use crate::entity::ai::brain::behaviors::love::AnimalMakeLove;
use crate::entity::ai::brain::behaviors::panic::{AnimalPanic, PanicCauses};
use crate::entity::ai::brain::behaviors::stroll::RandomStroll;
use crate::entity::ai::brain::behaviors::swim::Swim;
use crate::entity::ai::brain::behaviors::temptation::FollowTemptation;
use crate::entity::ai::brain::behaviors::walk::{
    BabyFollowAdult, MoveToTargetSink, SetWalkTargetFromLookTarget,
};
use crate::entity::ai::brain::memory::{Memories, MemoryId, MemoryStatus, MemoryValue};
use crate::entity::ai::brain::sensor::{MobSensorKind, SensorKind};
use crate::entity::ai::brain::{Brain, BrainSpec};
use crate::entity::ai::{AiCx, LivingFacts, MobAi, Navigator};
use crate::entity::data::{DataValue, SynchedData, index};
use crate::entity::{EntityKind, EntityRef};
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::{InteractionResult, SwingSource};
use crate::living::damage::{DamageSource, HurtOutcome};
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;
use crate::world::game_event::{GameEvent, GameEventContext};

/// The sensors, in list order.
const SENSORS: &[SensorKind] = &[
    SensorKind::NearestLivingEntities,
    SensorKind::HurtBy,
    SensorKind::FoodTemptations,
    SensorKind::NearestAdult,
    SensorKind::Mob(MobSensorKind::ArmadilloScareDetected),
];

/// The danger memory's time to live (`SCARE_CHECK_INTERVAL`).
const DANGER_TTL: i64 = 80;
/// `ArmadilloBallUp`'s duration (5 minutes).
const BALL_UP_DURATION: i32 = 6000;
/// `DANGER_DETECTED_RECENTLY_DANGER_THRESHOLD`.
const DANGER_THRESHOLD: i64 = 75;
/// Entity event 64: the client's peek animation and sound.
pub const PEEK_EVENT: i8 = 64;

impl ArmadilloState {
    /// `animationDuration`.
    const fn animation_duration(self) -> i64 {
        match self {
            Self::Idle => 0,
            Self::Rolling => 10,
            Self::Scared => 50,
            Self::Unrolling => 30,
        }
    }

    /// `isThreatened`.
    const fn is_threatened(self) -> bool {
        !matches!(self, Self::Idle)
    }
}

/// The brain spec of an armadillo of type `type_id` (see the module documentation).
pub fn brain_spec(type_id: i32) -> BrainSpec {
    let core = ActivitySpec::from_priority(
        Activity::Core,
        0,
        vec![
            Swim::node(0.8),
            AnimalPanic::node(2.0, PanicCauses::Environmental),
            LookAtTargetSink::node(45, 90),
            MoveToTargetSink::node_with(
                MoveToTargetSink {
                    refuse_while_scared: true,
                    ..MoveToTargetSink::new()
                },
                150,
                250,
            ),
            CountDownCooldownTicks::node(MemoryId::TemptationCooldownTicks),
            CountDownCooldownTicks::node(MemoryId::GazeCooldownTicks),
            BehaviorNode::OneShot(OneShotKind::ArmadilloRollingOut),
        ],
    );
    let tempted = FollowTemptation {
        baby_close_enough: 1.0,
        ..FollowTemptation::new(1.25, 2.0)
    };
    let idle = ActivitySpec::new(
        Activity::Idle,
        vec![
            (
                0,
                SetEntityLookTargetSometimes::node(player_type(), 6.0, (30, 60)),
            ),
            (1, AnimalMakeLove::node(type_id, 1.0, 1)),
            (
                2,
                BehaviorNode::Gate(GateBehavior::run_one(
                    Vec::new(),
                    vec![
                        (FollowTemptation::node(tempted), 1),
                        (BabyFollowAdult::node((5, 16), 1.25), 1),
                    ],
                )),
            ),
            (3, RandomLookAround::node((150, 250), 30.0, 0.0, 0.0)),
            (
                4,
                BehaviorNode::Gate(GateBehavior::run_one(
                    vec![(MemoryId::WalkTarget, MemoryStatus::ValueAbsent)],
                    vec![
                        (RandomStroll::node(1.0), 1),
                        (SetWalkTargetFromLookTarget::node(1.0, 3), 1),
                        (BehaviorNode::do_nothing(30, 60), 1),
                    ],
                )),
            ),
        ],
    );
    let panic = ActivitySpec::new(
        Activity::Panic,
        vec![(
            0,
            BehaviorNode::leaf(
                BehaviorKind::ArmadilloBallUp(ArmadilloBallUp::default()),
                BALL_UP_DURATION,
                BALL_UP_DURATION,
            ),
        )],
    )
    .with_requirements(vec![
        (MemoryId::DangerDetectedRecently, MemoryStatus::ValuePresent),
        (MemoryId::IsPanicking, MemoryStatus::ValueAbsent),
    ]);
    BrainSpec {
        sensors: SENSORS,
        activities: vec![core, idle, panic],
        core: Activity::Core,
        default: Activity::Idle,
    }
}

/// `registerGoals` of a fresh armadillo: its navigation can float, and its brain (built
/// without drawing: the constructor draws the sensor delays from the entity random next).
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    ai.navigation.set_can_float(true);
    ai.brain = Some(Box::new(Brain::new(
        &brain_spec(type_id),
        &mut JavaRandom::new(0),
    )));
}

// ---- state helpers ----

/// The armadillo fields of `mob`.
fn data(mob: &Mob) -> Option<&ArmadilloData> {
    match &mob.species {
        Species::Armadillo(data) => Some(data),
        _ => None,
    }
}

/// The armadillo's state (idle for any other mob).
pub fn state(mob: &Mob) -> ArmadilloState {
    data(mob).map_or(ArmadilloState::Idle, |data| data.state)
}

/// `isScared`: any state but idle.
pub fn is_scared(mob: &Mob) -> bool {
    state(mob) != ArmadilloState::Idle
}

/// `switchToState`: a new state resets `inStateTicks` and the synched value.
pub fn switch_to_state(cx: &mut MobCtx<'_>, new: ArmadilloState) {
    let type_id = cx.type_id();
    let Some(entity) = cx.world.context().entities.get_mut(cx.id) else {
        return;
    };
    let EntityKind::Mob(mob) = &mut entity.kind else {
        return;
    };
    let Species::Armadillo(data) = &mut mob.species else {
        return;
    };
    if data.state == new {
        return;
    }
    data.state = new;
    data.in_state_ticks = 0;
    sync_state(type_id, new, &mut entity.base.data);
}

/// Writes the synched `ARMADILLO_STATE` (idle is the definition's value, left unset).
pub fn sync_state(type_id: i32, state: ArmadilloState, data: &mut SynchedData) {
    let Some(slot) = index(type_id, "ARMADILLO_STATE") else {
        return;
    };
    match state {
        ArmadilloState::Idle => data.reset(slot),
        other => data.set(
            slot,
            DataValue::Encoded(super::cow::varint(usize::try_from(other.id()).unwrap_or(0))),
        ),
    }
}

/// `makeSound(sound)`: the sound with the voice pitch (two entity random floats, drawn for a
/// silent mob too).
fn make_sound(cx: &mut MobCtx<'_>, name: &str) {
    let pitch = super::super::sounds::voice_pitch(cx);
    if let Some(sound) = sound_id(name) {
        cx.sound(sound, 1.0, pitch);
    }
}

/// `playSound(sound)`: volume and pitch 1, no draw.
fn play_sound(cx: &mut MobCtx<'_>, name: &str) {
    if let Some(sound) = sound_id(name) {
        cx.sound(sound, 1.0, 1.0);
    }
}

/// `rollUp` (see the module documentation); `nav` is the mob's navigation when reachable.
pub fn roll_up(cx: &mut MobCtx<'_>, nav: Option<&mut dyn Navigator>) {
    if is_scared(cx.mob()) {
        return;
    }
    if let Some(nav) = nav {
        nav.stop();
    }
    let mob = cx.mob_mut();
    mob.mob.body.xxa = 0.0;
    mob.mob.body.yya = 0.0;
    mob.mob.body.speed = 0.0;
    mob.mob.body.zza = 0.0;
    if let Some(ageable) = mob.mob.ageable.as_mut() {
        ageable.in_love = 0;
    }
    cx.base_mut().motion = plank_types::Vec3::ZERO;
    cx.game_event(GameEvent::ENTITY_ACTION);
    make_sound(cx, "minecraft:entity.armadillo.roll");
    switch_to_state(cx, ArmadilloState::Rolling);
}

/// `rollOut` (see the module documentation).
pub fn roll_out(cx: &mut MobCtx<'_>) {
    if !is_scared(cx.mob()) {
        return;
    }
    cx.game_event(GameEvent::ENTITY_ACTION);
    make_sound(cx, "minecraft:entity.armadillo.unroll_finish");
    switch_to_state(cx, ArmadilloState::Idle);
}

/// `canStayRolledUp`: not panicking (the brain's `is_panicking`), in no liquid, on no lead,
/// riding nothing and carrying no passenger.
fn can_stay_rolled_up(cx: &MobCtx<'_>, panicking: bool) -> bool {
    let base = cx.base();
    !panicking
        && !base.physics.in_water
        && !crate::entity::mob::leash::in_lava(cx.world.as_dyn(), cx.id)
        && !crate::entity::mob::leash::is_leashed(cx.mob())
        && base.vehicle.is_none()
        && base.passengers.is_empty()
}

// ---- the species hooks ----

/// `customServerAiStep`: the brain tick, the activity update, the scute timer, then
/// `inStateTicks` (see the module documentation).
pub fn custom_server_ai_step(cx: &mut AiCx<'_, '_>, brain: Option<&mut Brain>) {
    if let Some(brain) = brain {
        brain.tick(cx);
        brain.set_active_activity_to_first_valid(&[Activity::Panic, Activity::Idle]);
    }
    scute_step(cx.mob);
    if let Species::Armadillo(data) = &mut cx.mob.mob_mut().species {
        data.in_state_ticks += 1;
    }
}

/// The scute timer of `customServerAiStep`.
fn scute_step(cx: &mut MobCtx<'_>) {
    let alive = cx.entity().is_some_and(|e| e.base.is_alive());
    let should_drop = !cx.mob().is_baby() && cx.rules().mob_drops;
    let Species::Armadillo(data) = &mut cx.mob_mut().species else {
        return;
    };
    if !alive {
        return;
    }
    data.scute_time -= 1;
    if data.scute_time > 0 || !should_drop {
        return;
    }
    if super::chicken::drop_gift(cx, "minecraft:gameplay/armadillo_shed") {
        super::chicken::play_with_pitch(cx, "minecraft:entity.armadillo.scute_drop");
        cx.game_event(GameEvent::ENTITY_PLACE);
    }
    let next = cx.e().next_int(6000) + 6000;
    if let Species::Armadillo(data) = &mut cx.mob_mut().species {
        data.scute_time = next;
    }
}

/// `actuallyHurt`'s armadillo part (see the module documentation).
pub fn on_hurt(cx: &mut MobCtx<'_>, source: &DamageSource, outcome: &HurtOutcome) {
    if !outcome.hurt || cx.mob().mob.no_ai || cx.mob().living.is_dead_or_dying() {
        return;
    }
    let living_attacker = source.causing.is_some_and(|entity| match entity {
        EntityRef::Player(player) => cx.world.players().iter().any(|p| p.entity_id == player),
        EntityRef::Stored(id) => cx
            .world
            .context_ref()
            .entities
            .get(id)
            .is_some_and(|e| matches!(e.kind, EntityKind::Mob(_))),
    });
    if living_attacker {
        let danger = MemoryValue::Bool(true);
        let ai = cx.mob_mut().ai.take();
        let Some(mut ai) = ai else {
            // The AI is out (hurt during its own tick): the memory waits in the inbox, and
            // the navigation cannot be stopped.
            cx.mob_mut().mob.ai_inbox.push(AiNote::SetMemory(
                MemoryId::DangerDetectedRecently,
                danger,
                Some(DANGER_TTL),
            ));
            if can_stay_rolled_up(cx, false) {
                roll_up(cx, None);
            }
            return;
        };
        let panicking = ai.brain.as_deref_mut().is_some_and(|brain| {
            brain
                .memories
                .set_with_expiry(MemoryId::DangerDetectedRecently, danger, DANGER_TTL);
            brain.memories.has(MemoryId::IsPanicking)
        });
        if can_stay_rolled_up(cx, panicking) {
            roll_up(cx, Some(&mut ai.navigation));
        }
        if let Some(EntityKind::Mob(mob)) = cx
            .world
            .context()
            .entities
            .get_mut(cx.id)
            .map(|e| &mut e.kind)
        {
            mob.ai = Some(ai);
        }
    } else if source.is_tagged("minecraft:panic_environmental_causes") {
        roll_out(cx);
    }
}

/// `hurtServer`'s armadillo part: a scared armadillo takes `(amount − 1) / 2`.
pub fn scared_damage(mob: &Mob, amount: f32) -> f32 {
    if is_scared(mob) {
        (amount - 1.0) / 2.0
    } else {
        amount
    }
}

/// Whether the armadillo has no ambient sound now (`getAmbientSound` is null while scared).
pub fn mutes_ambient(mob: &Mob) -> bool {
    is_scared(mob)
}

/// `brushOffScute(null, tool)`: refused for a baby; otherwise a scute drops from the
/// `brush/armadillo` table, the brush sound plays and the `ENTITY_INTERACT` game
/// event posts at the armadillo. The tool's 16 damage is the caller's.
pub fn brush_off_scute(cx: &mut MobCtx<'_>) -> bool {
    if cx.mob().is_baby() {
        return false;
    }
    super::chicken::drop_gift(cx, "minecraft:brush/armadillo");
    play_sound(cx, "minecraft:entity.armadillo.brush");
    let pos = cx.base().pos;
    cx.world.post_game_event(
        GameEvent::ENTITY_INTERACT,
        pos,
        &GameEventContext::of(EntityRef::Stored(cx.id)),
    );
    true
}

/// [`brush_off_scute`] for a dispenser (no player stands behind it), on the armadillo
/// `id`.
pub fn brush_off_scute_at(world: &mut dyn BlockWorld, id: i32) -> bool {
    let mut cx = MobCtx {
        world: &mut *world,
        players: &mut crate::entity::players::NoPlayers,
        id,
    };
    brush_off_scute(&mut cx)
}

/// `mobInteract` (see the module documentation); the breeding core runs here, so the answer
/// is never `Pass` after a feeding.
pub fn interact(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    let Some(item) = super::cow::hand_item(cx, player, hand) else {
        return InteractionResult::Pass;
    };
    if item.name() == "minecraft:brush" && brush_off_scute(cx) {
        cx.wear_held(16);
        return InteractionResult::Success(SwingSource::Client);
    }
    if is_scared(cx.mob()) {
        return InteractionResult::Fail;
    }
    let result = super::super::breeding::interact(cx, player, hand);
    if is_food(item) && matches!(result, InteractionResult::Success(_)) {
        make_sound(cx, "minecraft:entity.armadillo.eat");
    }
    result
}

/// The mob's sound events: no ambient sound and the reduced hurt sound while scared.
pub fn sounds(mob: &Mob, _type_id: i32) -> MobSoundSet {
    let scared = is_scared(mob);
    MobSoundSet {
        ambient: if scared {
            None
        } else {
            sound_id("minecraft:entity.armadillo.ambient")
        },
        hurt: sound_id(if scared {
            "minecraft:entity.armadillo.hurt_reduced"
        } else {
            "minecraft:entity.armadillo.hurt"
        }),
        death: sound_id("minecraft:entity.armadillo.death"),
        step: sound_id("minecraft:entity.armadillo.step"),
    }
}

/// `isFood`: `#minecraft:armadillo_food`.
pub fn is_food(item: ItemId) -> bool {
    super::cow::item_tagged(item, "minecraft:armadillo_food")
}

/// `getBaseExperienceReward`: an animal's 1 to 3 (none for a pup).
pub fn experience_reward(cx: &mut MobCtx<'_>) -> i32 {
    super::super::drops::base_experience_reward(cx)
}

/// `getMaxHeadYRot`: 0 while scared, else 32.
pub fn max_head_yaw(mob: &Mob) -> f32 {
    if is_scared(mob) { 0.0 } else { 32.0 }
}

/// The armadillo's body rotation control (`createBodyControl`): it does nothing while scared.
pub fn body_rotation_frozen(mob: &Mob) -> bool {
    is_scared(mob)
}

/// `Armadillo.tick`'s tail while scared: `clampHeadRotationToBody` with the scared head limit
/// 0, which puts the head back on the body's yaw (in float steps).
pub fn clamp_head_rotation_to_body(mob: &mut Mob) {
    if !is_scared(mob) {
        return;
    }
    let limit = max_head_yaw(mob);
    crate::entity::ai::control::clamp_head_rotation_to_body(&mut mob.mob.body, limit);
}

/// `isScaredBy` (the scare sensor's predicate): `entity`'s box within the armadillo's box
/// inflated by 7, 2, 7, and an undead, the armadillo's last attacker, or a sprinting
/// non-spectator player (riding is not tracked).
pub fn is_scary(cx: &mut MobCtx<'_>, entity: &LivingFacts) -> bool {
    let b = cx.base().bounding_box();
    let area = [
        b[0] - 7.0,
        b[1] - 2.0,
        b[2] - 7.0,
        b[3] + 7.0,
        b[4] + 2.0,
        b[5] + 7.0,
    ];
    let other = entity.bounding_box;
    let intersects = (0..3).all(|a| area[a] < other[a + 3] && area[a + 3] > other[a]);
    if !intersects {
        return false;
    }
    if super::super::tick::type_tagged(entity.type_id, "minecraft:undead") {
        return true;
    }
    if cx.mob().mob.last_hurt_by_mob.map(|(by, _)| by) == Some(entity.entity) {
        return true;
    }
    entity.is_player && !entity.spectator && entity.sprinting
}

/// `ArmadilloAi.ArmadilloBallUp`: rolls up while danger is detected, peeks, unrolls when the
/// danger fades (see the module documentation).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ArmadilloBallUp {
    /// `nextPeekTimer`.
    pub next_peek_timer: i32,
    /// `dangerWasAround`.
    pub danger_was_around: bool,
}

impl ArmadilloBallUp {
    /// The behavior's memory requirements: none.
    pub fn entry_condition(&self) -> &'static [(MemoryId, MemoryStatus)] {
        &[]
    }

    /// `checkExtraStartConditions`: on the ground and out of water.
    pub fn check_extra_start_conditions(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        _memories: &mut Memories,
    ) -> bool {
        let base = cx.mob.base();
        base.on_ground && !base.physics.in_water
    }

    /// `start`: rolls up.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>, _memories: &mut Memories, _time: i64) {
        roll_up(cx.mob, Some(&mut *cx.nav));
    }

    /// `canStillUse`: while the state is threatened (not idle).
    pub fn can_still_use(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        _memories: &mut Memories,
        _time: i64,
    ) -> bool {
        state(cx.mob.mob()).is_threatened()
    }

    /// `tick`: the peek timer, rolling to scared after the roll animation, then the peek
    /// event and the switches between scared and unrolling by the danger's time to live.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _time: i64) {
        if self.next_peek_timer > 0 {
            self.next_peek_timer -= 1;
        }
        let (current, in_state) = data(cx.mob.mob()).map_or((ArmadilloState::Idle, 0), |data| {
            (data.state, data.in_state_ticks)
        });
        if current == ArmadilloState::Rolling
            && in_state > ArmadilloState::Rolling.animation_duration()
        {
            switch_to_state(cx.mob, ArmadilloState::Scared);
            if cx.mob.base().on_ground {
                play_sound(cx.mob, "minecraft:entity.armadillo.land");
            }
            return;
        }
        // `getTimeUntilExpiry`: an empty or never-expiring slot reads `Long.MAX_VALUE`.
        let danger = memories
            .ttl(MemoryId::DangerDetectedRecently)
            .unwrap_or(i64::MAX);
        let around = danger > DANGER_THRESHOLD;
        if around != self.danger_was_around {
            self.next_peek_timer = pick_next_peek_timer(cx.mob);
        }
        self.danger_was_around = around;
        let unrolling = ArmadilloState::Unrolling.animation_duration();
        if current == ArmadilloState::Scared {
            if self.next_peek_timer == 0 && cx.mob.base().on_ground && around {
                cx.mob.entity_event(PEEK_EVENT);
                self.next_peek_timer = pick_next_peek_timer(cx.mob);
            }
            if danger < unrolling {
                play_sound(cx.mob, "minecraft:entity.armadillo.unroll_start");
                switch_to_state(cx.mob, ArmadilloState::Unrolling);
            }
        } else if current == ArmadilloState::Unrolling && danger > unrolling {
            switch_to_state(cx.mob, ArmadilloState::Scared);
        }
    }

    /// `stop`: rolls out unless it can stay rolled up.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _time: i64) {
        if !can_stay_rolled_up(cx.mob, memories.has(MemoryId::IsPanicking)) {
            roll_out(cx.mob);
        }
    }
}

/// `pickNextPeekTimer`: the scared animation plus `nextIntBetweenInclusive(100, 400)` from the
/// entity random.
fn pick_next_peek_timer(cx: &mut MobCtx<'_>) -> i32 {
    // The scared animation's 50 ticks.
    50 + cx.e().next_int(301) + 100
}

/// The rolling-out one-shot (`ArmadilloAi`'s `ARMADILLO_ROLLING_OUT`): with no danger
/// remembered, a scared armadillo rolls out. Whether it ran.
pub fn rolling_out_trigger(cx: &mut AiCx<'_, '_>, memories: &mut Memories, _time: i64) -> bool {
    if !memories.check(MemoryId::DangerDetectedRecently, MemoryStatus::ValueAbsent) {
        return false;
    }
    if !is_scared(cx.mob.mob()) {
        return false;
    }
    roll_out(cx.mob);
    true
}

#[cfg(test)]
mod tests;
