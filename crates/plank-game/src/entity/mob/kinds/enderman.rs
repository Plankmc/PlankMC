//! `minecraft:enderman` (M11b design D12, ES): the carried block, staring, persistent anger,
//! teleports and water damage.
//!
//! **State** ([`EndermanData`]): the carried block (`DATA_CARRY_STATE`, NBT
//! `carriedBlockState`; an air state reads as none), the synched `DATA_CREEPY` and
//! `DATA_STARED_AT` flags, `targetChangeTime`, the last stare sound tick, and `NeutralMob`'s
//! persistent anger (`anger_end_time`, `angry_at`; the legacy `AngerTime` is read as an end
//! time of −1, a known difference). Carrying a block makes the enderman persistent
//! (`requiresCustomPersistence`).
//!
//! **Goals** (insertion order): float 0, freeze when looked at 1 (`JUMP`, `MOVE`), melee 2,
//! water-avoiding stroll 7 (probability 0), look at players within 8 (8), random look around
//! 8, leave block 10, take block 11; targets: look for player 1, hurt by 2, endermites 3 (must
//! see), reset universal anger 4 (inactive: Plank has no `universal_anger` rule).
//!
//! **Staring** ([`is_being_stared_by`]): a player without a `#gaze_disguise_equipment` helmet
//! whose view vector points at the enderman's eyes (`dot > 1 − 0.025 / distance`) with a clear
//! collider line from the player's eyes; Paper's `EndermanAttackPlayerEvent` then decides
//! (`entity.enderman_attack_player`). The look-for-player goal does not draw its random
//! interval: it takes the nearest player (feet distance) that stares or that the enderman is
//! angry at, waits `adjustedTickDelay(5)` while turning to it (`DATA_STARED_AT` set), then
//! targets it; a staring target within 4 blocks makes it teleport (Paper's `STARE` escape), one
//! farther than 16 blocks pulls it closer every 15 ticks.
//!
//! **Teleports** ([`teleport`], [`teleport_towards`], [`teleport_to`]): random destinations
//! from the entity random `E` (`nextDouble`, `nextInt(64)`, `nextDouble`; towards a target
//! `nextDouble`, `nextInt(16)`, `nextDouble`), then `randomTeleport`: the destination clamped
//! to the border, then down to the first block of `#entities_can_teleport_to`, which must not
//! be in `#enderman_does_not_teleport_to`; the box must be free of collisions and liquids and
//! of avoided blocks, and the block under the feet must not hold water. Paper's
//! `entity.teleport` hook may cancel or move it. A success stops the navigation, broadcasts
//! entity event 46, level event 2018 (the packed offset) and the teleport sound twice.
//!
//! **Hurt** ([`before_hurt`], [`after_hurt`]): a projectile (not as a passenger) makes it try
//! 64 teleports after Paper's `INDIRECT` escape and refuses the damage; any other hurt without
//! a living attacker teleports it on `E.nextInt(10) != 0` after the `DROWN` or `CRITICAL_HIT`
//! escape. Water and rain hurt it by 1 drown damage a tick ([`hurt_by_water`]); daylight makes
//! it drop its target and teleport (`RUNAWAY`).
//!
//! **Blocks**: with `mob_griefing`, the take goal (`E.nextInt(10) == 0`) picks a block of
//! `#enderman_holdable` within (±2, 0..3, ±2) that an outline ray reaches; the leave goal
//! (`E.nextInt(1000) == 0`) places the carried block on a full collision block that is not
//! bedrock, where it survives and no entity is. Paper skips unloaded blocks and asks
//! `entity.change_block` first. A dying enderman drops its block's loot as if mined with a
//! Silk Touch diamond axe ([`capture_carried_drops`]).
//!
//! Known differences: thrown potions (water bottles hurting it) are not modelled, game events
//! (`teleport`, `block_place`, `block_destroy`) have no listeners, the stare sound is the
//! client's, and the `entity.teleport` destination of a hook is not validated again.

use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ItemId, ItemStack};
use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};

use super::super::sounds::{MobSoundSet, sound_id};
use super::super::species::Species;
use super::super::state::AiNote;
use super::super::{Mob, MobCtx};
use crate::attribute::{AttributeModifier, Operation};
use crate::entity::EntityRef;
use crate::entity::ai::goal::combat::{MeleeAttackGoal, MeleeKind, mob_look_at};
use crate::entity::ai::goal::look::{LookAtPlayerGoal, RandomLookAroundGoal};
use crate::entity::ai::goal::movement::{FloatGoal, RandomStrollGoal};
use crate::entity::ai::goal::target::{
    EntityClass, HurtByTargetGoal, NearestAttackableTargetGoal, TargetBase,
};
use crate::entity::ai::goal::{Flags, GoalKind, JUMP, MOVE, TARGET, reduced_tick_delay};
use crate::entity::ai::targeting::{TargetingConditions, can_attack};
use crate::entity::ai::{AiCx, LivingFacts, MobAi, Navigator};
use crate::entity::data::{DataValue, SynchedData, index};
use crate::entity::physics::collide::no_collision;
use crate::entity::physics::shapes::CollisionContext;
use crate::entity::{EntityKind, events::EntityEvent};
use crate::hooks::{
    Decision, EndermanAttackPlayer, EndermanEscape, EntityChangeBlock, EntityTeleport,
    EscapeReason, TargetReason,
};
use crate::living::damage::{DamageSource, HurtOutcome};
use crate::world::BlockWorld;
use crate::world::events::{SoundSource, WorldEvent};

/// `SPEED_MODIFIER_ATTACKING_ID`.
const ATTACKING: &str = "minecraft:attacking";
/// `minecraft:movement_speed`.
const MOVEMENT_SPEED: &str = "minecraft:movement_speed";
/// `minecraft:follow_range`.
const FOLLOW_RANGE: &str = "minecraft:follow_range";
/// Entity event 46: the teleport particles.
pub const TELEPORT_EVENT: i8 = 46;
/// Level event 2018: the enderman's teleport particles.
pub const TELEPORT_LEVEL_EVENT: i32 = 2018;
/// `MIN_DEAGGRESSION_TIME`: daylight leaves a target alone for 600 ticks.
const MIN_DEAGGRESSION_TIME: i32 = 600;
/// `PERSISTENT_ANGER_TIME`: 20 to 39 seconds.
const ANGER_MIN: i32 = 400;
/// See [`ANGER_MIN`].
const ANGER_MAX: i32 = 780;

