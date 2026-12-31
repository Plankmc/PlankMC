//! `minecraft:warden` (M11c2 WD): the blind guardian of the deep dark.
//!
//! **Record** ([`WardenData`]): the pose ([`WardenPose`]: standing, emerging, digging,
//! roaring, sniffing), the anger table ([`super::warden_anger`]), the vibration listener's
//! state ([`VibrationData`]) and the synched client anger level. Only `anger` and `listener`
//! are saved (vanilla's `addAdditionalSaveData`).
//!
//! **Attributes** are the type's (health 500, movement speed 0.3, attack damage 30, attack
//! knockback 1.5, knockback resistance 1.0, follow range 24); `xpReward` 5. Dimensions:
//! 0.9 × 2.9 (eye 2.4650002), or 0.9 × 1.0 while digging or emerging (eye 0.85).
//!
//! **Brain** ([`super::warden_ai`]): sensors nearest players and the warden entity sensor;
//! activities CORE, EMERGE, DIG, IDLE, INVESTIGATE, SNIFF, ROAR and FIGHT; the activity is the
//! first valid of EMERGE, DIG, ROAR, FIGHT, INVESTIGATE, SNIFF, IDLE after each brain tick.
//!
//! **Vibration listener** (the GE seam): the warden's state lives in its record; the listener
//! is registered under [`ListenerOwner::Entity`](crate::world::game_event::ListenerOwner::Entity)
//! and routes through [`handle_game_event`]. It hears `#minecraft:warden_can_listen` within 16
//! blocks (eye position), unless digging or emerging, dead or on a vibration cooldown; a
//! received vibration sets the 40-tick cooldown, broadcasts entity event 61, plays the tendril
//! clicks and raises anger at its source (see [`WardenVibrationUser`]).
//!
//! **Fight**: the melee hit is 30 damage at 18-tick cooldown (the warden's `doHurtTarget`
//! broadcasts event 4, plays the impact and sets the 40-tick sonic boom cooldown); the sonic
//! boom is a brain behavior (see [`super::warden_ai`]). Digging and emerging make it
//! invulnerable (unless the source bypasses invulnerability); a hurt raises anger at the
//! attacker and may target it.
//!
//! **Darkness**: every `(tickCount + id) % 120 == 0` players within 20 blocks get 260 ticks of
//! darkness when they have none, a weaker one, or one ending within 199 ticks.
//!
//! **Spawn**: no natural entries (the deep dark has none); a shrieker summons one through
//! `WardenSummoner` (the GE `ShriekWarden` seam), `/summon` works. `finalizeSpawn` gives
//! the 1200-tick dig cooldown; a TRIGGERED spawn also emerges (pose, 134 ticks, agitated
//! sound). It never despawns by distance.
//!
//! Known differences: the warden may target its team mates; the client effects
//! (animations, heartbeat and particles) are not modelled.

use plank_types::{BlockPos, Vec3};

use super::super::sounds::MobSoundSet;
use super::super::spawn::{Finalize, SpawnGroupData};
use super::super::species::Species;
use super::super::{Mob, MobCtx};
use super::warden_anger::{AngerLevel, AngerManagement};
use crate::entity::ai::Navigator;
use crate::entity::ai::brain::Brain;
use crate::entity::ai::brain::memory::{Memories, MemoryId, MemoryValue};
use crate::entity::ai::control::{JumpControl, MoveControl};
use crate::entity::ai::{AiCx, LivingFacts, MobAi};
use crate::entity::data::{DataValue, SynchedData};
use crate::entity::lightning::ThunderOutcome;
use crate::entity::physics::movement::Landing;
use crate::entity::players::{NoPlayers, PlayerChange, PlayerPort};
use crate::entity::{EntityKind, EntityRef};
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::InteractionResult;
use crate::living::damage::{DamageSource, HurtOutcome};
use crate::living::effects::{INFINITE_DURATION, MobEffectInstance};
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;
use crate::world::game_event::vibration::{self, PositionSource, VibrationData, VibrationUser};
use crate::world::game_event::{
    Delivery, GameEvent, GameEventContext, ListenerEntry, VibrationTag,
};

/// `Warden.VIBRATION_COOLDOWN_TICKS`.
pub const VIBRATION_COOLDOWN_TICKS: i64 = 40;
/// `Warden.TIME_TO_USE_MELEE_UNTIL_SONIC_BOOM`.
pub const TIME_TO_USE_MELEE_UNTIL_SONIC_BOOM: i32 = 200;
/// `Warden.MAX_HEALTH`.
pub const MAX_HEALTH: f32 = 500.0;
/// `Warden.MOVEMENT_SPEED_WHEN_FIGHTING`.
pub const MOVEMENT_SPEED_WHEN_FIGHTING: f32 = 0.3;
/// `Warden.KNOCKBACK_RESISTANCE`.
pub const KNOCKBACK_RESISTANCE: f32 = 1.0;
/// `Warden.ATTACK_KNOCKBACK`.
pub const ATTACK_KNOCKBACK: f32 = 1.5;
/// `Warden.ATTACK_DAMAGE`.
pub const ATTACK_DAMAGE: i32 = 30;
/// `Warden.FOLLOW_RANGE`.
pub const FOLLOW_RANGE: i32 = 24;
/// `Warden.DARKNESS_DISPLAY_LIMIT`.
pub const DARKNESS_DISPLAY_LIMIT: i32 = 200;
/// `Warden.DARKNESS_DURATION`.
pub const DARKNESS_DURATION: i32 = 260;
/// `Warden.DARKNESS_RADIUS`.
pub const DARKNESS_RADIUS: i32 = 20;
/// `Warden.DARKNESS_INTERVAL`.
pub const DARKNESS_INTERVAL: i64 = 120;
/// `Warden.ANGERMANAGEMENT_TICK_DELAY`.
pub const ANGERMANAGEMENT_TICK_DELAY: i64 = 20;
/// `Warden.DEFAULT_ANGER`.
pub const DEFAULT_ANGER: i32 = 35;
/// `Warden.PROJECTILE_ANGER`.
pub const PROJECTILE_ANGER: i32 = 10;
/// `Warden.ON_HURT_ANGER_BOOST`.
pub const ON_HURT_ANGER_BOOST: i32 = 20;
/// `Warden.RECENT_PROJECTILE_TICK_THRESHOLD`.
pub const RECENT_PROJECTILE_TICK_THRESHOLD: i64 = 100;
/// `Warden.TOUCH_COOLDOWN_TICKS`.
pub const TOUCH_COOLDOWN_TICKS: i64 = 20;
/// `Warden.PROJECTILE_ANGER_DISTANCE`.
pub const PROJECTILE_ANGER_DISTANCE: f64 = 30.0;
/// `Warden.xpReward`.
pub const XP_REWARD: i32 = 5;
/// `Warden.VibrationUser.GAME_EVENT_LISTENER_RANGE`.
pub const GAME_EVENT_LISTENER_RANGE: i32 = 16;
/// `Warden.getSoundVolume`.
pub const SOUND_VOLUME: f32 = 4.0;
/// `Warden.getSecondsToDisableBlocking`.
pub const SHIELD_DISABLE_SECONDS: f32 = 5.0;
/// The digging/emerging box height (`EntityDimensions.fixed(width, 1.0F)`).
pub const DIGGING_HEIGHT: f32 = 1.0;

