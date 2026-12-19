//! `minecraft:creaking` (M11c2 CK): the heart-bound monster that only moves while no
//! player looks at it.
//!
//! **Brain.** Sensors, in order: nearest living entities, nearest players. CORE (0): the swim
//! (only while it may move), the look at the target (45..90), the move to the walk target
//! (150..250). IDLE (10): start attacking the nearest visible attackable player when active,
//! look at a living entity within 8 every 30..60 ticks, then run one of a stroll (0.3,
//! weight 2), a walk to the look target (0.3, 3, weight 2) and doing nothing (30..60, weight
//! 1). FIGHT (an attack target; erased on stop; 10): walk to the target (1.0), melee every 40
//! ticks while it may move, stop attacking a target that is no longer reachable. After each
//! brain tick the activity is the default (IDLE) while it cannot move, else the first valid
//! of FIGHT and IDLE.
//!
//! **Freezing** (`check_can_move`, before the brain tick): the nearest players of the
//! previous brain tick; no player deactivates it; a player it can attack and is not allied
//! to, without a `#gaze_disguise_equipment` helmet (or while inactive), whose view points at
//! one of the creaking's gaze heights with a clear line, freezes it: an active one returns
//! false, an inactive one within 12 blocks activates (`activate`) and returns false. No
//! potential target deactivates an active one. On a change it posts `ENTITY_ACTION` and
//! plays the freeze or unfreeze sound; freezing runs `stop_in_place`.
//!
//! **The heart.** A creaking with a home position ([`is_heart_bound`]) is invulnerable: its
//! hits go to the heart at the home position ([`crate::block_entity::creaking_heart`]),
//! which shows the hurt and spreads resin. Without the heart protecting it, a heart-bound
//! creaking's health drops to 0 in its tick. When the heart removes its protector it tears
//! down: 45 ticks of death time, then a discard.
//!
//! **Attack.** Its melee sets a 15-tick attack animation, broadcasts entity event 4 and
//! plays `entity.creaking.attack`, then runs `Mob.doHurtTarget`.
//!
//! Known differences: the visual clip of the look check is the collider clip here (the same
//! answer on opaque blocks); a frozen creaking still takes the hurt knockback (its
//! `knockback` override is not modelled); the pathfinding maluses of a transient creaking are
//! not set.

use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};

use super::super::sounds::{MobSoundSet, sound_id};
use super::super::spawn::{Finalize, SpawnGroupData};
use super::super::{Mob, MobCtx};
use crate::block_entity::creaking_heart;
use crate::entity::ai::brain::activity::{Activity, ActivitySpec};
use crate::entity::ai::brain::behavior::{BehaviorNode, GateBehavior};
use crate::entity::ai::brain::behaviors::combat::{
    MeleeAttack, MeleeCondition, SetWalkTargetFromAttackTargetIfTargetOutOfReach, StartAttacking,
    StartCondition, StopAttackingIfTargetInvalid, StopCondition, TargetFinder,
};
use crate::entity::ai::brain::behaviors::look::{LookAtTargetSink, SetEntityLookTargetSometimes};
use crate::entity::ai::brain::behaviors::memory_ops::MobPredicate;
use crate::entity::ai::brain::behaviors::stroll::RandomStroll;
use crate::entity::ai::brain::behaviors::swim::Swim;
use crate::entity::ai::brain::behaviors::walk::{MoveToTargetSink, SetWalkTargetFromLookTarget};
use crate::entity::ai::brain::memory::{Memories, MemoryId, MemoryStatus, MemoryValue};
use crate::entity::ai::brain::sensor::SensorKind;
use crate::entity::ai::brain::{Brain, BrainSpec};
use crate::entity::ai::control::{JumpControl, MoveControl};
use crate::entity::ai::{AiCx, LivingFacts, MobAi};
use crate::entity::data::{DataValue, SynchedData, index};
use crate::entity::lightning::ThunderOutcome;
use crate::entity::physics::movement::Landing;
use crate::entity::{EntityKind, EntityRef};
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::InteractionResult;
use crate::living::damage::{DamageSource, HurtOutcome};
use crate::loot::random::RandomSource;
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;
use crate::world::game_event::events::{GameEvent, GameEventContext};

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &["home_pos"];