/// `Enderman`'s fields (with `NeutralMob`'s).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndermanData {
    /// The carried block state (`DATA_CARRY_STATE`, `carriedBlockState`).
    pub carried: Option<u16>,
    /// `DATA_CREEPY` (screaming, mouth open).
    pub creepy: bool,
    /// `DATA_STARED_AT`.
    pub stared_at: bool,
    /// `targetChangeTime`.
    pub target_change_time: i32,
    /// `lastStareSound`.
    pub last_stare_sound: i32,
    /// `persistentAngerEndTime` (`anger_end_time`).
    pub anger_end_time: i64,
    /// `persistentAngerTarget` (`angry_at`), by UUID.
    pub angry_at: Option<u128>,
    /// Paper's `tickInitialPersistentAnger`: a loaded anger target is set on the first tick.
    pub initial_anger_pending: bool,
}

impl Default for EndermanData {
    fn default() -> Self {
        Self {
            carried: None,
            creepy: false,
            stared_at: false,
            target_change_time: 0,
            last_stare_sound: i32::MIN,
            anger_end_time: 0,
            angry_at: None,
            initial_anger_pending: false,
        }
    }
}

impl EndermanData {
    /// `readAdditionalSaveData`'s enderman part.
    pub fn load(&mut self, nbt: &Compound) {
        self.carried = nbt
            .get("carriedBlockState")
            .and_then(crate::entity::nbt::read_state_tag)
            .filter(|state| !crate::blocks::families::state::is_air(*state));
        self.anger_end_time = nbt.long("anger_end_time").unwrap_or(-1);
        self.angry_at = match nbt.int_array("angry_at") {
            Some([a, b, c, d]) => Some(uuid_from_ints([*a, *b, *c, *d])),
            _ => None,
        };
        self.initial_anger_pending = self.angry_at.is_some();
    }

    /// `addAdditionalSaveData`'s enderman part.
    pub fn save(&self, out: &mut Compound) {
        if let Some(state) = self.carried {
            out.insert("carriedBlockState", crate::entity::nbt::state_tag(state));
        }
        out.insert("anger_end_time", Tag::Long(self.anger_end_time));
        if let Some(uuid) = self.angry_at {
            out.insert("angry_at", Tag::IntArray(uuid_to_ints(uuid).to_vec()));
        }
    }
}

/// A UUID from its four big-endian ints.
fn uuid_from_ints(ints: [i32; 4]) -> u128 {
    ints.iter()
        .fold(0u128, |acc, i| (acc << 32) | u128::from(i.cast_unsigned()))
}

/// A UUID as its four big-endian ints.
#[allow(clippy::cast_possible_truncation, reason = "the 32-bit quarters")]
fn uuid_to_ints(uuid: u128) -> [i32; 4] {
    [
        ((uuid >> 96) as u32).cast_signed(),
        ((uuid >> 64) as u32).cast_signed(),
        ((uuid >> 32) as u32).cast_signed(),
        (uuid as u32).cast_signed(),
    ]
}

/// The enderman fields of `mob`.
pub fn data(mob: &Mob) -> Option<&EndermanData> {
    match &mob.species {
        Species::Enderman(data) => Some(data),
        _ => None,
    }
}

fn data_mut<'a>(cx: &'a mut MobCtx<'_>) -> Option<&'a mut EndermanData> {
    match &mut cx.mob_mut().species {
        Species::Enderman(data) => Some(data),
        _ => None,
    }
}

/// Writes the synched carried block, creepy and stared-at values (the definition's values
/// left unset).
pub fn sync_data(type_id: i32, enderman: &EndermanData, data: &mut SynchedData) {
    if let Some(slot) = index(type_id, "DATA_CARRY_STATE") {
        match enderman.carried {
            None => data.reset(slot),
            Some(state) => data.set(
                slot,
                DataValue::Encoded(super::cow::varint(usize::from(state))),
            ),
        }
    }
    for (name, value) in [
        ("DATA_CREEPY", enderman.creepy),
        ("DATA_STARED_AT", enderman.stared_at),
    ] {
        if let Some(slot) = index(type_id, name) {
            if value {
                data.set(slot, DataValue::Boolean(true));
            } else {
                data.reset(slot);
            }
        }
    }
}

/// Re-syncs the record's synched values after a change of the enderman fields.
fn resync(cx: &mut MobCtx<'_>) {
    let type_id = cx.type_id();
    let Some(entity) = cx.world.context().entities.get_mut(cx.id) else {
        return;
    };
    if let EntityKind::Mob(mob) = &entity.kind
        && let Species::Enderman(enderman) = &mob.species
    {
        let enderman = enderman.clone();
        sync_data(type_id, &enderman, &mut entity.base.data);
    }
}

/// `setCarriedBlock`.
pub fn set_carried(cx: &mut MobCtx<'_>, state: Option<u16>) {
    if let Some(data) = data_mut(cx) {
        data.carried = state;
    }
    resync(cx);
}

/// `registerGoals` of the enderman (see the module documentation).
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    let _ = type_id;
    let goals = &mut ai.goals;
    goals.add(0, GoalKind::Float(FloatGoal::new(&mut ai.navigation)));
    goals.add(
        1,
        GoalKind::Enderman(EndermanGoal::Freeze(FreezeWhenLookedAt::default())),
    );
    goals.add(
        2,
        GoalKind::MeleeAttack(MeleeAttackGoal::new(MeleeKind::Plain, 1.0, false)),
    );
    goals.add(
        7,
        GoalKind::RandomStroll(RandomStrollGoal {
            probability: 0.0,
            ..RandomStrollGoal::water_avoiding(1.0)
        }),
    );
    goals.add(
        8,
        GoalKind::LookAtPlayer(LookAtPlayerGoal::new(EntityClass::Player, 8.0)),
    );
    goals.add(
        8,
        GoalKind::RandomLookAround(RandomLookAroundGoal::default()),
    );
    goals.add(10, GoalKind::Enderman(EndermanGoal::LeaveBlock));
    goals.add(11, GoalKind::Enderman(EndermanGoal::TakeBlock));
    let targets = &mut ai.targets;
    targets.add(
        1,
        GoalKind::Enderman(EndermanGoal::LookForPlayer(LookForPlayer::default())),
    );
    targets.add(2, GoalKind::HurtByTarget(HurtByTargetGoal::new(Vec::new())));
    if let Some(endermite) = crate::entity::types::type_id("minecraft:endermite") {
        targets.add(
            3,
            GoalKind::NearestAttackableTarget(NearestAttackableTargetGoal::new(
                EntityClass::Exact(endermite),
                10,
                true,
                false,
                crate::entity::ai::goal::target::TargetSelector::None,
            )),
        );
    }
    targets.add(4, GoalKind::Enderman(EndermanGoal::ResetUniversalAnger));
}