/// The warden's poses (vanilla `Pose`; Plank keeps them in the record).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum WardenPose {
    /// `Pose.STANDING`.
    #[default]
    Standing,
    /// `Pose.EMERGING`.
    Emerging,
    /// `Pose.DIGGING`.
    Digging,
    /// `Pose.ROARING`.
    Roaring,
    /// `Pose.SNIFFING`.
    Sniffing,
}

impl WardenPose {
    /// The `Pose` id the synched value carries.
    pub const fn id(self) -> i32 {
        match self {
            Self::Standing => 0,
            Self::Roaring => 11,
            Self::Sniffing => 12,
            Self::Emerging => 13,
            Self::Digging => 14,
        }
    }

    /// Whether the warden is digging or emerging (`Warden.isDiggingOrEmerging`).
    pub const fn is_digging_or_emerging(self) -> bool {
        matches!(self, Self::Digging | Self::Emerging)
    }
}

/// `Warden`'s own fields.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WardenData {
    /// The pose as the server reads it; the synched `DATA_POSE` follows it.
    pub pose: WardenPose,
    /// `angerManagement`.
    pub anger: AngerManagement,
    /// `vibrationData`.
    pub vibration: VibrationData,
    /// `CLIENT_ANGER_LEVEL` (synched data).
    pub client_anger_level: i32,
    /// The digging behavior asked for removal: done at the end of the tick, once no other
    /// behavior can still touch the record (vanilla removes mid-tick).
    pub wants_remove: bool,
}

impl WardenData {
    /// `readAdditionalSaveData`'s species part.
    pub fn load(&mut self, nbt: &plank_nbt::Compound) {
        self.anger = AngerManagement::decode(nbt);
        self.client_anger_level = 0;
        self.vibration = nbt
            .compound(vibration::NBT_TAG_KEY)
            .map_or_else(VibrationData::new, VibrationData::decode);
    }

    /// `addAdditionalSaveData`'s species part.
    pub fn save(&self, out: &mut plank_nbt::Compound) {
        self.anger.encode(out);
        out.insert(
            vibration::NBT_TAG_KEY,
            plank_nbt::Tag::Compound(self.vibration.encode()),
        );
    }
}

/// The NBT keys the kind's codec owns.
pub const KEYS: &[&str] = &["anger", "listener"];

/// The warden fields of a mob.
pub fn data(mob: &Mob) -> Option<&WardenData> {
    match &mob.species {
        Species::Warden(data) => Some(data),
        _ => None,
    }
}

/// The warden fields of a mob, mutable.
pub fn data_mut(mob: &mut Mob) -> Option<&mut WardenData> {
    match &mut mob.species {
        Species::Warden(data) => Some(data),
        _ => None,
    }
}

impl Mob {
    /// The warden's pose (standing for any other mob).
    pub fn warden_pose(&self) -> WardenPose {
        data(self).map_or(WardenPose::Standing, |data| data.pose)
    }

    /// `Warden.isDiggingOrEmerging`.
    pub fn is_digging_or_emerging(&self) -> bool {
        self.warden_pose().is_digging_or_emerging()
    }
}

/// The mob's brain, if it has one.
pub fn brain(mob: &Mob) -> Option<&Brain> {
    mob.ai.as_deref()?.brain.as_deref()
}

/// The mob's brain, if it has one, mutable.
pub fn brain_mut(mob: &mut Mob) -> Option<&mut Brain> {
    mob.ai.as_deref_mut()?.brain.as_deref_mut()
}

/// `setPose(pose)`.
pub fn set_pose(cx: &mut MobCtx<'_>, pose: WardenPose) {
    if let Some(data) = data_mut(cx.mob_mut()) {
        data.pose = pose;
    }
    let type_id = cx.base().type_id;
    write_pose(type_id, pose, &mut cx.base_mut().data);
}

/// The synched `DATA_POSE` of `pose` (standing is the default, so it clears the slot and is
/// sent again).
fn write_pose(type_id: i32, pose: WardenPose, synched: &mut SynchedData) {
    if let Some(slot) = crate::entity::data::index(type_id, "DATA_POSE") {
        synched.set_typed(type_id, slot, DataValue::Int(pose.id()));
    }
}

/// The warden's dimensions for `pose`: the type's, or `width × 1.0` while digging or emerging
/// (`Warden.getDefaultDimensions`).
pub fn dimensions(base: (f32, f32, f32), pose: WardenPose) -> (f32, f32, f32) {
    if pose.is_digging_or_emerging() {
        let (width, _, _) = base;
        (width, DIGGING_HEIGHT, DIGGING_HEIGHT * 0.85)
    } else {
        base
    }
}

/// [`dimensions`] for the species' current pose, `None` for another species.
pub fn pose_dimensions(species: &Species, base: (f32, f32, f32)) -> Option<(f32, f32, f32)> {
    match species {
        Species::Warden(data) => Some(dimensions(base, data.pose)),
        _ => None,
    }
}

// =============================================================================================
// The brain and the constructor
// =============================================================================================

/// `registerGoals` (actually `makeBrain`): the warden's brain, built without drawing (the
/// constructor draws the sensor delays from `E` next).
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    let _ = type_id;
    ai.brain = Some(Box::new(Brain::new(
        &super::warden_ai::brain_spec(),
        &mut JavaRandom::new(0),
    )));
    // `Warden`'s constructor: `getNavigation().setCanFloat(true)` (the path profile already
    // has it) and the maluses (the profile's row).
    Navigator::set_can_float(&mut ai.navigation, true);
}