/// `Creaking.ATTACK_ANIMATION_DURATION`.
pub const ATTACK_ANIMATION_DURATION: i32 = 15;
/// `Creaking.INVULNERABILITY_ANIMATION_DURATION`.
pub const INVULNERABILITY_ANIMATION_DURATION: i32 = 8;
/// `Creaking.ATTACK_INTERVAL`.
pub const ATTACK_INTERVAL: i32 = 40;
/// `Creaking.TWITCH_DEATH_DURATION`: the ticks a tearing-down creaking stays.
pub const TWITCH_DEATH_DURATION: i32 = 45;
/// `Creaking.MAX_PLAYER_STUCK_COUNTER`.
pub const MAX_PLAYER_STUCK_COUNTER: i32 = 4;
/// `Creaking.ACTIVATION_RANGE_SQ`: 12 blocks.
pub const ACTIVATION_RANGE_SQ: f64 = 144.0;
/// `Creaking.MOVEMENT_SPEED_WHEN_FIGHTING`.
pub const MOVEMENT_SPEED_WHEN_FIGHTING: f32 = 0.4;
/// `Creaking.SPEED_MULTIPLIER_WHEN_IDLING`.
pub const SPEED_MULTIPLIER_WHEN_IDLING: f32 = 0.3;
/// The attack entity event (`broadcastEntityEvent(this, 4)`).
pub const ATTACK_EVENT: i8 = 4;
/// The invulnerability entity event (`broadcastEntityEvent(this, 66)`).
pub const INVULNERABILITY_EVENT: i8 = 66;
/// The sensors, in list order.
const SENSORS: &[SensorKind] = &[
    SensorKind::NearestLivingEntities,
    SensorKind::NearestPlayers,
];

/// `Creaking`'s fields.
#[derive(Debug, Clone, PartialEq)]
pub struct CreakingData {
    /// Synched `CAN_MOVE`: false while watched.
    pub can_move: bool,
    /// Synched `IS_ACTIVE`: a player looked at it.
    pub is_active: bool,
    /// Synched `IS_TEARING_DOWN`.
    pub is_tearing_down: bool,
    /// Synched `HOME_POS` (saved `home_pos`): the heart's position of a transient creaking.
    pub home_pos: Option<BlockPos>,
    /// `attackAnimationRemainingTicks` (not saved).
    pub attack_animation_remaining_ticks: i32,
    /// `invulnerabilityAnimationRemainingTicks` (not saved).
    pub invulnerability_animation_remaining_ticks: i32,
    /// `playerStuckCounter` (not saved).
    pub player_stuck_counter: i32,
}

impl Default for CreakingData {
    /// The synched data's defaults: it may move, it is not active, not tearing down, no home.
    fn default() -> Self {
        Self {
            can_move: true,
            is_active: false,
            is_tearing_down: false,
            home_pos: None,
            attack_animation_remaining_ticks: 0,
            invulnerability_animation_remaining_ticks: 0,
            player_stuck_counter: 0,
        }
    }
}

impl CreakingData {
    /// `readAdditionalSaveData`'s species part: a saved `home_pos` makes it transient.
    pub fn load(&mut self, nbt: &Compound) {
        let home = nbt.int_array("home_pos").and_then(|parts| match parts {
            [x, y, z] => Some(BlockPos::new(*x, *y, *z)),
            _ => None,
        });
        if let Some(pos) = home {
            self.home_pos = Some(pos);
        }
    }

    /// `addAdditionalSaveData`'s species part: `home_pos` only when set.
    pub fn save(&self, out: &mut Compound) {
        if let Some(pos) = self.home_pos {
            out.insert("home_pos", Tag::IntArray(vec![pos.x, pos.y, pos.z]));
        }
    }
}

fn data(mob: &Mob) -> Option<&CreakingData> {
    match &mob.species {
        super::super::species::Species::Creaking(data) => Some(data),
        _ => None,
    }
}

fn data_mut<'a>(cx: &'a mut MobCtx<'_>) -> Option<&'a mut CreakingData> {
    match &mut cx.mob_mut().species {
        super::super::species::Species::Creaking(data) => Some(data),
        _ => None,
    }
}

/// `Creaking.isHeartBound`: a home position was set.
pub fn is_heart_bound(mob: &Mob) -> bool {
    data(mob).is_some_and(|data| data.home_pos.is_some())
}

/// `Creaking.canMove`.
pub fn can_move(mob: &Mob) -> bool {
    data(mob).is_none_or(|data| data.can_move)
}

/// Whether the look control does nothing (frozen).
pub fn look_frozen(mob: &Mob) -> bool {
    !can_move(mob)
}