// =============================================================================================
// Target, anger, tick parts
// =============================================================================================

/// `Enderman.setTarget`'s part once the target changed: no target clears the creepy and
/// stared-at flags and the attacking speed; a target stamps `targetChangeTime`, sets creepy
/// and adds the transient `attacking` speed bonus (+0.15).
pub fn on_target_set(cx: &mut MobCtx<'_>) {
    let target = cx.target();
    let tick_count = cx.base().tick_count;
    let Some(data) = data_mut(cx) else {
        return;
    };
    if target.is_none() {
        data.target_change_time = 0;
        data.creepy = false;
        data.stared_at = false;
        cx.mob_mut()
            .living
            .attributes
            .remove_modifier(MOVEMENT_SPEED, ATTACKING);
    } else {
        data.target_change_time = tick_count;
        data.creepy = true;
        let attributes = &mut cx.mob_mut().living.attributes;
        if !attributes.has_modifier(MOVEMENT_SPEED, ATTACKING) {
            attributes.add_modifier(
                MOVEMENT_SPEED,
                AttributeModifier::new(ATTACKING, f64::from(0.15_f32), Operation::AddValue),
                false,
            );
        }
    }
    resync(cx);
}

/// `Enderman.aiStep`'s part before `LivingEntity.aiStep`: no jump, then Paper's initial anger
/// of a loaded enderman and `updatePersistentAnger(level, true)`.
pub fn before_ai_step(cx: &mut MobCtx<'_>) {
    cx.mob_mut().mob.body.jumping = false;
    let pending = data_mut(cx).is_some_and(|data| std::mem::take(&mut data.initial_anger_pending));
    if pending {
        let angry_at = data(cx.mob()).and_then(|data| data.angry_at);
        if let Some(target) = angry_at.and_then(|uuid| resolve(cx, uuid)) {
            cx.set_target(Some(target), TargetReason::Unknown);
        }
    }
    update_persistent_anger(cx, true);
}

/// The UUID of a living entity (`EntityReference.matches`).
fn uuid_of(cx: &MobCtx<'_>, entity: EntityRef) -> Option<u128> {
    match entity {
        EntityRef::Player(id) => cx.players.living(id).map(|living| living.uuid),
        EntityRef::Stored(id) => cx
            .world
            .context_ref()
            .entities
            .get(id)
            .map(|entity| entity.base.uuid),
    }
}

/// `EntityReference.getLivingEntity`: the living entity with `uuid` (players first).
fn resolve(cx: &MobCtx<'_>, uuid: u128) -> Option<EntityRef> {
    if let Some(player) = cx.world.players().iter().find(|player| {
        cx.players
            .living(player.entity_id)
            .is_some_and(|l| l.uuid == uuid)
    }) {
        return Some(EntityRef::Player(player.entity_id));
    }
    cx.world
        .context_ref()
        .entities
        .iter()
        .find(|entity| entity.base.uuid == uuid && matches!(entity.kind, EntityKind::Mob(_)))
        .map(|entity| EntityRef::Stored(entity.base.id))
}

/// `NeutralMob.isAngry`.
fn is_angry(cx: &MobCtx<'_>) -> bool {
    let end = data(cx.mob()).map_or(0, |data| data.anger_end_time);
    end > 0 && end - cx.game_time() > 0
}

/// `NeutralMob.isValidPlayerTarget`.
fn valid_player_target(cx: &MobCtx<'_>, target: EntityRef) -> bool {
    target.is_player()
        && cx.environment().difficulty != 0
        && cx
            .living(target)
            .is_some_and(|facts| !facts.creative && !facts.spectator)
}

/// `startPersistentAngerTimer`: 20 to 39 seconds from now (`E.nextInt(381) + 400`).
fn start_anger_timer(cx: &mut MobCtx<'_>) {
    let ticks = cx.e().next_int(ANGER_MAX - ANGER_MIN + 1) + ANGER_MIN;
    let end = cx.game_time() + i64::from(ticks);
    if let Some(data) = data_mut(cx) {
        data.anger_end_time = end;
    }
}

/// `NeutralMob.stopBeingAngry` (Paper: the target is forgotten with `FORGOT_TARGET`).
fn stop_being_angry(cx: &mut MobCtx<'_>) {
    cx.mob_mut().mob.last_hurt_by_mob = None;
    if let Some(data) = data_mut(cx) {
        data.angry_at = None;
    }
    cx.set_target(None, TargetReason::ForgotTarget);
    if let Some(data) = data_mut(cx) {
        data.anger_end_time = -1;
    }
}

/// `NeutralMob.updatePersistentAnger(level, stayAngryIfTargetPresent)`.
pub fn update_persistent_anger(cx: &mut MobCtx<'_>, stay: bool) {
    let previous = cx.mob().mob.target;
    let anger = data(cx.mob()).and_then(|data| data.angry_at);
    if let (Some(EntityRef::Stored(prev)), Some(uuid)) = (previous, anger) {
        let dying_mob =
            cx.world
                .context_ref()
                .entities
                .get(prev)
                .is_some_and(|entity| match &entity.kind {
                    EntityKind::Mob(mob) => mob.living.is_dead_or_dying(),
                    _ => false,
                });
        if dying_mob && uuid_of(cx, EntityRef::Stored(prev)) == Some(uuid) {
            stop_being_angry(cx);
            return;
        }
    }
    let target = cx.target();
    if let Some(target) = target {
        let target_uuid = uuid_of(cx, target);
        let new_target = anger.is_none() || target_uuid != anger;
        if new_target && let Some(data) = data_mut(cx) {
            data.angry_at = target_uuid;
        }
        if new_target || stay {
            start_anger_timer(cx);
        }
    }
    if anger.is_some()
        && !is_angry(cx)
        && (target.is_none_or(|target| !valid_player_target(cx, target)) || !stay)
    {
        stop_being_angry(cx);
    }
    if let Some(uuid) = anger
        && let Some(EntityRef::Player(player)) = resolve(cx, uuid)
    {
        let facts = cx.living(EntityRef::Player(player));
        if facts.is_some_and(|f| f.creative || f.spectator) || cx.environment().difficulty == 0 {
            stop_being_angry(cx);
        }
    }
}