/// The constructor's species draws from `E` after the goals: none.
pub fn constructor_draws(ai: &mut MobAi, e: &mut JavaRandom) {
    let _ = (ai, e);
}

/// `finalizeSpawn`: the 1200-tick dig cooldown; a TRIGGERED spawn emerges.
pub(crate) fn finalize(
    fin: &mut Finalize<'_, '_>,
    group: &mut SpawnGroupData,
    pos: Vec3,
    yaw: f32,
) {
    let _ = (pos, yaw);
    // Vanilla's `TRIGGERED` finalize reason (a shrieker's warden, or an enchantment-summoned
    // one) emerges; Paper adds the shrieker's warden with the `NATURAL` spawn reason.
    let triggered = matches!(
        fin.reason,
        crate::hooks::SpawnReason::Triggered | crate::hooks::SpawnReason::Enchantment
    );
    if let Some(brain) = fin
        .mob
        .ai
        .as_deref_mut()
        .and_then(|ai| ai.brain.as_deref_mut())
    {
        brain.memories.set_with_expiry(
            MemoryId::DigCooldown,
            MemoryValue::Bool(true),
            i64::from(super::warden_ai::DIGGING_COOLDOWN),
        );
        if triggered {
            brain.memories.set_with_expiry(
                MemoryId::IsEmerging,
                MemoryValue::Bool(true),
                i64::from(super::warden_ai::EMERGE_DURATION),
            );
        }
    }
    if triggered {
        if let Some(data) = data_mut(fin.mob) {
            data.pose = WardenPose::Emerging;
        }
        if let Some(sound) = super::super::sounds::sound_id("minecraft:entity.warden.agitated") {
            fin.world
                .context()
                .events
                .entities
                .push(crate::entity::events::EntityEvent::Sound {
                    sound,
                    source: crate::world::events::SoundSource::Hostile,
                    pos,
                    volume: 5.0,
                    pitch: 1.0,
                    except: None,
                });
        }
    }
    fin.generic(group);
}

/// The synched values the record decides: `CLIENT_ANGER_LEVEL` and the pose of a warden that
/// is not standing (a standing one may hold the dying pose, which is not the record's).
pub fn sync_data(type_id: i32, data: &WardenData, synched: &mut SynchedData) {
    if data.pose != WardenPose::Standing {
        write_pose(type_id, data.pose, synched);
    }
    if let Some(slot) = crate::entity::data::index(type_id, "CLIENT_ANGER_LEVEL") {
        synched.set_typed(type_id, slot, DataValue::Int(data.client_anger_level));
    }
}

// =============================================================================================
// Spawn rules
// =============================================================================================

/// `SpawnPlacements`: `NO_RESTRICTIONS` placement, `MOTION_BLOCKING_NO_LEAVES` heightmap and
/// `Monster.checkMonsterSpawnRules` (difficulty, the dark-enough light draws, a valid floor).
pub fn check_spawn_rules(
    world: &dyn BlockWorld,
    type_id: i32,
    reason: crate::hooks::SpawnReason,
    pos: BlockPos,
    l: &mut dyn crate::loot::random::RandomSource,
) -> bool {
    super::super::placement::monster_rule(world, type_id, reason, pos, l)
}

// =============================================================================================
// The tick
// =============================================================================================

/// `customServerAiStep`: the brain tick, the darkness pulse, the anger tick and the activity
/// update (the brain is detached from the record while it ticks).
pub fn custom_server_ai_step(cx: &mut AiCx<'_, '_>, mut brain: Option<&mut Brain>) {
    if let Some(brain) = brain.as_deref_mut() {
        brain.tick(cx);
    }
    let (tick_count, id) = (i64::from(cx.mob.base().tick_count), i64::from(cx.mob.id));
    if (tick_count + id) % DARKNESS_INTERVAL == 0 {
        apply_darkness_around(cx.mob);
    }
    if tick_count % ANGERMANAGEMENT_TICK_DELAY == 0 {
        tick_anger(cx.mob);
    }
    if let Some(brain) = brain {
        super::warden_ai::update_activity(brain);
    }
}

/// `AngerManagement.tick` and `syncClientAngerLevel` every 20 ticks.
fn tick_anger(cx: &mut MobCtx<'_>) {
    let id = cx.id;
    let mut anger = match data_mut(cx.mob_mut()) {
        Some(data) => std::mem::take(&mut data.anger),
        None => return,
    };
    anger.tick(&mut *cx.world, id);
    let target = attack_target(cx.world, id);
    let active = anger.get_active_anger(target);
    if let Some(data) = data_mut(cx.mob_mut()) {
        data.anger = anger;
        data.client_anger_level = active;
    }
    let type_id = cx.base().type_id;
    if let Some(slot) = crate::entity::data::index(type_id, "CLIENT_ANGER_LEVEL") {
        cx.base_mut()
            .data
            .set_typed(type_id, slot, DataValue::Int(active));
    }
}

/// `Warden.tick`'s server part: the vibration tick, then `setDigCooldown` for a persistent
/// warden.
pub fn pre_tick(cx: &mut MobCtx<'_>) -> bool {
    move_listener(&mut *cx.world, cx.id);
    tick_vibration(&mut *cx.world, cx.id);
    if cx.mob().mob.persistence_required {
        set_dig_cooldown(cx);
    }
    false
}

/// The species part of `tick` after the living tick: the deferred removal of a digging
/// warden.
pub fn post_tick(cx: &mut MobCtx<'_>) {
    let wants = data(cx.mob()).is_some_and(|data| data.wants_remove);
    if wants {
        crate::entity::mob::remove_mob(
            &mut *cx.world,
            cx.id,
            crate::entity::RemovalReason::Discarded,
        );
    }
}

/// The species part of `aiStep`.
pub fn ai_step(cx: &mut MobCtx<'_>) {
    let _ = cx;
}

/// The species part of `aiStep` before `LivingEntity.aiStep`.
pub fn pre_ai_step(cx: &mut MobCtx<'_>) {
    let _ = cx;
}

// =============================================================================================
// Hurt, target and push
// =============================================================================================

/// `isInvulnerableTo`: while digging or emerging, unless the source bypasses invulnerability.
pub fn before_hurt(
    world: &mut dyn BlockWorld,
    id: i32,
    source: &DamageSource,
    amount: f32,
) -> Option<HurtOutcome> {
    let _ = amount;
    if source.is_tagged("minecraft:bypasses_invulnerability") {
        return None;
    }
    let digging = match world.context_ref().entities.get(id).map(|e| &e.kind) {
        Some(EntityKind::Mob(mob)) => mob.is_digging_or_emerging(),
        _ => false,
    };
    digging.then(HurtOutcome::default)
}