/// Whether the body rotation control does nothing (`CreakingBodyRotationControl`).
pub fn body_rotation_frozen(mob: &Mob) -> bool {
    !can_move(mob)
}

/// `Creaking.isPushable`: the mob's rule and it may move.
pub fn is_pushable(mob: &Mob) -> bool {
    can_move(mob)
}

/// Whether the knockback of a hurt applies (only while it may move).
pub fn takes_knockback(mob: &Mob) -> bool {
    can_move(mob)
}

// =============================================================================================
// The brain
// =============================================================================================

/// The `RunOne` of the idle activity: stroll (weight 2), walk to the look target (2), do
/// nothing (1).
fn idle_movement() -> BehaviorNode {
    BehaviorNode::Gate(GateBehavior::run_one(
        Vec::new(),
        vec![
            (RandomStroll::node(SPEED_MULTIPLIER_WHEN_IDLING), 2),
            (
                SetWalkTargetFromLookTarget::node(SPEED_MULTIPLIER_WHEN_IDLING, 3),
                2,
            ),
            (BehaviorNode::do_nothing(30, 60), 1),
        ],
    ))
}

fn can_move_predicate(cx: &mut AiCx<'_, '_>, _: &mut Memories) -> bool {
    cx.mob
        .mob()
        .species
        .creaking()
        .is_some_and(|data| data.can_move)
}

/// `Creaking.canMove` for the melee's `canAttackPredicate`.
fn can_move_melee(cx: &mut AiCx<'_, '_>) -> bool {
    cx.mob
        .mob()
        .species
        .creaking()
        .is_some_and(|data| data.can_move)
}

fn is_active_predicate(cx: &mut AiCx<'_, '_>, _: &mut Memories) -> bool {
    cx.mob
        .mob()
        .species
        .creaking()
        .is_some_and(|data| data.is_active)
}

/// `CreakingAi`: the nearest visible attackable player.
fn nearest_visible_attackable_player(
    _: &mut AiCx<'_, '_>,
    memories: &mut Memories,
) -> Option<EntityRef> {
    memories.entity(MemoryId::NearestVisibleAttackablePlayer)
}

/// `CreakingAi.isAttackTargetStillReachable`: the target is a player of the brain's nearest
/// visible attackable players.
fn is_still_reachable(
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
    target: &LivingFacts,
) -> bool {
    let _ = cx;
    memories
        .entities(MemoryId::NearestVisibleAttackablePlayers)
        .contains(&target.entity)
}