/// `NeutralMob.isAngryAt(entity)` (no universal anger in Plank).
fn is_angry_at(cx: &MobCtx<'_>, facts: &LivingFacts) -> bool {
    if !can_attack(cx, facts) {
        return false;
    }
    let anger = data(cx.mob()).and_then(|data| data.angry_at);
    anger.is_some() && uuid_of(cx, facts.entity) == anger
}

/// `Enderman.customServerAiStep`: in daylight, 600 ticks after the last target change, a
/// bright spot under the open sky makes it drop its target and teleport (`E.nextFloat × 30 <
/// (light − 0.4) × 2`, after Paper's `RUNAWAY` escape).
pub fn custom_server_ai_step(cx: &mut AiCx<'_, '_>) {
    let tick_count = cx.mob.base().tick_count;
    let change = data(cx.mob.mob()).map_or(0, |data| data.target_change_time);
    if !crate::entity::ai::goal::movement::is_bright_outside(cx.mob)
        || tick_count < change + MIN_DEAGGRESSION_TIME
    {
        return;
    }
    let light = light_value(cx.mob);
    if light <= 0.5 {
        return;
    }
    let feet = cx.mob.base().block_pos();
    if !crate::entity::ai::goal::movement::can_see_sky(cx.mob.world.as_dyn(), feet) {
        return;
    }
    if cx.mob.e().next_float() * 30.0 < (light - 0.4) * 2.0
        && try_escape(cx.mob, EscapeReason::Runaway)
    {
        cx.mob.set_target(None, TargetReason::Unknown);
        teleport(cx.mob, Some(&mut *cx.nav));
    }
}

/// `getLightLevelDependentMagicValue`: at the eye block, 0 when the feet are not loaded.
fn light_value(cx: &MobCtx<'_>) -> f32 {
    let base = cx.base();
    let pos = base.pos;
    let world = cx.world.as_dyn();
    if !world.is_loaded(base.block_pos()) {
        return 0.0;
    }
    let eye = cx.eye_pos();
    let eye_block = crate::entity::ai::goal::target::block_of(Vec3::new(pos.x, eye.y, pos.z));
    crate::environment::attributes::light_level_dependent_magic_value(
        crate::world::light::max_local_raw_brightness(world, eye_block),
        crate::environment::attributes::ambient_light(cx.environment().dimension),
    )
}

/// Paper's `EndermanEscapeEvent`: whether the escape goes ahead.
fn try_escape(cx: &mut MobCtx<'_>, reason: EscapeReason) -> bool {
    let hooks = cx.hooks();
    let scope = cx.world.context_ref().hook_scope();
    let event = EndermanEscape {
        entity: cx.id,
        reason,
    };
    !matches!(
        hooks.ask(|hooks| hooks.enderman_escape(scope, &event)),
        Decision::Cancel
    )
}

/// `isSensitiveToWater`'s damage: in water or rain, 1 drown damage
/// (`LivingEntity.aiStep`'s tail).
pub fn hurt_by_water(cx: &mut MobCtx<'_>) {
    let base = cx.base();
    let pos = base.pos;
    let top = base.bounding_box()[4];
    let in_water = base.physics.in_water;
    let world = cx.world.as_dyn();
    let in_rain = crate::world::weather::is_raining_at(world, base.block_pos())
        || crate::world::weather::is_raining_at(
            world,
            crate::entity::ai::goal::target::block_of(Vec3::new(pos.x, top, pos.z)),
        );
    if in_water || in_rain {
        let source = DamageSource::of("minecraft:drown");
        let id = cx.id;
        super::super::living::hurt_stored(cx.world, id, &source, 1.0);
    }
}

// =============================================================================================
// Staring
// =============================================================================================

/// Vanilla's `isBeingStaredBy(player)` before Paper's event: no disguise helmet, and the
/// player's view points at the enderman's eyes with a clear line.
pub fn stared_at_by(cx: &MobCtx<'_>, player: i32) -> bool {
    let Some(living) = cx.players.living(player) else {
        return false;
    };
    let Some(facts) = cx.living(EntityRef::Player(player)) else {
        return false;
    };
    if super::cow::item_tagged(facts.head, "minecraft:gaze_disguise_equipment") {
        return false;
    }
    let look = normalize(crate::interaction::clip::view_vector(
        living.pitch,
        living.yaw,
    ));
    let me = cx.base().pos;
    let gaze = cx.eye_pos().y;
    let eyes = living.eyes;
    let dir = Vec3::new(me.x - living.feet.x, gaze - eyes.y, me.z - living.feet.z);
    let dist = length(dir);
    let dir = normalize(dir);
    let dot = look.x * dir.x + look.y * dir.y + look.z * dir.z;
    dot > 1.0 - 0.025 / dist
        && crate::entity::ai::sensing::line_of_sight(
            cx.world.as_dyn(),
            Vec3::new(living.feet.x, eyes.y, living.feet.z),
            Vec3::new(me.x, gaze, me.z),
        )
}