/// `hurtServer` after the living hurt: anger at the attacker and, with no attack target, a
/// direct hit (or one within 5 blocks) sets it.
pub fn after_hurt(cx: &mut MobCtx<'_>, source: &DamageSource, outcome: &HurtOutcome) {
    let _ = outcome;
    if cx.mob().mob.no_ai || cx.mob().is_digging_or_emerging() {
        return;
    }
    let attacker = source.causing;
    increase_anger_at(
        cx,
        attacker,
        AngerLevel::Angry.minimum_anger() + ON_HURT_ANGER_BOOST,
        false,
    );
    if attack_target(cx.world, cx.id).is_none()
        && let Some(attacker) = attacker
        && let Some(facts) = cx.living(attacker)
    {
        let direct = source.direct.is_some() && source.direct == source.causing;
        let close = crate::entity::ai::brain::behaviors::closer_than(cx.base().pos, facts.pos, 5.0);
        if direct || close {
            set_attack_target(cx, attacker);
        }
    }
}

/// `onHurt` on the species (the armadillo's roll-up is the only user); nothing here.
pub fn on_hurt(cx: &mut MobCtx<'_>, source: &DamageSource, outcome: &HurtOutcome) {
    let _ = (cx, source, outcome);
}

/// `setAttackTarget(target)`: erase the roar target, set the attack target, erase the
/// can't-reach time, set the 200-tick sonic boom cooldown.
pub fn set_attack_target(cx: &mut MobCtx<'_>, target: EntityRef) {
    if let Some(brain) = brain_mut(cx.mob_mut()) {
        set_attack_target_in(&mut brain.memories, target);
    }
}

/// [`set_attack_target`] on the memories themselves: the brain tick has them detached from the
/// record.
pub fn set_attack_target_in(memories: &mut Memories, target: EntityRef) {
    memories.erase(MemoryId::RoarTarget);
    memories.set(MemoryId::AttackTarget, MemoryValue::Entity(target));
    memories.erase(MemoryId::CantReachWalkTargetSince);
    memories.set_with_expiry(
        MemoryId::SonicBoomCooldown,
        MemoryValue::Bool(true),
        i64::from(TIME_TO_USE_MELEE_UNTIL_SONIC_BOOM),
    );
}

/// `Warden.doPush`: a touch cooldown, anger at the pushed entity and a disturbance location.
pub fn do_push(cx: &mut MobCtx<'_>, other: EntityRef) {
    if !cx.mob().mob.no_ai {
        let has_cooldown =
            brain(cx.mob()).is_some_and(|brain| brain.memories.has(MemoryId::TouchCooldown));
        if !has_cooldown {
            if let Some(brain) = brain_mut(cx.mob_mut()) {
                brain.memories.set_with_expiry(
                    MemoryId::TouchCooldown,
                    MemoryValue::Bool(true),
                    TOUCH_COOLDOWN_TICKS,
                );
            }
            increase_anger_at(cx, Some(other), DEFAULT_ANGER, true);
            if let Some(pos) = cx.living(other).map(|facts| block_of(facts.pos)) {
                set_disturbance_location(cx, pos);
            }
        }
    }
}

/// `Warden.canAttack(target)`: the target filter.
pub fn can_attack(cx: &MobCtx<'_>, target: &LivingFacts) -> bool {
    can_target(cx, target.entity)
}

/// `WorldBorder.isWithinBounds(pos)`, which the warden's own rules ask.
fn inside_border(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    world.world_border().is_within_bounds_block(pos)
}

/// `Warden.canTargetEntity(entity)`: a living entity of this level that is not creative or
/// spectator, invulnerable, dead or a warden or armor stand (no teams in Plank).
pub fn can_target(cx: &MobCtx<'_>, entity: EntityRef) -> bool {
    let Some(facts) = cx.living(entity) else {
        return false;
    };
    let name = crate::entity::types::type_name(facts.type_id).unwrap_or("");
    facts.alive
        && !facts.creative
        && !facts.spectator
        && !facts.invulnerable
        && name != "minecraft:armor_stand"
        && name != "minecraft:warden"
        && inside_border(cx.world.as_dyn(), block_of(facts.pos))
        && inside_border(cx.world.as_dyn(), cx.base().block_pos())
}

/// [`can_target`] from the level and the warden's id (the anger table's filter).
pub fn can_target_entity(world: &mut dyn BlockWorld, id: i32, entity: EntityRef) -> bool {
    let mut players = NoPlayers;
    let cx = MobCtx {
        world,
        players: &mut players,
        id,
    };
    can_target(&cx, entity)
}

/// Whether `entity` is a stored warden.
pub fn is_warden(world: &dyn BlockWorld, entity: EntityRef) -> bool {
    let EntityRef::Stored(id) = entity else {
        return false;
    };
    matches!(
        world.context_ref().entities.get(id).map(|e| &e.kind),
        Some(EntityKind::Mob(mob)) if data(mob).is_some()
    )
}

/// `Warden.ignoreExplosion`: a digging or emerging warden is neither hurt nor pushed by an
/// explosion.
pub fn ignores_explosion(world: &dyn BlockWorld, entity: EntityRef) -> bool {
    let EntityRef::Stored(id) = entity else {
        return false;
    };
    match world.context_ref().entities.get(id).map(|e| &e.kind) {
        Some(EntityKind::Mob(mob)) => mob.is_digging_or_emerging(),
        _ => false,
    }
}

/// `BlockPos.containing(pos)`.
fn block_of(pos: Vec3) -> BlockPos {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "saturating, like Mth.floor"
    )]
    BlockPos::new(
        pos.x.floor() as i32,
        pos.y.floor() as i32,
        pos.z.floor() as i32,
    )
}

// =============================================================================================
// Anger
// =============================================================================================

/// `getActiveAnger`: the table's anger (the current attack target's if any).
pub fn active_anger(world: &dyn BlockWorld, id: i32) -> i32 {
    let target = attack_target(world, id);
    world
        .context_ref()
        .entities
        .get(id)
        .and_then(|e| match &e.kind {
            EntityKind::Mob(mob) => data(mob).map(|data| data.anger.get_active_anger(target)),
            _ => None,
        })
        .unwrap_or(0)
}