/// The brain spec of a creaking (see the module documentation).
pub fn brain_spec() -> BrainSpec {
    let core = ActivitySpec::from_priority(
        Activity::Core,
        0,
        vec![
            Swim::node_if(0.8, MobPredicate(can_move_predicate)),
            LookAtTargetSink::node(45, 90),
            MoveToTargetSink::node(150, 250),
        ],
    );
    let idle = ActivitySpec::from_priority(
        Activity::Idle,
        10,
        vec![
            StartAttacking::node_if(
                StartCondition(is_active_predicate),
                TargetFinder(nearest_visible_attackable_player),
            ),
            SetEntityLookTargetSometimes::node(None, 8.0, (30, 60)),
            idle_movement(),
        ],
    );
    let fight = ActivitySpec::from_priority(
        Activity::Fight,
        10,
        vec![
            SetWalkTargetFromAttackTargetIfTargetOutOfReach::node(1.0),
            MeleeAttack::node_if(MeleeCondition(can_move_melee), ATTACK_INTERVAL),
            StopAttackingIfTargetInvalid::node_with(StopAttackingIfTargetInvalid {
                stop_when: Some(StopCondition(|cx, memories, target| {
                    !is_still_reachable(cx, memories, target)
                })),
                ..StopAttackingIfTargetInvalid::default()
            }),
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

/// `registerGoals` of a fresh creaking: its brain (the sensor delays are the constructor's,
/// drawn next from the entity random).
pub fn register_goals(ai: &mut MobAi, _type_id: i32) {
    ai.brain = Some(Box::new(Brain::new(&brain_spec(), &mut JavaRandom::new(0))));
}

/// The constructor's species draws from `E` after the goals: none (the sensor delays are the
/// shared constructor's).
pub fn constructor_draws(ai: &mut MobAi, e: &mut JavaRandom) {
    let _ = (ai, e);
}

/// `customServerAiStep`: the freeze check, the brain tick and the activity update.
pub fn custom_server_ai_step(cx: &mut AiCx<'_, '_>, brain: Option<&mut Brain>) {
    let Some(brain) = brain else {
        return;
    };
    check_can_move(cx, &mut brain.memories);
    brain.tick(cx);
    update_activity(cx.mob, brain);
}

/// `CreakingAi.updateActivity`: the default activity while frozen, else FIGHT then IDLE,
/// then the record's target from the brain (`getTarget` is `getTargetFromBrain`).
fn update_activity(cx: &mut MobCtx<'_>, brain: &mut Brain) {
    if can_move(cx.mob()) {
        brain.set_active_activity_to_first_valid(&[Activity::Fight, Activity::Idle]);
    } else {
        brain.use_default_activity();
    }
    let target = brain.memories.entity(MemoryId::AttackTarget);
    cx.mob_mut().mob.target = target;
}

/// `Creaking.checkCanMove` (see the module documentation); returns whether it may move.
fn check_can_move(cx: &mut AiCx<'_, '_>, memories: &mut Memories) -> bool {
    let now = decide_can_move(cx, memories);
    let before = cx
        .mob
        .mob()
        .species
        .creaking()
        .is_none_or(|data| data.can_move);
    if now != before {
        entity_action(cx);
        if now {
            make_sound(cx.mob, "minecraft:entity.creaking.unfreeze");
        } else {
            stop_in_place(cx);
            make_sound(cx.mob, "minecraft:entity.creaking.freeze");
        }
        if let Some(data) = data_mut(cx.mob) {
            data.can_move = now;
        }
        sync_cx(cx.mob);
    }
    now
}

/// The decision part of `checkCanMove`, which may activate or deactivate.
fn decide_can_move(cx: &mut AiCx<'_, '_>, memories: &mut Memories) -> bool {
    let players: Vec<EntityRef> = memories.entities(MemoryId::NearestPlayers).to_vec();
    let active = cx
        .mob
        .mob()
        .species
        .creaking()
        .is_some_and(|data| data.is_active);
    if players.is_empty() {
        if active {
            deactivate(cx, memories);
        }
        return true;
    }
    let mut has_potential_target = false;
    for player in players {
        let Some(facts) = cx.mob.living(player) else {
            continue;
        };
        if !super::can_attack(cx.mob, &facts) {
            continue;
        }
        has_potential_target = true;
        let disguised = super::cow::item_tagged(facts.head, "minecraft:gaze_disguise_equipment");
        if (!active || !disguised) && is_looking_at_me(cx, &facts) {
            if active {
                return false;
            }
            let (me, them) = (cx.mob.base().pos, facts.pos);
            let distance =
                (me.x - them.x).powi(2) + (me.y - them.y).powi(2) + (me.z - them.z).powi(2);
            if distance < ACTIVATION_RANGE_SQ {
                activate(cx, memories, player);
                return false;
            }
        }
    }
    if !has_potential_target && active {
        deactivate(cx, memories);
    }
    true
}

/// `LivingEntity.isLookingAtMe(target, 0.5, false, true, eyeY, y + 0.5, (eyeY + y) / 2)` of the
/// creaking.
fn is_looking_at_me(cx: &mut AiCx<'_, '_>, player: &LivingFacts) -> bool {
    let Some(living) = cx.mob.players.living(match player.entity {
        EntityRef::Player(id) => id,
        EntityRef::Stored(_) => return false,
    }) else {
        return false;
    };
    let look = normalize(crate::interaction::clip::view_vector(
        living.pitch,
        living.yaw,
    ));
    let me = cx.mob.base().pos;
    let eye_y = cx.mob.eye_pos().y;
    let feet_y = me.y;
    for gaze in [eye_y, feet_y + 0.5, f64::midpoint(eye_y, feet_y)] {
        let dir = Vec3::new(
            me.x - living.feet.x,
            gaze - living.eyes.y,
            me.z - living.feet.z,
        );
        let dir = normalize(dir);
        let dot = look.x * dir.x + look.y * dir.y + look.z * dir.z;
        // Cone 0.5, adjustForDistance false.
        if dot > 1.0 - 0.5
            && crate::entity::ai::sensing::line_of_sight(
                cx.mob.world.as_dyn(),
                living.eyes,
                Vec3::new(me.x, gaze, me.z),
            )
        {
            return true;
        }
    }
    false
}

fn length(v: Vec3) -> f64 {
    (v.x * v.x + v.y * v.y + v.z * v.z).sqrt()
}

/// `Vec3.normalize`: zero below a length of 1e-5.
fn normalize(v: Vec3) -> Vec3 {
    let len = length(v);
    if len < 1.0e-5 {
        Vec3::ZERO
    } else {
        Vec3::new(v.x / len, v.y / len, v.z / len)
    }
}

/// `Creaking.activate(player)`.
fn activate(cx: &mut AiCx<'_, '_>, memories: &mut Memories, player: EntityRef) {
    memories.set(MemoryId::AttackTarget, MemoryValue::Entity(player));
    entity_action(cx);
    make_sound(cx.mob, "minecraft:entity.creaking.activate");
    if let Some(data) = data_mut(cx.mob) {
        data.is_active = true;
    }
    sync_cx(cx.mob);
}

/// `Creaking.deactivate()`.
fn deactivate(cx: &mut AiCx<'_, '_>, memories: &mut Memories) {
    memories.erase(MemoryId::AttackTarget);
    entity_action(cx);
    make_sound(cx.mob, "minecraft:entity.creaking.deactivate");
    if let Some(data) = data_mut(cx.mob) {
        data.is_active = false;
    }
    sync_cx(cx.mob);
}

/// `this.gameEvent(GameEvent.ENTITY_ACTION)` at the mob.
fn entity_action(cx: &mut AiCx<'_, '_>) {
    let id = cx.mob.id;
    let pos = cx.mob.base().pos;
    cx.mob.world.post_game_event(
        GameEvent::ENTITY_ACTION,
        pos,
        &GameEventContext::of(EntityRef::Stored(id)),
    );
}

/// `makeSound(sound)`: the sound with the voice pitch (two entity random floats).
pub(crate) fn make_sound(cx: &mut MobCtx<'_>, name: &str) {
    let pitch = super::super::sounds::voice_pitch(cx);
    if let Some(sound) = sound_id(name) {
        cx.sound(sound, 1.0, pitch);
    }
}

/// `Creaking.stopInPlace`: the navigation stops, the inputs, speed and motion drop to zero.
fn stop_in_place(cx: &mut AiCx<'_, '_>) {
    cx.nav.stop();
    let body = &mut cx.mob.mob_mut().mob.body;
    body.xxa = 0.0;
    body.yya = 0.0;
    body.zza = 0.0;
    body.speed = 0.0;
    body.jumping = false;
    cx.mob.base_mut().motion = Vec3::ZERO;
}

// =============================================================================================
// The heart
// =============================================================================================

/// `Creaking.tick`'s heart check: a heart-bound creaking whose heart no longer protects it
/// loses its health.
pub fn heart_check(cx: &mut MobCtx<'_>) {
    let Some(home) = data(cx.mob()).and_then(|data| data.home_pos) else {
        return;
    };
    let protected = creaking_heart::is_protector(cx.world, home, cx.id);
    if !protected {
        let id = cx.id;
        if let Some(EntityKind::Mob(mob)) = cx
            .world
            .context()
            .entities
            .get_mut(id)
            .map(|entity| &mut entity.kind)
        {
            mob.living.health = 0.0;
        }
    }
}

/// `Creaking.tearDown`: the death sound, then the discard.
pub fn tear_down(world: &mut dyn BlockWorld, id: i32) {
    let mut players = crate::entity::players::NoPlayers;
    let mut cx = MobCtx {
        world,
        players: &mut players,
        id,
    };
    if let Some(sound) = sound_id("minecraft:entity.creaking.death") {
        // `makeSound` draws the voice pitch.
        let pitch = super::super::sounds::voice_pitch(&mut cx);
        cx.sound(sound, 1.0, pitch);
    }
    super::super::remove_mob(cx.world, id, crate::entity::RemovalReason::Discarded);
}

/// `Creaking.setTearingDown`.
pub fn set_tearing_down(world: &mut dyn BlockWorld, id: i32) {
    if let Some(entity) = world.context().entities.get_mut(id) {
        let type_id = entity.base.type_id;
        if let EntityKind::Mob(mob) = &mut entity.kind
            && let super::super::species::Species::Creaking(data) = &mut mob.species
        {
            data.is_tearing_down = true;
            let data = data.clone();
            sync_data(type_id, &data, &mut entity.base.data);
        }
    }
}

/// Writes the creaking's synched values from its record (after a change of the move flag, the
/// activity, the teardown or the home).
pub fn sync_cx(cx: &mut MobCtx<'_>) {
    let type_id = cx.base().type_id;
    let Some(data) = data(cx.mob()).cloned() else {
        return;
    };
    sync_data(type_id, &data, &mut cx.base_mut().data);
}

/// Whether the creaking is heart-bound and tearing down (its death takes 45 ticks).
pub fn is_tearing_down(world: &dyn BlockWorld, id: i32) -> bool {
    let Some(EntityKind::Mob(mob)) = world.context_ref().entities.get(id).map(|e| &e.kind) else {
        return false;
    };
    match &mob.species {
        super::super::species::Species::Creaking(data) => {
            data.home_pos.is_some() && data.is_tearing_down
        }
        _ => false,
    }
}

/// `tickDeath` of a tearing-down creaking: counts its death time, past 45 tears it down.
/// Returns whether it was removed.
pub fn tick_death(world: &mut dyn BlockWorld, id: i32) -> bool {
    match advance_death_counter(world, id) {
        Some(elapsed) if elapsed > TWITCH_DEATH_DURATION => {
            tear_down(world, id);
            true
        }
        _ => false,
    }
}

/// Counts one tick of a tearing-down creaking's death and returns the new count:
/// `None` when the creaking is not tearing down (its counter is left untouched) or
/// no mob is stored under `id`.
fn advance_death_counter(world: &mut dyn BlockWorld, id: i32) -> Option<i32> {
    if !is_tearing_down(world.as_dyn(), id) {
        return None;
    }
    match world.context().entities.get_mut(id).map(|e| &mut e.kind) {
        Some(EntityKind::Mob(mob)) => {
            mob.living.death_time += 1;
            Some(mob.living.death_time)
        }
        _ => None,
    }
}

/// `Creaking.creakingDeathEffects(source)`: blame the source, die, play the twitch sound.
pub fn creaking_death_effects(world: &mut dyn BlockWorld, id: i32, source: &DamageSource) {
    super::super::death::die(world, id, source);
    let mut players = crate::entity::players::NoPlayers;
    let mut cx = MobCtx {
        world,
        players: &mut players,
        id,
    };
    if let Some(sound) = sound_id("minecraft:entity.creaking.twitch") {
        let pitch = super::super::sounds::voice_pitch(&mut cx);
        cx.sound(sound, 1.0, pitch);
    }
}

/// The responsible player of `source`: the causing entity when it is a player, else the
/// direct one (`resolvePlayerResponsibleForDamage`).
fn responsible_player(world: &dyn BlockWorld, source: &DamageSource) -> Option<i32> {
    for entity in [source.causing, source.direct] {
        if let Some(EntityRef::Player(player)) = entity
            && world.players().iter().any(|p| p.entity_id == player)
        {
            return Some(player);
        }
    }
    None
}

// =============================================================================================
// The species hooks
// =============================================================================================

/// `finalizeSpawn`: `Mob`'s part only.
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
pub fn sync_data(type_id: i32, data: &CreakingData, synched: &mut SynchedData) {
    for (name, value) in [
        ("CAN_MOVE", DataValue::Boolean(data.can_move)),
        ("IS_ACTIVE", DataValue::Boolean(data.is_active)),
        ("IS_TEARING_DOWN", DataValue::Boolean(data.is_tearing_down)),
    ] {
        if let Some(slot) = index(type_id, name) {
            synched.set_typed(type_id, slot, value);
        }
    }
    if let Some(slot) = index(type_id, "HOME_POS") {
        match data.home_pos {
            // The default is the empty optional; an encoded value is never its default.
            None => synched.reset(slot),
            Some(pos) => synched.set(slot, DataValue::Encoded(optional_block_pos(Some(pos)))),
        }
    }
}

/// `OptionalStreamCodec` of `BlockPos.STREAM_CODEC`: a present flag byte, then the packed
/// position as a big-endian long.
fn optional_block_pos(pos: Option<BlockPos>) -> Vec<u8> {
    let Some(pos) = pos else {
        return vec![0];
    };
    let packed = (i64::from(pos.x & 0x3FF_FFFF) << 38)
        | (i64::from(pos.z & 0x3FF_FFFF) << 12)
        | i64::from(pos.y & 0xFFF);
    let mut out = vec![1];
    out.extend_from_slice(&packed.to_be_bytes());
    out
}

/// `Creaking.checkSpawnRules`: the monster rule (`Monster.checkMonsterSpawnRules`).
pub fn check_spawn_rules(
    world: &dyn BlockWorld,
    type_id: i32,
    reason: crate::hooks::SpawnReason,
    pos: BlockPos,
    l: &mut dyn RandomSource,
) -> bool {
    super::super::placement::monster_rule(world, type_id, reason, pos, l)
}

/// `customServerAiStep`'s activity update is done; nothing else.
pub fn ai_step(cx: &mut MobCtx<'_>) {
    let _ = cx;
}

/// The species part of `aiStep` before `LivingEntity.aiStep`: the attack and invulnerability
/// animations count down.
pub fn pre_ai_step(cx: &mut MobCtx<'_>) {
    if let Some(data) = data_mut(cx) {
        if data.invulnerability_animation_remaining_ticks > 0 {
            data.invulnerability_animation_remaining_ticks -= 1;
        }
        if data.attack_animation_remaining_ticks > 0 {
            data.attack_animation_remaining_ticks -= 1;
        }
    }
}

/// `Creaking.tick` before the living tick: the heart check. Never removes the mob.
pub fn pre_tick(cx: &mut MobCtx<'_>) -> bool {
    heart_check(cx);
    false
}

/// The species part of `tick` after the living tick.
pub fn post_tick(cx: &mut MobCtx<'_>) {
    let _ = cx;
}

/// `Creaking.hurtServer`'s part after the living one: nothing.
pub fn after_hurt(cx: &mut MobCtx<'_>, source: &DamageSource, outcome: &HurtOutcome) {
    let _ = (cx, source, outcome);
}

/// The species part of `actuallyHurt` after a hurt: nothing.
pub fn on_hurt(cx: &mut MobCtx<'_>, source: &DamageSource, outcome: &HurtOutcome) {
    let _ = (cx, source, outcome);
}

/// `Creaking.hurtServer` before the living one: a heart-bound creak takes every hit without
/// losing health, shows it on the heart and refuses hits no living entity or projectile made
/// without a responsible player.
pub fn before_hurt(
    world: &mut dyn BlockWorld,
    id: i32,
    source: &DamageSource,
    amount: f32,
) -> Option<HurtOutcome> {
    let _ = amount;
    let entity = world.context_ref().entities.get(id)?;
    let EntityKind::Mob(mob) = &entity.kind else {
        return None;
    };
    let super::super::species::Species::Creaking(data) = &mob.species else {
        return None;
    };
    let home = data.home_pos?;
    if source.is_tagged("minecraft:bypasses_invulnerability") {
        return None;
    }
    let dead = mob.living.is_dead_or_dying();
    if data.invulnerability_animation_remaining_ticks > 0 || dead {
        return Some(HurtOutcome::default());
    }
    let player = responsible_player(world.as_dyn(), source);
    let direct_ok = match source.direct {
        Some(EntityRef::Player(_)) => true,
        Some(EntityRef::Stored(other)) => matches!(
            world.context_ref().entities.get(other).map(|e| &e.kind),
            Some(EntityKind::Mob(_) | EntityKind::Projectile(_))
        ),
        None => false,
    };
    if !direct_ok && player.is_none() {
        return Some(HurtOutcome::default());
    }
    if let Some(EntityKind::Mob(mob)) = world.context().entities.get_mut(id).map(|e| &mut e.kind)
        && let super::super::species::Species::Creaking(data) = &mut mob.species
    {
        data.invulnerability_animation_remaining_ticks = INVULNERABILITY_ANIMATION_DURATION;
    }
    let mut players = crate::entity::players::NoPlayers;
    let mut cx = MobCtx {
        world,
        players: &mut players,
        id,
    };
    cx.entity_event(INVULNERABILITY_EVENT);
    let pos = cx.base().pos;
    cx.world.post_game_event(
        GameEvent::ENTITY_ACTION,
        pos,
        &GameEventContext::of(EntityRef::Stored(id)),
    );
    if creaking_heart::is_protector(cx.world, home, id) {
        if let Some(player) = player {
            creaking_heart::creaking_hurt(cx.world, home, player);
        }
        if let Some(sound) = sound_id("minecraft:entity.creaking.sway") {
            let pitch = super::super::sounds::voice_pitch(&mut cx);
            cx.sound(sound, 1.0, pitch);
        }
    }
    Some(HurtOutcome {
        hurt: true,
        dealt: 0.0,
        blocked: 0.0,
        died: false,
    })
}

/// `Creaking.doHurtTarget`'s attack animation and sound, before `Mob.doHurtTarget`.
pub fn before_hurt_target(cx: &mut MobCtx<'_>) {
    if data(cx.mob()).is_none() {
        return;
    }
    if let Some(data) = data_mut(cx) {
        data.attack_animation_remaining_ticks = ATTACK_ANIMATION_DURATION;
    }
    cx.entity_event(ATTACK_EVENT);
    if let Some(sound) = sound_id("minecraft:entity.creaking.attack") {
        let pitch = super::super::sounds::voice_pitch(cx);
        cx.sound(sound, 1.0, pitch);
    }
}

/// The species' own move control: frozen creakings skip theirs (and drop any jump).
pub fn move_control_tick(
    cx: &mut MobCtx<'_>,
    moves: &mut MoveControl,
    jump: &mut JumpControl,
    nav_done: bool,
) -> bool {
    let _ = (moves, jump, nav_done);
    if !can_move(cx.mob()) {
        let body = &mut cx.mob_mut().mob.body;
        body.jumping = false;
        return true;
    }
    false
}

/// `mobInteract`: nothing.
pub fn interact(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    let _ = (cx, player, hand);
    InteractionResult::Pass
}

/// The mob's sound events.
pub fn sounds(mob: &Mob, type_id: i32) -> MobSoundSet {
    let _ = type_id;
    let Some(data) = data(mob) else {
        return MobSoundSet::default();
    };
    let ambient = if data.is_active {
        None
    } else {
        sound_id("minecraft:entity.creaking.ambient")
    };
    let hurt = if data.home_pos.is_some() {
        sound_id("minecraft:entity.creaking.sway")
    } else {
        sound_id("minecraft:entity.generic.hurt")
    };
    MobSoundSet {
        ambient,
        hurt,
        death: sound_id("minecraft:entity.creaking.death"),
        step: sound_id("minecraft:entity.creaking.step"),
    }
}

/// `getMaxExperienceReward`: the constructor's `xpReward` is 0.
pub fn experience_reward(cx: &mut MobCtx<'_>) -> i32 {
    let _ = cx;
    0
}

/// `getMaxHeadYRot`.
pub fn max_head_yaw(mob: &Mob) -> f32 {
    let _ = mob;
    super::DEFAULT_MAX_HEAD_YAW
}

/// `performRangedAttack(target, power)`: nothing.
pub fn perform_ranged_attack(cx: &mut AiCx<'_, '_>, target: EntityRef, power: f32) {
    let _ = (cx, target, power);
}

/// `isFood`: false.
pub fn is_food(item: plank_items::ItemId) -> bool {
    let _ = item;
    false
}

/// `canAttack(target)`: the shared rule.
pub fn can_attack(cx: &MobCtx<'_>, target: &LivingFacts) -> bool {
    crate::entity::ai::targeting::can_attack(cx, target)
}

/// `canUseNonMeleeWeapon(stack)`: false.
pub fn can_use_non_melee_weapon(stack: &plank_items::ItemStack) -> bool {
    let _ = stack;
    false
}

/// `thunderHit`: the base.
pub fn thunder_hit(cx: &mut MobCtx<'_>, bolt: i32) -> ThunderOutcome {
    let _ = (cx, bolt);
    ThunderOutcome::Base
}

/// `killedEntity`: the victim's drops go on.
pub fn killed_entity(cx: &mut MobCtx<'_>, victim: i32, source: &DamageSource) -> bool {
    let _ = (cx, victim, source);
    true
}

/// `canStandOnFluid`: false.
pub fn can_stand_on_fluid(mob: &Mob, fluid_state: u16) -> bool {
    let _ = (mob, fluid_state);
    false
}

/// `isSensitiveToWater`: false.
pub fn hurt_by_water(cx: &mut MobCtx<'_>) {
    let _ = cx;
}

/// `setTarget`'s species part: nothing.
pub fn on_target_set(cx: &mut MobCtx<'_>) {
    let _ = cx;
}

/// `remove`'s species part: nothing.
pub fn before_remove(world: &mut dyn BlockWorld, id: i32) {
    let _ = (world, id);
}

/// `removeWhenFarAway`: the shared rule.
pub fn remove_when_far_away(species: &super::super::species::Species, named: bool) -> Option<bool> {
    let _ = (species, named);
    None
}

/// Whether the kind replaces the ground `travel`: no.
pub fn overrides_travel(mob: &Mob) -> bool {
    let _ = mob;
    false
}

/// The kind's own `travel`: none.
pub fn travel(world: &mut dyn BlockWorld, id: i32) -> Option<Landing> {
    let _ = (world, id);
    None
}

#[cfg(test)]
#[path = "creaking_tests.rs"]
mod tests;