/// `isBeingStaredBy(player)` with Paper's `EndermanAttackPlayerEvent`
/// (`entity.enderman_attack_player`).
pub fn is_being_stared_by(cx: &mut MobCtx<'_>, player: i32) -> bool {
    let stared = stared_at_by(cx, player);
    let hooks = cx.hooks();
    let scope = cx.world.context_ref().hook_scope();
    let event = EndermanAttackPlayer {
        entity: cx.id,
        player,
        stared,
    };
    match hooks.ask(|hooks| hooks.enderman_attack_player(scope, &event)) {
        Decision::Allow => stared,
        Decision::Cancel => false,
        Decision::Modify(value) => value,
    }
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

// =============================================================================================
// Teleports
// =============================================================================================

/// `teleport()`: a random destination within 32 blocks (three `E` draws).
pub fn teleport(cx: &mut MobCtx<'_>, nav: Option<&mut dyn Navigator>) -> bool {
    if !cx.is_alive() {
        return false;
    }
    let pos = cx.base().pos;
    let x = pos.x + (cx.e().next_double() - 0.5) * 64.0;
    let y = pos.y + f64::from(cx.e().next_int(64) - 32);
    let z = pos.z + (cx.e().next_double() - 0.5) * 64.0;
    teleport_to(cx, nav, x, y, z)
}

/// `teleportTowards(entity)`: a destination 16 blocks closer to the entity, give or take.
pub fn teleport_towards(
    cx: &mut MobCtx<'_>,
    nav: Option<&mut dyn Navigator>,
    target: &LivingFacts,
) -> bool {
    let pos = cx.base().pos;
    let half = f64::from(cx.base().height) * 0.5;
    let dir = normalize(Vec3::new(
        pos.x - target.pos.x,
        pos.y + half - target.eye_pos.y,
        pos.z - target.pos.z,
    ));
    let x = pos.x + (cx.e().next_double() - 0.5) * 8.0 - dir.x * 16.0;
    let y = pos.y + f64::from(cx.e().next_int(16) - 8) - dir.y * 16.0;
    let z = pos.z + (cx.e().next_double() - 0.5) * 8.0 - dir.z * 16.0;
    teleport_to(cx, nav, x, y, z)
}

/// `repeatedlyTryToTeleport`: up to 64 random teleports until one works (not as a passenger).
fn repeatedly_try_to_teleport(cx: &mut MobCtx<'_>) {
    if is_passenger(cx.world.as_dyn(), cx.id) {
        return;
    }
    for _ in 0..64 {
        if teleport(cx, None) {
            return;
        }
    }
}

/// `teleport(x, y, z)`: `randomTeleport` with the enderman's avoided blocks, then the
/// particles and sounds of a success (see the module documentation).
pub fn teleport_to(
    cx: &mut MobCtx<'_>,
    nav: Option<&mut dyn Navigator>,
    x: f64,
    y: f64,
    z: f64,
) -> bool {
    if is_passenger(cx.world.as_dyn(), cx.id) {
        return false;
    }
    let old = cx.base().pos;
    let Some(to) = random_destination(cx, x, y, z) else {
        return false;
    };
    let hooks = cx.hooks();
    let scope = cx.world.context_ref().hook_scope();
    let event = EntityTeleport {
        entity: cx.id,
        from: old,
        to,
    };
    let to = match hooks.ask(|hooks| hooks.entity_teleport(scope, &event)) {
        Decision::Cancel => return false,
        Decision::Modify(to) => to,
        Decision::Allow => to,
    };
    let id = cx.id;
    {
        let base = cx.base_mut();
        base.pos = to;
        base.old_pos = to;
        base.old_yaw = base.yaw;
        base.old_pitch = base.pitch;
    }
    cx.world.context().entities.moved(id);
    cx.entity_event(TELEPORT_EVENT);
    stop_navigation(cx, nav);
    if !cx.base().silent {
        let old_block = crate::entity::ai::goal::target::block_of(old);
        let new_block = cx.base().block_pos();
        let pack = |d: i32| (d.clamp(-127, 127) + 127) & 0xFF;
        let data = pack(new_block.x - old_block.x) << 16
            | pack(new_block.y - old_block.y) << 8
            | pack(new_block.z - old_block.z);
        cx.world.context().events.push(WorldEvent::LevelEvent {
            event: TELEPORT_LEVEL_EVENT,
            pos: old_block,
            data,
            global: false,
            except: None,
        });
        if let Some(sound) = sound_id("minecraft:entity.enderman.teleport") {
            // `level.playSound(null, xo, yo, zo, ...)` (the old position is the new one after
            // `snapTo`), then `playSound`.
            cx.world.context().events.entities.push(EntityEvent::Sound {
                sound,
                source: SoundSource::Hostile,
                pos: to,
                volume: 1.0,
                pitch: 1.0,
                except: None,
            });
            cx.sound(sound, 1.0, 1.0);
        }
    }
    true
}

/// `getNavigation().stop()`: on the navigation at hand, else on the record's AI, else through
/// the inbox while the AI is out.
fn stop_navigation(cx: &mut MobCtx<'_>, nav: Option<&mut dyn Navigator>) {
    if let Some(nav) = nav {
        nav.stop();
        return;
    }
    let mob = cx.mob_mut();
    match mob.ai.as_deref_mut() {
        Some(ai) => Navigator::stop(&mut ai.navigation),
        None => mob.mob.ai_inbox.push(AiNote::StopNavigation),
    }
}

/// `randomTeleport(x, y, z, true, #enderman_does_not_teleport_to)` up to the destination
/// check: `None` when no destination is valid.
pub fn random_destination(cx: &MobCtx<'_>, x: f64, y: f64, z: f64) -> Option<Vec3> {
    let world = cx.world.as_dyn();
    let limit = f64::from(crate::world::WORLD_BORDER_LIMIT);
    let x = x.clamp(-limit, limit - f64::from(1.0e-5_f32));
    let z = z.clamp(-limit, limit - f64::from(1.0e-5_f32));
    let mut pos = crate::entity::ai::goal::target::block_of(Vec3::new(x, y, z));
    if !world.is_loaded(pos) {
        return None;
    }
    let mut y = y;
    while pos.y > world.min_y() {
        pos = BlockPos::new(pos.x, pos.y - 1, pos.z);
        let state = world.state(pos);
        if crate::blocks::families::state::in_tag(state, "minecraft:entities_can_teleport_to") {
            return check_destination(cx, x, y, z, state);
        }
        y -= 1.0;
    }
    None
}

/// `checkPositionAndTeleport`'s checks (see the module documentation).
fn check_destination(cx: &MobCtx<'_>, x: f64, y: f64, z: f64, floor: u16) -> Option<Vec3> {
    let avoided = |state: u16| {
        crate::blocks::families::state::in_tag(state, "minecraft:enderman_does_not_teleport_to")
    };
    if avoided(floor) {
        return None;
    }
    let world = cx.world.as_dyn();
    let base = cx.base();
    let half = f64::from(base.width) / 2.0;
    let aabb = [
        x - half,
        y,
        z - half,
        x + half,
        y + f64::from(base.height),
        z + half,
    ];
    if !no_collision(world, &aabb, &CollisionContext::empty()) {
        return None;
    }
    let min = crate::entity::ai::goal::target::block_of(Vec3::new(aabb[0], aabb[1], aabb[2]));
    let max = crate::entity::ai::goal::target::block_of(Vec3::new(aabb[3], aabb[4], aabb[5]));
    let mut liquid = false;
    let mut invalid = false;
    for bx in min.x..=max.x {
        for by in min.y..=max.y {
            for bz in min.z..=max.z {
                let state = world.state(BlockPos::new(bx, by, bz));
                liquid |= !crate::fluids::state::fluid_state(state).is_empty();
                invalid |= avoided(state);
            }
        }
    }
    if liquid || invalid {
        return None;
    }
    // `canRandomlyTeleportTo`: no water under the feet.
    let below = crate::entity::ai::goal::target::block_of(Vec3::new(x, y, z));
    let below = BlockPos::new(below.x, below.y - 1, below.z);
    if crate::fluids::state::fluid_state(world.state(below)).is_water() {
        return None;
    }
    Some(Vec3::new(x, y, z))
}

// =============================================================================================
// Hurt and death
// =============================================================================================

/// `Enderman.hurtServer` before the living one: an invulnerable enderman refuses; a projectile
/// (not as a passenger) refuses after up to 64 teleports (Paper's `INDIRECT` escape first).
/// `None` lets the living pipeline run.
pub fn before_hurt(
    world: &mut dyn BlockWorld,
    id: i32,
    source: &DamageSource,
    amount: f32,
) -> Option<HurtOutcome> {
    let _ = amount;
    let entity = world.context_ref().entities.get(id)?;
    if !source.is_tagged("minecraft:is_projectile") {
        return None;
    }
    let bypasses = source.is_tagged("minecraft:bypasses_invulnerability");
    if entity.base.invulnerable && !bypasses || entity.base.removal.is_some() {
        return Some(HurtOutcome::default());
    }
    if is_passenger(world.as_dyn(), id) {
        return None;
    }
    let mut players = crate::entity::players::NoPlayers;
    let mut cx = MobCtx {
        world,
        players: &mut players,
        id,
    };
    if try_escape(&mut cx, EscapeReason::Indirect) {
        repeatedly_try_to_teleport(&mut cx);
    }
    Some(HurtOutcome::default())
}

/// `Enderman.hurtServer` after the living one: without a living attacker, `E.nextInt(10) != 0`
/// teleports it (Paper's `DROWN` or `CRITICAL_HIT` escape first).
pub fn after_hurt(cx: &mut MobCtx<'_>, source: &DamageSource, outcome: &HurtOutcome) {
    let _ = outcome;
    // `isInvulnerableTo` returned before any of this.
    let bypasses = source.is_tagged("minecraft:bypasses_invulnerability");
    if cx.base().invulnerable && !bypasses {
        return;
    }
    let living_attacker = source
        .causing
        .is_some_and(|causing| cx.living(causing).is_some());
    if living_attacker || cx.e().next_int(10) == 0 {
        return;
    }
    let reason = if source.is_tagged("minecraft:is_drowning") {
        EscapeReason::Drown
    } else {
        EscapeReason::CriticalHit
    };
    if try_escape(cx, reason) {
        teleport(cx, None);
    }
}

/// `Enderman.dropCustomDeathLoot`'s carried block: its loot as mined with a Silk Touch diamond
/// axe at the enderman (the provider draws nothing), appended to `items`.
pub fn capture_carried_drops(world: &mut dyn BlockWorld, id: i32, items: &mut Vec<ItemStack>) {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return;
    };
    let EntityKind::Mob(mob) = &entity.kind else {
        return;
    };
    let Some(state) = data(mob).and_then(|data| data.carried) else {
        return;
    };
    let origin = entity.base.block_pos();
    let Some(table) = crate::loot::block_table(state) else {
        return;
    };
    let tool = silk_touch_axe();
    // The sequences and the level random live in the context the roll reads: take them out.
    let mut sequences = std::mem::replace(
        &mut world.context().loot_sequences,
        crate::loot::random::RandomSequences::new(0),
    );
    let mut level = std::mem::replace(
        &mut world.context().random,
        crate::loot::random::LegacyRandom::new(0),
    );
    let ctx = crate::loot::eval::LootContext {
        world: world.as_dyn(),
        pos: origin,
        state,
        block_entity: None,
        tool: Some(&tool),
        entity_present: true,
        luck: 0.0,
    };
    let stacks = match &table.random_sequence {
        Some(id) => crate::loot::eval::generate(table, &ctx, sequences.get(id)),
        None => crate::loot::eval::generate(table, &ctx, &mut level),
    };
    world.context().loot_sequences = sequences;
    world.context().random = level;
    items.extend(stacks);
}