/// `getAngerLevel`.
pub fn anger_level(world: &dyn BlockWorld, id: i32) -> AngerLevel {
    AngerLevel::by_anger(active_anger(world, id))
}

/// `getEntityAngryAt`: the active entity when angry.
pub fn get_entity_angry_at(cx: &mut MobCtx<'_>) -> Option<EntityRef> {
    let id = cx.id;
    if !anger_level(cx.world.as_dyn(), id).is_angry() {
        return None;
    }
    let anger = std::mem::take(&mut data_mut(cx.mob_mut())?.anger);
    let active = anger.get_active_entity(&mut *cx.world, id);
    if let Some(data) = data_mut(cx.mob_mut()) {
        data.anger = anger;
    }
    active
}

/// `increaseAngerAt(entity)` with the default 35.
pub fn anger_at(cx: &mut MobCtx<'_>, entity: Option<EntityRef>) {
    increase_anger_at(cx, entity, DEFAULT_ANGER, true);
}

/// `increaseAngerAt(entity, amount, playSound)`.
pub fn increase_anger_at(
    cx: &mut MobCtx<'_>,
    entity: Option<EntityRef>,
    amount: i32,
    play_sound: bool,
) {
    increase_anger_at_in(cx, None, entity, amount, play_sound);
}

/// [`increase_anger_at`] for the brain tick, whose memories are detached from the record.
pub fn increase_anger_at_in(
    cx: &mut MobCtx<'_>,
    mut detached: Option<&mut Memories>,
    entity: Option<EntityRef>,
    amount: i32,
    play_sound: bool,
) {
    if cx.mob().mob.no_ai {
        return;
    }
    let Some(entity) = entity else {
        return;
    };
    if !can_target(cx, entity) {
        return;
    }
    set_dig_cooldown_in(cx, detached.as_deref_mut());
    let current = match detached.as_deref() {
        Some(memories) => memories.entity(MemoryId::AttackTarget),
        None => attack_target(cx.world.as_dyn(), cx.id),
    };
    let maybe_switch_target = !matches!(current, Some(EntityRef::Player(_)));
    let uuid = super::warden_anger::uuid_of(cx.world.as_dyn(), entity).unwrap_or(0);
    let new_anger = match data_mut(cx.mob_mut()) {
        Some(data) => data.anger.increase_anger(entity, uuid, amount),
        None => return,
    };
    if matches!(entity, EntityRef::Player(_))
        && maybe_switch_target
        && AngerLevel::by_anger(new_anger).is_angry()
    {
        match detached {
            Some(memories) => memories.erase(MemoryId::AttackTarget),
            None => {
                if let Some(brain) = brain_mut(cx.mob_mut()) {
                    brain.memories.erase(MemoryId::AttackTarget);
                }
            }
        }
    }
    if play_sound {
        play_listening_sound(cx);
    }
}

/// `playListeningSound`.
fn play_listening_sound(cx: &mut MobCtx<'_>) {
    if cx.mob().warden_pose() == WardenPose::Roaring {
        return;
    }
    let level = anger_level(cx.world.as_dyn(), cx.id);
    if let Some(sound) = level.listening_sound() {
        let pitch = super::super::sounds::voice_pitch(cx);
        cx.sound(sound, 10.0, pitch);
    }
}

/// `WardenAi.setDigCooldown`: resets the dig cooldown only when the memory already has a
/// value.
pub fn set_dig_cooldown(cx: &mut MobCtx<'_>) {
    set_dig_cooldown_in(cx, None);
}

/// [`set_dig_cooldown`] for the brain tick, whose memories are detached from the record.
pub fn set_dig_cooldown_in(cx: &mut MobCtx<'_>, detached: Option<&mut Memories>) {
    let memories = if let Some(memories) = detached {
        memories
    } else {
        let Some(brain) = brain_mut(cx.mob_mut()) else {
            return;
        };
        &mut brain.memories
    };
    if memories.has(MemoryId::DigCooldown) {
        memories.set_with_expiry(
            MemoryId::DigCooldown,
            MemoryValue::Bool(true),
            i64::from(super::warden_ai::DIGGING_COOLDOWN),
        );
    }
}

/// `WardenAi.setDisturbanceLocation`.
pub fn set_disturbance_location(cx: &mut MobCtx<'_>, position: BlockPos) {
    set_disturbance_location_in(cx, None, position);
}

/// [`set_disturbance_location`] for the brain tick, whose memories are detached from the
/// record.
pub fn set_disturbance_location_in(
    cx: &mut MobCtx<'_>,
    mut detached: Option<&mut Memories>,
    position: BlockPos,
) {
    if !inside_border(cx.world.as_dyn(), position) {
        return;
    }
    if get_entity_angry_at(cx).is_some() {
        return;
    }
    let has_attack_target = match detached.as_deref() {
        Some(memories) => memories.has(MemoryId::AttackTarget),
        None => brain(cx.mob()).is_some_and(|brain| brain.memories.has(MemoryId::AttackTarget)),
    };
    if has_attack_target {
        return;
    }
    set_dig_cooldown_in(cx, detached.as_deref_mut());
    let memories = if let Some(memories) = detached {
        memories
    } else {
        let Some(brain) = brain_mut(cx.mob_mut()) else {
            return;
        };
        &mut brain.memories
    };
    memories.set_with_expiry(
        MemoryId::SniffCooldown,
        MemoryValue::Bool(true),
        super::warden_ai::DISTURBANCE_LOCATION_EXPIRY,
    );
    memories.set_with_expiry(
        MemoryId::LookTarget,
        MemoryValue::Look(crate::entity::ai::brain::memory::PositionTracker::Block(
            position,
        )),
        super::warden_ai::DISTURBANCE_LOCATION_EXPIRY,
    );
    memories.set_with_expiry(
        MemoryId::DisturbanceLocation,
        MemoryValue::Pos(position),
        super::warden_ai::DISTURBANCE_LOCATION_EXPIRY,
    );
    memories.erase(MemoryId::WalkTarget);
}

/// `getTarget` as the warden reads it: the brain's attack target.
pub fn attack_target(world: &dyn BlockWorld, id: i32) -> Option<EntityRef> {
    world
        .context_ref()
        .entities
        .get(id)
        .and_then(|e| match &e.kind {
            EntityKind::Mob(mob) => mob.ai.as_deref().and_then(|ai| {
                ai.brain
                    .as_deref()
                    .and_then(|brain| brain.memories.entity(MemoryId::AttackTarget))
            }),
            _ => None,
        })
}

// =============================================================================================
// The vibration listener
// =============================================================================================

/// The warden's `VibrationSystem.User`: all state lives in the warden's record.
pub struct WardenVibrationUser {
    /// The warden's entity id.
    pub id: i32,
}

impl VibrationUser for WardenVibrationUser {
    fn listener_radius(&self) -> i32 {
        GAME_EVENT_LISTENER_RANGE
    }

    fn position_source(&self) -> PositionSource {
        PositionSource::Entity {
            entity: EntityRef::Stored(self.id),
            y_offset: 0.0,
        }
    }

    /// The entity's eye position (`EntityPositionSource(entity, getEyeHeight())`); the
    /// digging pose lowers the eye, so it is read from the record's dimensions.
    fn position(&self, world: &dyn BlockWorld) -> Option<Vec3> {
        let entity = world.context_ref().entities.get(self.id)?;
        let EntityKind::Mob(mob) = &entity.kind else {
            return None;
        };
        let (_, _, eye) = super::super::scaled_dimensions(
            entity.base.type_id,
            &mob.species,
            mob.is_baby(),
            super::super::scale_of(mob),
        );
        Some(super::super::eye_at(entity.base.pos, eye))
    }

    fn listenable_events(&self) -> VibrationTag {
        VibrationTag::WardenCanListen
    }

    fn can_trigger_avoid_vibration(&self) -> bool {
        true
    }

    fn can_receive(
        &mut self,
        world: &mut dyn BlockWorld,
        pos: BlockPos,
        event: GameEvent,
        context: &GameEventContext,
    ) -> bool {
        let _ = event;
        let id = self.id;
        let Some(entity) = world.context_ref().entities.get(id) else {
            return false;
        };
        let EntityKind::Mob(mob) = &entity.kind else {
            return false;
        };
        if mob.mob.no_ai || mob.living.health <= 0.0 {
            return false;
        }
        let Some(data) = data(mob) else {
            return false;
        };
        if data.pose.is_digging_or_emerging() || !inside_border(world.as_dyn(), pos) {
            return false;
        }
        let on_cooldown = mob.ai.as_deref().is_some_and(|ai| {
            ai.brain
                .as_deref()
                .is_some_and(|brain| brain.memories.has(MemoryId::VibrationCooldown))
        });
        if on_cooldown {
            return false;
        }
        let Some(source) = context.source else {
            return true;
        };
        let mut players = NoPlayers;
        let cx = MobCtx {
            world,
            players: &mut players,
            id,
        };
        cx.living(source).is_none() || can_target(&cx, source)
    }

    fn on_receive(
        &mut self,
        world: &mut dyn BlockWorld,
        pos: BlockPos,
        event: GameEvent,
        source: Option<EntityRef>,
        projectile_owner: Option<EntityRef>,
        distance: f32,
    ) {
        let _ = (event, distance);
        let id = self.id;
        let mut players = NoPlayers;
        let mut cx = MobCtx {
            world,
            players: &mut players,
            id,
        };
        if cx.mob().living.health <= 0.0 {
            return;
        }
        if let Some(brain) = brain_mut(cx.mob_mut()) {
            brain.memories.set_with_expiry(
                MemoryId::VibrationCooldown,
                MemoryValue::Bool(true),
                VIBRATION_COOLDOWN_TICKS,
            );
        }
        cx.entity_event(61);
        if let Some(sound) =
            super::super::sounds::sound_id("minecraft:entity.warden.tendril_clicks")
        {
            let pitch = super::super::sounds::voice_pitch(&mut cx);
            cx.sound(sound, 5.0, pitch);
        }
        let mut suspicious_pos = pos;
        if let Some(owner) = projectile_owner {
            if crate::entity::ai::brain::behaviors::closer_than(
                cx.base().pos,
                cx.living(owner).map_or(cx.base().pos, |facts| facts.pos),
                PROJECTILE_ANGER_DISTANCE,
            ) {
                let recent = brain(cx.mob())
                    .is_some_and(|brain| brain.memories.has(MemoryId::RecentProjectile));
                if recent {
                    if can_target(&cx, owner) {
                        suspicious_pos =
                            block_of(cx.living(owner).map_or(cx.base().pos, |f| f.pos));
                    }
                    anger_at(&mut cx, Some(owner));
                } else {
                    increase_anger_at(&mut cx, Some(owner), PROJECTILE_ANGER, true);
                }
            }
            if let Some(brain) = brain_mut(cx.mob_mut()) {
                brain.memories.set_with_expiry(
                    MemoryId::RecentProjectile,
                    MemoryValue::Bool(true),
                    RECENT_PROJECTILE_TICK_THRESHOLD,
                );
            }
        } else {
            anger_at(&mut cx, source);
        }
        if !anger_level(cx.world.as_dyn(), id).is_angry() {
            let anger = match data_mut(cx.mob_mut()) {
                Some(data) => std::mem::take(&mut data.anger),
                None => return,
            };
            let active = anger.get_active_entity(&mut *cx.world, id);
            if let Some(data) = data_mut(cx.mob_mut()) {
                data.anger = anger;
            }
            if projectile_owner.is_some() || active.is_none() || active == source {
                set_disturbance_location(&mut cx, suspicious_pos);
            }
        }
    }
}

/// `VibrationSystem.Ticker.tick` of the warden `id`: takes its vibration state out of the
/// record, ticks it and puts it back.
pub fn tick_vibration(world: &mut dyn BlockWorld, id: i32) {
    let Some(mut data) = take_vibration(world, id) else {
        return;
    };
    let mut user = WardenVibrationUser { id };
    vibration::tick(world, &mut data, &mut user);
    put_vibration(world, id, data);
}

/// The warden's listener delivery ([`crate::world::BlockWorld::handle_game_event`]).
pub fn handle_game_event(
    world: &mut dyn BlockWorld,
    delivery: Delivery,
    event: GameEvent,
    context: &GameEventContext,
    origin: Vec3,
) -> bool {
    let Some(EntityRef::Stored(id)) = delivery.key.entity_id() else {
        return false;
    };
    let is_warden = matches!(
        world.context_ref().entities.get(id).map(|e| &e.kind),
        Some(EntityKind::Mob(mob)) if data(mob).is_some()
    );
    if !is_warden {
        return false;
    }
    let Some(mut data) = take_vibration(world, id) else {
        return false;
    };
    let mut user = WardenVibrationUser { id };
    let handled = vibration::handle_event(world, &mut data, &mut user, event, context, origin);
    put_vibration(world, id, data);
    handled
}