/// A diamond axe with Silk Touch I (`VanillaEnchantmentProviders.ENDERMAN_LOOT_DROP`).
fn silk_touch_axe() -> ItemStack {
    use plank_items::components::records::Enchantments;
    use plank_items::registry::{Enchantments as Registry, Ref};
    use plank_items::{ComponentType, ComponentValue};
    let Some(axe) = ItemId::from_name("minecraft:diamond_axe") else {
        return ItemStack::EMPTY;
    };
    let mut stack = ItemStack::of(axe, 1);
    if let Some(silk) = Ref::<Registry>::from_name("silk_touch") {
        let levels = std::iter::once((silk, 1)).collect();
        stack.set(
            ComponentType::ENCHANTMENTS,
            ComponentValue::Enchantments(std::sync::Arc::new(Enchantments { levels })),
        );
    }
    stack
}

/// The enderman's sounds: the scream while creepy, else the ambient sound.
pub fn sounds(mob: &Mob, _type_id: i32) -> MobSoundSet {
    let creepy = data(mob).is_some_and(|data| data.creepy);
    MobSoundSet {
        ambient: sound_id(if creepy {
            "minecraft:entity.enderman.scream"
        } else {
            "minecraft:entity.enderman.ambient"
        }),
        hurt: sound_id("minecraft:entity.enderman.hurt"),
        death: sound_id("minecraft:entity.enderman.death"),
        step: None,
    }
}

// =============================================================================================
// Goals
// =============================================================================================

/// The enderman's own goals.
#[derive(Debug, Clone, PartialEq)]
pub enum EndermanGoal {
    /// `EndermanFreezeWhenLookedAt`.
    Freeze(FreezeWhenLookedAt),
    /// `EndermanLeaveBlockGoal`.
    LeaveBlock,
    /// `EndermanTakeBlockGoal`.
    TakeBlock,
    /// `EndermanLookForPlayerGoal`.
    LookForPlayer(LookForPlayer),
    /// `ResetUniversalAngerTargetGoal` (never runs: no `universal_anger` rule).
    ResetUniversalAnger,
}