/// Registers the warden's listener ([`on_added`](super::super::spawn::on_added)).
pub fn register_listener(world: &mut dyn BlockWorld, id: i32) {
    let Some(entry) = listener_entry(world, id) else {
        return;
    };
    world.context().game_events.register(entry);
}

/// Keeps the registered listener at the warden's eye position (once per tick).
pub fn move_listener(world: &mut dyn BlockWorld, id: i32) {
    let Some(entry) = listener_entry(world, id) else {
        return;
    };
    let registry = &mut world.context().game_events;
    match registry.get(entry.key) {
        Some(old) if old.position == entry.position => {}
        Some(_) => {
            registry.move_listener(entry.key, entry.position);
        }
        None => {
            registry.register(entry);
        }
    }
}

/// Unregisters the warden's listener when it leaves ([`before_remove`]).
pub fn unregister_listener(world: &mut dyn BlockWorld, id: i32) {
    let dimension = world.context_ref().environment.dimension;
    let key = crate::world::game_event::ListenerKey::entity(dimension, EntityRef::Stored(id));
    world.context().game_events.unregister(key);
}

/// The listener entry of the warden `id`: its eye position, 16-block range, by distance.
fn listener_entry(world: &mut dyn BlockWorld, id: i32) -> Option<ListenerEntry> {
    let dimension = world.context_ref().environment.dimension;
    let mut players = NoPlayers;
    let cx = MobCtx {
        world,
        players: &mut players,
        id,
    };
    let entity = cx.entity()?;
    let EntityKind::Mob(mob) = &entity.kind else {
        return None;
    };
    data(mob)?;
    let eye = cx.eye_pos();
    Some(ListenerEntry::entity(
        dimension,
        EntityRef::Stored(id),
        eye,
        GAME_EVENT_LISTENER_RANGE,
        crate::world::game_event::DeliveryMode::ByDistance,
    ))
}

/// Takes the warden's vibration state out of its record.
fn take_vibration(world: &mut dyn BlockWorld, id: i32) -> Option<VibrationData> {
    let entity = world.context().entities.get_mut(id)?;
    match &mut entity.kind {
        EntityKind::Mob(mob) => data_mut(mob).map(|data| std::mem::take(&mut data.vibration)),
        _ => None,
    }
}

/// Puts the warden's vibration state back.
fn put_vibration(world: &mut dyn BlockWorld, id: i32, vibration: VibrationData) {
    if let Some(entity) = world.context().entities.get_mut(id)
        && let EntityKind::Mob(mob) = &mut entity.kind
        && let Some(data) = data_mut(mob)
    {
        data.vibration = vibration;
    }
}

/// The species' part of `remove` (unregisters the listener), before the record leaves.
pub fn before_remove(world: &mut dyn BlockWorld, id: i32) {
    unregister_listener(world, id);
}

// =============================================================================================
// Darkness
// =============================================================================================

/// `Warden.applyDarknessAround(level, position, source, 20)`: players in survival or
/// adventure within 20 blocks get darkness 260 when they have none, a weaker one or one
/// ending within 199 ticks.
pub fn apply_darkness_around(cx: &mut MobCtx<'_>) {
    let source = Some(EntityRef::Stored(cx.id));
    let position = cx.base().pos;
    apply_darkness(
        &mut *cx.world,
        &mut *cx.players,
        position,
        DARKNESS_RADIUS,
        DARKNESS_DURATION,
        source,
    );
}

/// `MobEffectUtil.addEffectToPlayersAround` with the darkness effect: every survival or
/// adventure player within `radius` of `position` whose darkness is absent, weaker or ending
/// within the display limit gets `duration` ticks of it.
pub fn apply_darkness(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    position: Vec3,
    radius: i32,
    duration: i32,
    source: Option<EntityRef>,
) {
    let Some(darkness) = plank_data::effects::mob_effect_id("minecraft:darkness") else {
        return;
    };
    let darkness = u32::from(darkness);
    let radius = f64::from(radius);
    let candidates: Vec<i32> = world
        .players()
        .iter()
        .filter(|player| {
            matches!(
                player.game_mode,
                plank_types::GameMode::Survival | plank_types::GameMode::Adventure
            ) && {
                let (dx, dy, dz) = (
                    player.feet.x - position.x,
                    player.feet.y - position.y,
                    player.feet.z - position.z,
                );
                dx * dx + dy * dy + dz * dz < radius * radius
            }
        })
        .map(|player| player.entity_id)
        .collect();
    let affected: Vec<i32> = candidates
        .into_iter()
        // `addEffectToPlayersAround`: a source never darkens its allies.
        .filter(|&player| {
            source.is_none_or(|source| {
                !crate::combat::sweep::is_allied_ref(
                    world,
                    source,
                    crate::entity::EntityRef::Player(player),
                )
            })
        })
        .filter(|&player| {
            let current = players.living(player).and_then(|living| {
                living
                    .effect_levels
                    .iter()
                    .find(|(effect, _, _)| *effect == darkness)
                    .map(|&(_, amplifier, duration)| (amplifier, duration))
            });
            current.is_none_or(|(amplifier, duration)| darkness_applies(amplifier, duration))
        })
        .collect();
    for &player in &affected {
        let effect = MobEffectInstance::with_flags(darkness, duration, 0, false, false);
        players.apply(world, player, PlayerChange::AddEffect { effect, source });
    }
}

/// Drains the level's queued darkness pulses (a rule without a player port queued them)
/// into the players: the application runs it while it holds the player port.
pub fn drain_darkness_pulses(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort) {
    let pulses = std::mem::take(&mut world.context().darkness_pulses);
    for pulse in pulses {
        apply_darkness(
            world,
            players,
            pulse.position,
            pulse.radius,
            DARKNESS_DURATION,
            pulse.source,
        );
    }
}

/// `MobEffectUtil.addEffectToPlayersAround`'s filter for one player's current darkness
/// `(amplifier, duration)`: applies when absent, weaker, or ending within 199 ticks.
pub fn darkness_applies(amplifier: i32, duration: i32) -> bool {
    amplifier < 0 || (duration != INFINITE_DURATION && duration < DARKNESS_DISPLAY_LIMIT)
}

// =============================================================================================
// Spawn from a shrieker
// =============================================================================================