impl EndermanGoal {
    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        match self {
            Self::Freeze(_) => JUMP | MOVE,
            Self::LookForPlayer(_) => TARGET,
            Self::LeaveBlock | Self::TakeBlock | Self::ResetUniversalAnger => 0,
        }
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        match self {
            Self::Freeze(_) => "EndermanFreezeWhenLookedAt",
            Self::LeaveBlock => "EndermanLeaveBlockGoal",
            Self::TakeBlock => "EndermanTakeBlockGoal",
            Self::LookForPlayer(_) => "EndermanLookForPlayerGoal",
            Self::ResetUniversalAnger => "ResetUniversalAngerTargetGoal",
        }
    }

    /// `canUse`.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::Freeze(goal) => goal.can_use(cx),
            Self::LeaveBlock => {
                carried(cx.mob).is_some()
                    && cx.mob.rules().mob_griefing
                    && cx.mob.e().next_int(reduced_tick_delay(2000)) == 0
            }
            Self::TakeBlock => {
                carried(cx.mob).is_none()
                    && cx.mob.rules().mob_griefing
                    && cx.mob.e().next_int(reduced_tick_delay(20)) == 0
            }
            Self::LookForPlayer(goal) => goal.can_use(cx),
            Self::ResetUniversalAnger => false,
        }
    }

    /// `canContinueToUse` (`canUse` again where the goal keeps the default).
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::LookForPlayer(goal) => goal.can_continue(cx),
            _ => self.can_use(cx),
        }
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::Freeze(_) => cx.nav.stop(),
            Self::LookForPlayer(goal) => goal.start(cx),
            _ => {}
        }
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        if let Self::LookForPlayer(goal) = self {
            goal.stop(cx);
        }
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::Freeze(goal) => goal.tick(cx),
            Self::LeaveBlock => leave_block_tick(cx),
            Self::TakeBlock => take_block_tick(cx),
            Self::LookForPlayer(goal) => goal.tick(cx),
            Self::ResetUniversalAnger => {}
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

fn carried(cx: &MobCtx<'_>) -> Option<u16> {
    data(cx.mob()).and_then(|data| data.carried)
}

/// `EndermanFreezeWhenLookedAt`: stands still and looks back at a staring target player
/// within 16 blocks.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FreezeWhenLookedAt {
    /// The target read by `canUse`.
    pub target: Option<EntityRef>,
}

impl FreezeWhenLookedAt {
    fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.target = cx.mob.target();
        let Some(EntityRef::Player(player)) = self.target else {
            return false;
        };
        let Some(facts) = cx.mob.living(EntityRef::Player(player)) else {
            return false;
        };
        if facts.pos.distance_squared(cx.mob.base().pos) > 256.0 {
            return false;
        }
        is_being_stared_by(cx.mob, player)
    }

    fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        if let Some(facts) = self.target.and_then(|target| cx.mob.living(target)) {
            cx.look
                .set_look_at_default(facts.pos.x, facts.eye_pos.y, facts.pos.z);
        }
    }
}

/// `EndermanLookForPlayerGoal` (a `NearestAttackableTargetGoal` of players with its own
/// `canUse`).
#[derive(Debug, Clone, PartialEq)]
pub struct LookForPlayer {
    /// The target rules (neither must see nor must reach).
    pub base: TargetBase,
    /// `target`: the player being targeted.
    pub target: Option<EntityRef>,
    /// `pendingTarget`: the player it turns to before targeting.
    pub pending: Option<EntityRef>,
    /// `aggroTime`.
    pub aggro_time: i32,
    /// `teleportTime`.
    pub teleport_time: i32,
}

impl Default for LookForPlayer {
    fn default() -> Self {
        Self {
            base: TargetBase::new(false, false),
            target: None,
            pending: None,
            aggro_time: 0,
            teleport_time: 0,
        }
    }
}

impl LookForPlayer {
    /// `isAngerInducing`: it stares or the enderman is angry at it.
    fn anger_inducing(cx: &mut MobCtx<'_>, facts: &LivingFacts) -> bool {
        let EntityRef::Player(player) = facts.entity else {
            return false;
        };
        is_being_stared_by(cx, player) || is_angry_at(cx, facts)
    }

    /// `canUse`: the nearest player (by feet) passing the combat conditions within the follow
    /// range, the anger test first (no random interval).
    fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let follow = cx.mob.attribute(FOLLOW_RANGE);
        let conditions = TargetingConditions::combat().range(follow);
        let from = cx.mob.base().pos;
        let players = crate::entity::ai::goal::target::players(cx.mob);
        let mut best: Option<(f64, EntityRef)> = None;
        for facts in players {
            if facts.spectator || !facts.alive {
                continue;
            }
            if !Self::anger_inducing(cx.mob, &facts) {
                continue;
            }
            if !conditions.test(cx.mob, Some(&mut *cx.sensing), &facts) {
                continue;
            }
            let dist = facts.pos.distance_squared(from);
            if best.is_none_or(|(nearest, _)| dist < nearest) {
                best = Some((dist, facts.entity));
            }
        }
        self.pending = best.map(|(_, entity)| entity);
        self.pending.is_some()
    }

    fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        self.aggro_time = reduced_tick_delay(5);
        self.teleport_time = 0;
        if let Some(data) = data_mut(cx.mob) {
            data.stared_at = true;
        }
        resync(cx.mob);
    }

    fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        self.pending = None;
        self.base.stop(cx);
        self.target = None;
    }

    fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        if let Some(pending) = self.pending {
            let Some(facts) = cx.mob.living(pending) else {
                return false;
            };
            if !Self::anger_inducing(cx.mob, &facts) {
                return false;
            }
            mob_look_at(cx.mob, pending, 10.0, 10.0);
            return true;
        }
        if let Some(target) = self.target
            && let Some(facts) = cx.mob.living(target)
            && TargetingConditions::combat()
                .ignore_line_of_sight()
                .test(cx.mob, None, &facts)
        {
            return true;
        }
        self.base.can_continue(cx)
    }

    fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        if cx.mob.target().is_none() {
            self.target = None;
        }
        if let Some(pending) = self.pending {
            self.aggro_time -= 1;
            if self.aggro_time <= 0 {
                self.target = Some(pending);
                self.pending = None;
                cx.mob.set_target(self.target, TargetReason::ClosestPlayer);
                self.base.start();
            }
            return;
        }
        let Some(EntityRef::Player(player)) = self.target else {
            return;
        };
        if is_passenger(cx.mob.world.as_dyn(), cx.mob.id) {
            return;
        }
        let Some(facts) = cx.mob.living(EntityRef::Player(player)) else {
            return;
        };
        let dist = facts.pos.distance_squared(cx.mob.base().pos);
        if is_being_stared_by(cx.mob, player) {
            if dist < 16.0 && try_escape(cx.mob, EscapeReason::Stare) {
                teleport(cx.mob, Some(&mut *cx.nav));
            }
            self.teleport_time = 0;
        } else if dist > 256.0 {
            let elapsed = self.teleport_time;
            self.teleport_time += 1;
            if elapsed >= reduced_tick_delay(30)
                && teleport_towards(cx.mob, Some(&mut *cx.nav), &facts)
            {
                self.teleport_time = 0;
            }
        }
    }
}

/// `EndermanTakeBlockGoal.tick` (see the module documentation).
fn take_block_tick(cx: &mut AiCx<'_, '_>) {
    let pos = cx.mob.base().pos;
    let xt = floor(pos.x - 2.0 + cx.mob.e().next_double() * 4.0);
    let yt = floor(pos.y + cx.mob.e().next_double() * 3.0);
    let zt = floor(pos.z - 2.0 + cx.mob.e().next_double() * 4.0);
    let at = BlockPos::new(xt, yt, zt);
    let world = cx.mob.world.as_dyn();
    // Paper: an unloaded block is left alone.
    if !world.is_loaded(at) {
        return;
    }
    let state = world.state(at);
    let feet = cx.mob.base().block_pos();
    let from = Vec3::new(
        f64::from(feet.x) + 0.5,
        f64::from(yt) + 0.5,
        f64::from(feet.z) + 0.5,
    );
    let to = Vec3::new(
        f64::from(xt) + 0.5,
        f64::from(yt) + 0.5,
        f64::from(zt) + 0.5,
    );
    // A miss reports the block holding `to`: reachable.
    let reachable =
        crate::interaction::clip::clip(world, from, to, crate::interaction::clip::ClipFluid::None)
            .is_none_or(|hit| hit.pos == at);
    if !crate::blocks::families::state::in_tag(state, "minecraft:enderman_holdable") || !reachable {
        return;
    }
    let left = crate::fluids::state::fluid_state(state).legacy_block();
    if !change_block(cx.mob, at, left) {
        return;
    }
    cx.mob
        .set_block(at, left, crate::world::flags::UpdateFlags::ALL);
    let carried = plank_data::blocks::block_of_state(state).map_or(state, |b| b.default_state);
    set_carried(cx.mob, Some(carried));
}

/// `EndermanLeaveBlockGoal.tick` (see the module documentation).
fn leave_block_tick(cx: &mut AiCx<'_, '_>) {
    let pos = cx.mob.base().pos;
    let xt = floor(pos.x - 1.0 + cx.mob.e().next_double() * 2.0);
    let yt = floor(pos.y + cx.mob.e().next_double() * 2.0);
    let zt = floor(pos.z - 1.0 + cx.mob.e().next_double() * 2.0);
    let at = BlockPos::new(xt, yt, zt);
    if !cx.mob.world.is_loaded(at) {
        return;
    }
    let target = cx.mob.world.state(at);
    let below = BlockPos::new(at.x, at.y - 1, at.z);
    let below_state = cx.mob.world.state(below);
    let Some(carried) = carried(cx.mob) else {
        return;
    };
    let carried = crate::blocks::families::tier2_tools::update_from_neighbour_shapes(
        cx.mob.world,
        carried,
        at,
    );
    let world = cx.mob.world.as_dyn();
    let fits = crate::blocks::families::state::is_air(target)
        && !crate::blocks::families::state::is_air(below_state)
        && crate::blocks::families::state::name(below_state) != "minecraft:bedrock"
        && crate::blocks::support::is_collision_shape_full_block(below_state)
        && crate::blocks::families::can_survive(world, carried, at)
        && no_entity_in_block(cx.mob, at);
    if !fits || !change_block(cx.mob, at, carried) {
        return;
    }
    cx.mob
        .set_block(at, carried, crate::world::flags::UpdateFlags::ALL);
    set_carried(cx.mob, None);
}

/// `level.getEntities(enderman, unit box at pos).isEmpty()`: no other entity (players
/// included) in the block.
fn no_entity_in_block(cx: &MobCtx<'_>, pos: BlockPos) -> bool {
    let (x, y, z) = (f64::from(pos.x), f64::from(pos.y), f64::from(pos.z));
    let aabb = [x, y, z, x + 1.0, y + 1.0, z + 1.0];
    let me = cx.id;
    cx.world
        .context_ref()
        .entities
        .query(&aabb, |_| true)
        .into_iter()
        .all(|entry| matches!(entry, crate::entity::index::IndexEntry::Entity(id) if id == me))
}

/// Paper's `EntityChangeBlockEvent` (`entity.change_block`): whether the change goes ahead.
fn change_block(cx: &mut MobCtx<'_>, pos: BlockPos, to: u16) -> bool {
    let hooks = cx.hooks();
    let scope = cx.world.context_ref().hook_scope();
    // The enderman's goals already require `mob_griefing`: the event starts allowed.
    let event = EntityChangeBlock {
        entity: cx.id,
        pos,
        to,
        cancelled: false,
    };
    match hooks.ask(|hooks| hooks.entity_change_block(scope, &event)) {
        Decision::Allow => true,
        Decision::Cancel => false,
        Decision::Modify(allowed) => allowed,
    }
}

/// Whether the stored entity `id` rides another (`isPassenger`).
fn is_passenger(world: &dyn BlockWorld, id: i32) -> bool {
    world
        .context_ref()
        .entities
        .get(id)
        .and_then(crate::entity::mount::vehicle)
        .is_some()
}

#[allow(clippy::cast_possible_truncation, reason = "Mth.floor of a coordinate")]
fn floor(value: f64) -> i32 {
    value.floor() as i32
}

/// The head slot of `mob` (the disguise check of other code paths).
pub fn head(mob: &Mob) -> ItemId {
    mob.item_id(EquipmentSlot::Head)
}

#[cfg(test)]
mod tests;