/// The warden side of the GE [`ShriekWarden`](crate::world::game_event::ShriekWarden) seam:
/// finds a free spot near the shrieker and spawns an emerging warden.
#[derive(Debug, Clone, Copy, Default)]
pub struct WardenSummoner;

impl crate::world::game_event::ShriekWarden for WardenSummoner {
    /// `SculkShriekerBlockEntity.trySummonWarden` at warning level 4:
    /// `SpawnUtil.trySpawnMob(WARDEN, TRIGGERED, level, pos, 20, 5, 6,
    /// ON_TOP_OF_COLLIDER, false)` through the shared spawn search (20 columns within
    /// ±5, scanned from 6 above to 6 below for a full-collider top, the world border
    /// checked, the warden's own obstruction — no liquid, unobstructed, no collision —
    /// and its ambient sound after the spawn). The warden is not persistent. The
    /// warning level, the 48-block area check and the shrieker's own cooldown are the
    /// shrieker's (SC); this only refuses a level below 4.
    fn try_summon(&self, world: &mut dyn BlockWorld, pos: BlockPos, warning_level: i32) -> bool {
        if warning_level < 4 {
            return false;
        }
        let Some(type_id) = crate::entity::types::type_id("minecraft:warden") else {
            return false;
        };
        crate::entity::spawn_util::try_spawn_mob(
            world,
            type_id,
            crate::hooks::SpawnReason::Triggered,
            pos,
            20,
            5,
            6,
            crate::entity::spawn_util::Strategy::OnTopOfCollider,
            false,
            true,
        )
        .is_some()
    }
}

// =============================================================================================
// The other species hooks
// =============================================================================================

/// `mobInteract`: nothing.
pub fn interact(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    let _ = (cx, player, hand);
    InteractionResult::Pass
}

/// `getMaxHeadYRot`: the default 75.
pub fn max_head_yaw(mob: &Mob) -> f32 {
    let _ = mob;
    super::DEFAULT_MAX_HEAD_YAW
}

/// `canUseNonMeleeWeapon(stack)`: false.
pub fn can_use_non_melee_weapon(stack: &plank_items::ItemStack) -> bool {
    let _ = stack;
    false
}

/// `performRangedAttack(target, power)`: nothing (the brain's sonic boom).
pub fn perform_ranged_attack(cx: &mut AiCx<'_, '_>, target: EntityRef, power: f32) {
    let _ = (cx, target, power);
}

/// The species' own move control: none.
pub fn move_control_tick(
    cx: &mut MobCtx<'_>,
    moves: &mut MoveControl,
    jump: &mut JumpControl,
    nav_done: bool,
) -> bool {
    let _ = (cx, moves, jump, nav_done);
    false
}

/// `isFood`: false.
pub fn is_food(item: plank_items::ItemId) -> bool {
    let _ = item;
    false
}

/// `thunderHit`: the base `Entity.thunderHit`.
pub fn thunder_hit(cx: &mut MobCtx<'_>, bolt: i32) -> ThunderOutcome {
    let _ = (cx, bolt);
    ThunderOutcome::Base
}

/// `killedEntity`: the drops go on.
pub fn killed_entity(cx: &mut MobCtx<'_>, victim: i32, source: &DamageSource) -> bool {
    let _ = (cx, victim, source);
    true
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

/// `canStandOnFluid`: false.
pub fn can_stand_on_fluid(mob: &Mob, fluid_state: u16) -> bool {
    let _ = (mob, fluid_state);
    false
}

/// `isSensitiveToWater`: false.
pub fn hurt_by_water(cx: &mut MobCtx<'_>) {
    let _ = cx;
}

/// The kind's part of `setTarget` once the target changed: nothing.
pub fn on_target_set(cx: &mut MobCtx<'_>) {
    let _ = cx;
}

/// `removeWhenFarAway`: the warden never despawns by distance.
pub fn remove_when_far_away(
    species: &crate::entity::mob::species::Species,
    named: bool,
) -> Option<bool> {
    let _ = (species, named);
    Some(false)
}

/// `getBaseExperienceReward`: `xpReward` 5.
pub fn experience_reward(cx: &mut MobCtx<'_>) -> i32 {
    super::super::drops::mob_experience_reward(cx, XP_REWARD)
}

/// `causeFallDamage`: nothing of its own.
pub fn on_fall(cx: &mut MobCtx<'_>, distance: f64) {
    let _ = (cx, distance);
}

/// The mob's sound events: the anger level's ambient sound (none while roaring or digging),
/// its hurt, death and step.
pub fn sounds(mob: &Mob, type_id: i32) -> MobSoundSet {
    let _ = type_id;
    let pose = mob.warden_pose();
    let ambient = if pose == WardenPose::Roaring || pose.is_digging_or_emerging() {
        None
    } else {
        let target = brain(mob).and_then(|brain| {
            brain
                .memories
                .entity(crate::entity::ai::brain::memory::MemoryId::AttackTarget)
        });
        data(mob).and_then(|data| {
            AngerLevel::by_anger(data.anger.get_active_anger(target)).ambient_sound()
        })
    };
    let step = super::super::sounds::sound_id("minecraft:entity.warden.step");
    MobSoundSet {
        ambient,
        hurt: super::super::sounds::sound_id("minecraft:entity.warden.hurt"),
        death: super::super::sounds::sound_id("minecraft:entity.warden.death"),
        step,
    }
}

/// The warden's melee hit (`MeleeAttack`'s `doHurtTarget`): entity event 4, the attack impact
/// sound, the 40-tick sonic boom cooldown, then the base hit.
pub fn brain_hurt_target(
    cx: &mut AiCx<'_, '_>,
    memories: &mut crate::entity::ai::brain::memory::Memories,
    target: EntityRef,
) -> bool {
    cx.mob.entity_event(4);
    if let Some(sound) = super::super::sounds::sound_id("minecraft:entity.warden.attack_impact") {
        let pitch = super::super::sounds::voice_pitch(cx.mob);
        cx.mob.sound(sound, 10.0, pitch);
    }
    memories.set_with_expiry(
        MemoryId::SonicBoomCooldown,
        MemoryValue::Bool(true),
        i64::from(super::warden_ai::SONIC_BOOM_COOLDOWN),
    );
    crate::entity::mob::attack::do_hurt_target(cx.mob, target)
}

/// The warden's projectile kind (unused): none.
pub fn projectile_kind() -> Option<crate::entity::projectile::ProjectileKind> {
    None
}

#[cfg(test)]
#[path = "warden_tests.rs"]
mod tests;
