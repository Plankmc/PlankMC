//! `minecraft:shulker` (M11c1 GS): an `AbstractGolem` and `Enemy` attached to a block face.
//!
//! **Record**: `AttachFace` (a byte, the legacy 3D direction id; down by default), `Peek` (a
//! byte, 0 to 100) and `Color` (a byte; 16 is none), each mirrored in its synched value. The
//! eased peek (`currentPeekAmount`) is not saved.
//!
//! **Goals** ([`register_goals`], insertion order): look at players within 8 horizontally (1),
//! the attack (4), the peek (7), random look around (8); targets: hurt by (not by other
//! shulkers, alerting others) 1, the nearest player when not peaceful (2), the nearest enemy
//! when the shulker is in a team (3; no teams are modelled, so it never runs).
//!
//! * The **peek** goal: with no target, `E.nextInt(reducedTickDelay(40)) == 0` and the shulker
//!   able to stay where it is, it opens to 30 for `reducedTickDelay(20 × (1 + E.nextInt(3)))`
//!   ticks, then closes unless it has a target.
//! * The **attack** goal (not in peaceful): opens to 100 with 20 ticks to the first shot; each
//!   tick it looks at its target (180°), and within 20 blocks shoots a bullet every
//!   `20 + E.nextInt(10) × 10` ticks (sound `shulker.shoot`, volume 2), farther away it loses
//!   the target; it closes when it stops.
//!
//! **Peek** ([`set_raw_peek`]): a change replaces the `covered` armor modifier (+20 while
//! closed) and plays the open or close sound; the eased peek moves by 0.05 a tick toward the
//! raw value. On the floor the box grows to `1 + 0.5 − sin((0.5 + peek) × π) × 0.5` blocks.
//!
//! **Movement**: none of its own (no travel, the motion is always zero, the position snaps to
//! the block centre); its look control turns the head in the frame of the attached face with
//! no pitch and no clamp to the body, and its body never turns. Each tick it checks that it can
//! still stay on its face (the block free, the face's neighbour full on that face, room to
//! open fully): else it takes the first face it can stay on, or teleports.
//!
//! **Teleport** ([`teleport_somewhere`]): up to 5 tries at a random offset within 8 per axis
//! (`E.nextInt(17) − 8`, x, y, z) above the bottom of the world, an air block inside the
//! border with no collision, with a face to stay on whose block is not in
//! `#shulker_does_not_teleport_to`; Paper's `entity.teleport` hook may cancel or move it. Then
//! the face, the teleport sound, the position, level event 2016 with the packed offset, a
//! closed peek (no armor change) and no target.
//!
//! **Hurts**: closed, it refuses arrows (they bounce off). After a hurt that went through it
//! teleports with 1 chance in 4 below half health; else a shulker bullet's hit on an open
//! shulker teleports it and may duplicate it: with `n` live shulkers within 8 of the old box,
//! `L.nextFloat() < (n − 1) / 5` stops it; otherwise a new shulker of its colour appears at the
//! old position (reason `BREEDING`; Paper's `ShulkerDuplicateEvent` has no hook).
//!
//! Not modelled (known differences): its box on a wall or the ceiling stays a cube, a
//! shulker box lid does not teleport it. Its peek pushes the entities
//! it opens into: stored ones moved here, players through the application's move event.

use plank_data::shapes::Aabb;
use plank_items::{ItemId, ItemStack};
use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};

use super::super::sounds::{MobSoundSet, sound_id};
use super::super::spawn::{Finalize, SpawnGroupData};
use super::super::species::Species;
use super::super::{Mob, MobCtx};
use crate::attribute::{AttributeModifier, Operation};
use crate::blocks::families::state::{in_static_tag, is_air};
use crate::entity::ai::brain::Brain;
use crate::entity::ai::control::{JumpControl, LookControl, MoveControl, rotate_towards};
use crate::entity::ai::goal::look::{LookAtPlayerGoal, RandomLookAroundGoal};
use crate::entity::ai::goal::target::{
    EntityClass, HurtByTargetGoal, NearestAttackableTargetGoal, TargetBase, TargetSelector,
};
use crate::entity::ai::goal::{Flags, GoalKind, LOOK, MOVE, TARGET, reduced_tick_delay};
use crate::entity::ai::{AiCx, LivingFacts, MobAi};
use crate::entity::data::{DataValue, SynchedData, index};
use crate::entity::lightning::ThunderOutcome;
use crate::entity::physics::collide::no_collision;
use crate::entity::physics::movement::Landing;
use crate::entity::physics::shapes::CollisionContext;
use crate::entity::projectile::shulker_bullet;
use crate::entity::{EntityKind, EntityRef};
use crate::hooks::{Decision, EntityTeleport, SpawnReason, TargetReason};
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::InteractionResult;
use crate::living::damage::{DamageSource, HurtOutcome};
use crate::loot::random::RandomSource;
use crate::util::java_random::JavaRandom;
use crate::world::events::WorldEvent;
use crate::world::game_event::{GameEvent, GameEventContext, block_center};
use crate::world::{BlockWorld, Direction, relative};

/// `Shulker`'s fields.
#[derive(Debug, Clone, PartialEq)]
pub struct ShulkerData {
    /// `DATA_ATTACH_FACE_ID` (`AttachFace`).
    pub attach_face: Direction,
    /// `DATA_PEEK_ID` (`Peek`): the raw peek, 0 to 100.
    pub peek: i8,
    /// `DATA_COLOR_ID` (`Color`): a dye id, 16 for none.
    pub color: i8,
    /// `currentPeekAmount`.
    pub current_peek: f32,
    /// `currentPeekAmountO`.
    pub current_peek_old: f32,
}

impl Default for ShulkerData {
    fn default() -> Self {
        Self {
            attach_face: Direction::Down,
            peek: 0,
            color: NO_COLOR,
            current_peek: 0.0,
            current_peek_old: 0.0,
        }
    }
}

impl ShulkerData {
    /// `readAdditionalSaveData`'s species part: `AttachFace`, `Peek`, `Color`.
    pub fn load(&mut self, nbt: &Compound) {
        self.attach_face = nbt.byte("AttachFace").map_or(Direction::Down, face_of);
        self.peek = nbt.byte("Peek").unwrap_or(0);
        self.color = nbt.byte("Color").unwrap_or(NO_COLOR);
    }

    /// `addAdditionalSaveData`'s species part: `AttachFace`, `Peek`, `Color` (bytes).
    pub fn save(&self, out: &mut Compound) {
        #[allow(clippy::cast_possible_truncation, reason = "a direction id, 0 to 5")]
        out.insert("AttachFace", Tag::Byte(self.attach_face.ordinal() as i8));
        out.insert("Peek", Tag::Byte(self.peek));
        out.insert("Color", Tag::Byte(self.color));
    }

    /// `isClosed()`: the raw peek is 0.
    pub const fn is_closed(&self) -> bool {
        self.peek == 0
    }

    /// `getColor()`: the dye id, `None` for 16 or an id above 15.
    pub fn dye(&self) -> Option<i8> {
        (0..=15).contains(&self.color).then_some(self.color)
    }
}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &["AttachFace", "Peek", "Color"];

/// `NO_COLOR`.
pub const NO_COLOR: i8 = 16;
/// `COVERED_ARMOR_MODIFIER_ID`.
pub const COVERED_ARMOR_MODIFIER: &str = "minecraft:covered";
/// The armor a closed shell adds.
pub const COVERED_ARMOR: f64 = 20.0;
/// `PEEK_PER_TICK`.
const PEEK_PER_TICK: f32 = 0.05;
/// `MAX_TELEPORT_DISTANCE`.
pub const MAX_TELEPORT_DISTANCE: i32 = 8;
/// The level event of a shulker's teleport (`levelEvent(2016, oldPos, packedDiff)`).
pub const TELEPORT_LEVEL_EVENT: i32 = 2016;
/// The range at which the attack goal shoots (squared).
const SHOOT_RANGE_SQR: f64 = 400.0;

/// The face of a legacy 3D id (`Direction.from3DDataValue`: `abs(id % 6)`).
pub fn face_of(id: i8) -> Direction {
    Direction::ALL[usize::from((id % 6).unsigned_abs())]
}

/// The shulker fields of `species`, if it is a shulker.
pub fn data(species: &Species) -> Option<&ShulkerData> {
    match species {
        Species::Shulker(data) => Some(data),
        _ => None,
    }
}

fn data_mut(species: &mut Species) -> Option<&mut ShulkerData> {
    match species {
        Species::Shulker(data) => Some(data),
        _ => None,
    }
}

/// Whether `species` is a shulker.
pub const fn is_shulker(species: &Species) -> bool {
    matches!(species, Species::Shulker(_))
}

/// Whether the mob is a closed shulker (its ambient sound is muted).
pub fn is_closed(mob: &Mob) -> bool {
    data(&mob.species).is_some_and(ShulkerData::is_closed)
}

/// The shulker's fields during its tick (a default when it is not one).
fn shulker(cx: &MobCtx<'_>) -> ShulkerData {
    data(&cx.mob().species).cloned().unwrap_or_default()
}

// =============================================================================================
// Synched data
// =============================================================================================

/// The synched values the record decides: the face, the peek and the colour (a default value
/// is left unset).
pub fn sync_data(type_id: i32, data: &ShulkerData, synched: &mut SynchedData) {
    if let Some(slot) = index(type_id, "DATA_ATTACH_FACE_ID") {
        if data.attach_face == Direction::Down {
            synched.reset(slot);
        } else {
            synched.set(slot, face_value(data.attach_face));
        }
    }
    if let Some(slot) = index(type_id, "DATA_PEEK_ID") {
        if data.peek == 0 {
            synched.reset(slot);
        } else {
            synched.set(slot, DataValue::Byte(data.peek.cast_unsigned()));
        }
    }
    if let Some(slot) = index(type_id, "DATA_COLOR_ID") {
        if data.color == NO_COLOR {
            synched.reset(slot);
        } else {
            synched.set(slot, DataValue::Byte(data.color.cast_unsigned()));
        }
    }
}

/// The wire value of a direction (`DIRECTION`: its 3D id as a var int).
fn face_value(face: Direction) -> DataValue {
    #[allow(clippy::cast_possible_truncation, reason = "a direction id, 0 to 5")]
    DataValue::Encoded(vec![face.ordinal() as u8])
}

/// Writes synched value `name` of the mob at once.
fn set_synched(cx: &mut MobCtx<'_>, name: &str, value: DataValue) {
    let type_id = cx.base().type_id;
    if let Some(slot) = index(type_id, name) {
        cx.base_mut().data.set_typed(type_id, slot, value);
    }
}

/// `setAttachFace(face)`.
fn set_attach_face(cx: &mut MobCtx<'_>, face: Direction) {
    if let Some(data) = data_mut(&mut cx.mob_mut().species) {
        data.attach_face = face;
    }
    set_synched(cx, "DATA_ATTACH_FACE_ID", face_value(face));
}

/// `entityData.set(DATA_PEEK_ID, amount)` without the armor and sounds.
fn set_peek_data(cx: &mut MobCtx<'_>, amount: i8) {
    if let Some(data) = data_mut(&mut cx.mob_mut().species) {
        data.peek = amount;
    }
    set_synched(cx, "DATA_PEEK_ID", DataValue::Byte(amount.cast_unsigned()));
}

/// `setRawPeekAmount(amount)`: the `covered` armor modifier replaced (added at 0), the close
/// or open sound, the container game event, then the raw peek.
pub fn set_raw_peek(cx: &mut MobCtx<'_>, amount: i8) {
    let armor = crate::attribute::definitions::names::ARMOR;
    let attributes = &mut cx.mob_mut().living.attributes;
    attributes.remove_modifier(armor, COVERED_ARMOR_MODIFIER);
    let (sound, event) = if amount == 0 {
        attributes.add_modifier(
            armor,
            AttributeModifier::new(COVERED_ARMOR_MODIFIER, COVERED_ARMOR, Operation::AddValue),
            true,
        );
        ("minecraft:entity.shulker.close", GameEvent::CONTAINER_CLOSE)
    } else {
        ("minecraft:entity.shulker.open", GameEvent::CONTAINER_OPEN)
    };
    if let Some(sound) = sound_id(sound) {
        cx.sound(sound, 1.0, 1.0);
    }
    cx.game_event(event);
    set_peek_data(cx, amount);
}

// =============================================================================================
// Goals
// =============================================================================================

/// `Shulker.registerGoals` (see the module documentation).
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    let goals = &mut ai.goals;
    goals.add(
        1,
        GoalKind::LookAtPlayer(LookAtPlayerGoal::with(EntityClass::Player, 8.0, 0.02, true)),
    );
    goals.add(
        4,
        GoalKind::Shulker(ShulkerGoal::Attack(ShulkerAttack::NEW)),
    );
    goals.add(7, GoalKind::Shulker(ShulkerGoal::Peek(ShulkerPeek::NEW)));
    goals.add(
        8,
        GoalKind::RandomLookAround(RandomLookAroundGoal::default()),
    );
    let targets = &mut ai.targets;
    targets.add(
        1,
        GoalKind::HurtByTarget(
            HurtByTargetGoal::new(vec![EntityClass::Exact(type_id)]).alert_others(Vec::new()),
        ),
    );
    targets.add(
        2,
        GoalKind::Shulker(ShulkerGoal::NearestAttack(PLAYER_TARGET)),
    );
    targets.add(3, GoalKind::Shulker(ShulkerGoal::DefenseAttack));
}

/// `new NearestAttackableTargetGoal(shulker, Player.class, true)`.
const PLAYER_TARGET: NearestAttackableTargetGoal = NearestAttackableTargetGoal {
    base: TargetBase::new(true, false),
    class: EntityClass::Player,
    random_interval: 5,
    selector: TargetSelector::None,
    target: None,
    dark_only: false,
};

/// The constructor's species draws from `E` after the goals (none).
pub fn constructor_draws(ai: &mut MobAi, e: &mut JavaRandom) {
    let _ = (ai, e);
}

/// The shulker's own goals.
#[derive(Debug, Clone, PartialEq)]
pub enum ShulkerGoal {
    /// `ShulkerAttackGoal`.
    Attack(ShulkerAttack),
    /// `ShulkerPeekGoal`.
    Peek(ShulkerPeek),
    /// `ShulkerNearestAttackGoal`: the nearest player, not in peaceful (players are found by
    /// distance, so its search box never matters).
    NearestAttack(NearestAttackableTargetGoal),
    /// `ShulkerDefenseAttackGoal`: needs a team (none are modelled), so it never starts.
    DefenseAttack,
}

impl ShulkerGoal {
    /// Every goal of the enum, in declaration order.
    pub const ALL: &'static [Self] = &[
        Self::Attack(ShulkerAttack::NEW),
        Self::Peek(ShulkerPeek::NEW),
        Self::NearestAttack(PLAYER_TARGET),
        Self::DefenseAttack,
    ];

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        match self {
            Self::Attack(_) => MOVE | LOOK,
            Self::Peek(_) => 0,
            Self::NearestAttack(_) | Self::DefenseAttack => TARGET,
        }
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        match self {
            Self::Attack(_) => "ShulkerAttackGoal",
            Self::Peek(_) => "ShulkerPeekGoal",
            Self::NearestAttack(_) => "ShulkerNearestAttackGoal",
            Self::DefenseAttack => "ShulkerDefenseAttackGoal",
        }
    }

    /// `canUse`.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        if !is_shulker(&cx.mob.mob().species) {
            return false;
        }
        match self {
            Self::Attack(_) => ShulkerAttack::can_use(cx),
            Self::Peek(_) => ShulkerPeek::can_use(cx),
            Self::NearestAttack(goal) => cx.mob.environment().difficulty != 0 && goal.can_use(cx),
            Self::DefenseAttack => false,
        }
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::Attack(_) => ShulkerAttack::can_use(cx),
            Self::Peek(goal) => cx.mob.target().is_none() && goal.peek_time > 0,
            Self::NearestAttack(goal) => goal.can_continue(cx),
            Self::DefenseAttack => false,
        }
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::Attack(goal) => {
                goal.attack_time = 20;
                set_raw_peek(cx.mob, 100);
            }
            Self::Peek(goal) => {
                let time = 20 * (1 + cx.mob.e().next_int(3));
                goal.peek_time = reduced_tick_delay(time);
                set_raw_peek(cx.mob, 30);
            }
            Self::NearestAttack(goal) => goal.start(cx),
            Self::DefenseAttack => {}
        }
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::Attack(_) => set_raw_peek(cx.mob, 0),
            Self::Peek(_) => {
                if cx.mob.mob().mob.target.is_none() {
                    set_raw_peek(cx.mob, 0);
                }
            }
            Self::NearestAttack(goal) => goal.stop(cx),
            Self::DefenseAttack => {}
        }
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::Attack(goal) => goal.tick(cx),
            Self::Peek(goal) => goal.peek_time -= 1,
            Self::NearestAttack(_) | Self::DefenseAttack => {}
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        matches!(self, Self::Attack(_))
    }
}

/// `ShulkerAttackGoal`'s fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShulkerAttack {
    /// `attackTime`.
    pub attack_time: i32,
}

impl ShulkerAttack {
    /// A fresh goal.
    pub const NEW: Self = Self { attack_time: 0 };

    /// `canUse`: a live target, not in peaceful.
    fn can_use(cx: &mut AiCx<'_, '_>) -> bool {
        let live = cx
            .mob
            .target()
            .and_then(|target| cx.mob.living(target))
            .is_some_and(|facts| facts.alive);
        live && cx.mob.environment().difficulty != 0
    }

    /// `tick` (see the module documentation).
    fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        // Peaceful difficulty stops the goal before the cooldown moves at all.
        if cx.mob.environment().difficulty == 0 {
            return;
        }
        self.attack_time -= 1;
        let Some(target) = cx.mob.target() else {
            return;
        };
        cx.look.set_look_at_entity(cx.mob, target, 180.0, 180.0);
        let Some(facts) = cx.mob.living(target) else {
            return;
        };
        // The distance is judged from the component offsets, x then y then z.
        if squared_gap(cx.mob.base().pos, facts.pos) >= SHOOT_RANGE_SQR {
            cx.mob.set_target(None, TargetReason::Unknown);
            return;
        }
        if self.attack_time > 0 {
            return;
        }
        self.attack_time = 20 + cx.mob.e().next_int(10) * 20 / 2;
        let axis = shulker_bullet::axis_of(shulker(cx.mob).attach_face);
        shulker_bullet::shoot(cx.mob, target, axis);
        play_shoot_sound(cx.mob);
    }
}

/// The squared gap between `from` and `to`, summed from the x, y and z offsets in
/// that order.
fn squared_gap(from: Vec3, to: Vec3) -> f64 {
    let (dx, dy, dz) = (to.x - from.x, to.y - from.y, to.z - from.z);
    dx * dx + dy * dy + dz * dz
}

/// The shot sound, its pitch drawn from two floats in order: the first minus the
/// second, scaled, then offset.
fn play_shoot_sound(cx: &mut MobCtx<'_>) {
    let pitch = (cx.e().next_float() - cx.e().next_float()) * 0.2 + 1.0;
    if let Some(sound) = sound_id("minecraft:entity.shulker.shoot") {
        cx.sound(sound, 2.0, pitch);
    }
}

/// `ShulkerPeekGoal`'s fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShulkerPeek {
    /// `peekTime`.
    pub peek_time: i32,
}

impl ShulkerPeek {
    /// A fresh goal.
    pub const NEW: Self = Self { peek_time: 0 };

    /// `canUse`: no target, `E.nextInt(reducedTickDelay(40)) == 0`, able to stay.
    fn can_use(cx: &mut AiCx<'_, '_>) -> bool {
        if cx.mob.mob().mob.target.is_some() {
            return false;
        }
        if cx.mob.e().next_int(reduced_tick_delay(40)) != 0 {
            return false;
        }
        let block = cx.mob.base().block_pos();
        let face = shulker(cx.mob).attach_face;
        can_stay_at(cx.mob, block, face)
    }
}

// =============================================================================================
// Attachment and teleports
// =============================================================================================

/// The unit step of a face.
fn step_of(face: Direction) -> (f64, f64, f64) {
    let step = relative(BlockPos::new(0, 0, 0), face);
    (f64::from(step.x), f64::from(step.y), f64::from(step.z))
}

/// `Shulker.getProgressAabb(1, direction, progress, position)`: the unit box at `position`'s
/// bottom centre, stretched `progress` blocks toward `direction`.
pub fn progress_aabb(direction: Direction, progress: f64, position: Vec3) -> Aabb {
    let (sx, sy, sz) = step_of(direction);
    let mut aabb = [-0.5, 0.0, -0.5, 0.5, 1.0, 0.5];
    let max = progress.max(-1.0);
    for (axis, step) in [sx, sy, sz].into_iter().enumerate() {
        let grow = step * max;
        if grow < 0.0 {
            aabb[axis] += grow;
        } else {
            aabb[axis + 3] += grow;
        }
    }
    [
        aabb[0] + position.x,
        aabb[1] + position.y,
        aabb[2] + position.z,
        aabb[3] + position.x,
        aabb[4] + position.y,
        aabb[5] + position.z,
    ]
}

/// `getPhysicalPeek(amount)`.
pub fn physical_peek(amount: f32) -> f32 {
    0.5 - ((0.5 + amount) * std::f32::consts::PI).sin() * 0.5
}

/// `canStayAt(pos, face)`: the block free (air, or the moving piston at the shulker's own
/// block), the neighbour on `face` loaded with a full face toward the shulker, and room for
/// the fully open shell (block collisions only: decision L3).
pub fn can_stay_at(cx: &MobCtx<'_>, pos: BlockPos, face: Direction) -> bool {
    let world = cx.world.as_dyn();
    let state = world.state(pos);
    if !is_air(state) {
        let piston = plank_data::blocks::block_of_state(state)
            .is_some_and(|block| block.name == "minecraft:moving_piston");
        if !(piston && pos == cx.base().block_pos()) {
            return false;
        }
    }
    let opposite = face.opposite();
    let neighbour = relative(pos, face);
    if !world.is_loaded(neighbour)
        || !crate::blocks::support::is_face_full(
            crate::blocks::support::collision_shape(world.state(neighbour)),
            opposite,
        )
    {
        return false;
    }
    let bottom = Vec3::new(
        f64::from(pos.x) + 0.5,
        f64::from(pos.y),
        f64::from(pos.z) + 0.5,
    );
    let open = deflate(&progress_aabb(opposite, 1.0, bottom), 1.0e-6);
    no_collision(world, &open, &CollisionContext::empty())
}

fn deflate(aabb: &Aabb, by: f64) -> Aabb {
    [
        aabb[0] + by,
        aabb[1] + by,
        aabb[2] + by,
        aabb[3] - by,
        aabb[4] - by,
        aabb[5] - by,
    ]
}

/// `findAttachableSurface(pos)`: the first face (vanilla's order) the shulker can stay on.
pub fn find_attachable_surface(cx: &MobCtx<'_>, pos: BlockPos) -> Option<Direction> {
    Direction::ALL
        .into_iter()
        .find(|&face| can_stay_at(cx, pos, face))
}

/// `teleportSomewhere()` (see the module documentation): whether the shulker moved.
pub fn teleport_somewhere(cx: &mut MobCtx<'_>) -> bool {
    if cx.mob().mob.no_ai || !cx.is_alive() || cx.mob().living.is_dead_or_dying() {
        return false;
    }
    let old = cx.base().block_pos();
    for _ in 0..5 {
        let dx = cx.e().next_int(17) - MAX_TELEPORT_DISTANCE;
        let dy = cx.e().next_int(17) - MAX_TELEPORT_DISTANCE;
        let dz = cx.e().next_int(17) - MAX_TELEPORT_DISTANCE;
        let target = BlockPos::new(old.x + dx, old.y + dy, old.z + dz);
        if target.y <= cx.world.min_y()
            || !is_air(cx.world.state(target))
            || !crate::fire::portal::forcer::within_border(
                &cx.world.world_border(),
                f64::from(target.x),
                f64::from(target.z),
            )
        {
            continue;
        }
        let cell = [
            f64::from(target.x),
            f64::from(target.y),
            f64::from(target.z),
            f64::from(target.x) + 1.0,
            f64::from(target.y) + 1.0,
            f64::from(target.z) + 1.0,
        ];
        if !no_collision(
            cx.world.as_dyn(),
            &deflate(&cell, 1.0e-6),
            &CollisionContext::empty(),
        ) {
            continue;
        }
        let Some(face) = find_attachable_surface(cx, target) else {
            continue;
        };
        if in_static_tag(
            cx.world.state(relative(target, face)),
            "minecraft:shulker_does_not_teleport_to",
        ) {
            continue;
        }
        let corner = Vec3::new(
            f64::from(target.x),
            f64::from(target.y),
            f64::from(target.z),
        );
        let event = EntityTeleport {
            entity: cx.id,
            from: cx.base().pos,
            to: corner,
        };
        let hooks = cx.hooks();
        let scope = cx.world.context_ref().hook_scope();
        let target = match hooks.ask(|hooks| hooks.entity_teleport(scope, &event)) {
            Decision::Cancel => return false,
            Decision::Modify(to) => crate::entity::ai::goal::target::block_of(to),
            Decision::Allow => target,
        };
        set_attach_face(cx, face);
        if let Some(sound) = sound_id("minecraft:entity.shulker.teleport") {
            cx.sound(sound, 1.0, 1.0);
        }
        let id = cx.id;
        cx.base_mut().pos = Vec3::new(
            f64::from(target.x) + 0.5,
            f64::from(target.y),
            f64::from(target.z) + 0.5,
        );
        cx.world.context().entities.moved(id);
        // The vibration comes from the block that was left.
        let context = GameEventContext::of(EntityRef::Stored(id));
        cx.world
            .post_game_event(GameEvent::TELEPORT, block_center(old), &context);
        let new = cx.base().block_pos();
        let pack = |d: i32| (d + MAX_TELEPORT_DISTANCE) & 0xFF;
        let data = pack(new.x - old.x) << 16 | pack(new.y - old.y) << 8 | pack(new.z - old.z);
        cx.world.context().events.push(WorldEvent::LevelEvent {
            event: TELEPORT_LEVEL_EVENT,
            pos: old,
            data,
            global: false,
            except: None,
        });
        set_peek_data(cx, 0);
        cx.base_mut().needs_sync = true;
        cx.set_target(None, TargetReason::Unknown);
        return true;
    }
    false
}

/// `findNewAttachment()`: the first face it can stay on at its block, else a teleport.
fn find_new_attachment(cx: &mut MobCtx<'_>) {
    let block = cx.base().block_pos();
    match find_attachable_surface(cx, block) {
        Some(face) => set_attach_face(cx, face),
        None => {
            teleport_somewhere(cx);
        }
    }
}

// =============================================================================================
// Spawning
// =============================================================================================

/// `Shulker.finalizeSpawn`: the yaw to 0 (the spawn applies it, [`reset_rotation`]) and the
/// generic part.
pub(crate) fn finalize(
    fin: &mut Finalize<'_, '_>,
    group: &mut SpawnGroupData,
    pos: Vec3,
    yaw: f32,
) {
    let _ = (pos, yaw);
    fin.generic(group);
}

/// `setYRot(0)`, `yHeadRot = getYRot()`, `setOldPosAndRot()` of a finalized shulker.
pub fn reset_rotation(entity: &mut crate::entity::Entity) {
    let EntityKind::Mob(mob) = &mut entity.kind else {
        return;
    };
    if !is_shulker(&mob.species) {
        return;
    }
    mob.mob.body.head_yaw = 0.0;
    entity.base.yaw = 0.0;
    entity.base.old_yaw = 0.0;
    entity.base.old_pitch = entity.base.pitch;
    entity.base.old_pos = entity.base.pos;
}

/// The shulker's spawn rule (`Mob.checkMobSpawnRules`): a spawner, or a valid spawn floor
/// below for a fire-immune type (magma blocks too).
pub fn check_spawn_rules(
    world: &dyn BlockWorld,
    type_id: i32,
    reason: SpawnReason,
    pos: BlockPos,
    l: &mut dyn crate::loot::random::RandomSource,
) -> bool {
    let _ = (type_id, l);
    if matches!(reason, SpawnReason::Spawner | SpawnReason::TrialSpawner) {
        return true;
    }
    let below = world.state(BlockPos::new(pos.x, pos.y - 1, pos.z));
    plank_data::blocks::block_of_state(below).is_some_and(|b| b.name == "minecraft:magma_block")
        || super::zombie::valid_spawn_floor(below, type_id)
}

// =============================================================================================
// Tick
// =============================================================================================

/// `customServerAiStep`.
pub fn custom_server_ai_step(cx: &mut AiCx<'_, '_>, brain: Option<&mut Brain>) {
    let _ = (cx, brain);
}

/// The species part of `aiStep` before `LivingEntity.aiStep`: no motion.
pub fn pre_ai_step(cx: &mut MobCtx<'_>) {
    if cx.entity().is_some() {
        cx.base_mut().motion = Vec3::ZERO;
    }
}

/// The species part of `aiStep`.
pub fn ai_step(cx: &mut MobCtx<'_>) {
    let _ = cx;
}

/// `Shulker.tick` before the living tick: no motion, and `setPos`'s snap to the block centre
/// (a block change closes the raw peek).
pub fn pre_tick(cx: &mut MobCtx<'_>) -> bool {
    let id = cx.id;
    let base = cx.base_mut();
    base.motion = Vec3::ZERO;
    if base.vehicle.is_some() {
        return false;
    }
    let pos = base.pos;
    let snapped = Vec3::new(
        pos.x.floor() + 0.5,
        (pos.y + 0.5).floor(),
        pos.z.floor() + 0.5,
    );
    if snapped == pos {
        return false;
    }
    let old = base.block_pos();
    base.pos = snapped;
    let moved = base.block_pos() != old && base.tick_count != 0;
    cx.world.context().entities.moved(id);
    if moved {
        set_peek_data(cx, 0);
        cx.base_mut().needs_sync = true;
    }
    false
}

/// `Shulker.tick` after the living tick: the attachment check, then the eased peek.
pub fn post_tick(cx: &mut MobCtx<'_>) {
    if cx.entity().is_none() || !is_shulker(&cx.mob().species) {
        return;
    }
    let block = cx.base().block_pos();
    let face = shulker(cx).attach_face;
    if cx.base().vehicle.is_none() && !can_stay_at(cx, block, face) {
        find_new_attachment(cx);
    }
    if cx.entity().is_none() {
        return;
    }
    if update_peek_amount(cx) {
        on_peek_amount_change(cx);
    }
    // 26.4: a shulker attached to the bottom face cracks the brittle ice below it (its
    // position is snapped, so the ordinary step-on pass never sees it). The face and the
    // position are read after the attachment search, which may have changed either.
    let face = shulker(cx).attach_face;
    let block = cx.base().block_pos();
    if face == Direction::Down {
        let below = relative(block, Direction::Down);
        let state = cx.world.state(below);
        if crate::blocks::families::state::name(state) == "minecraft:brittle_ice" {
            let behaviour = cx.world.behaviour();
            behaviour.step_on(cx.world, state, below, EntityRef::Stored(cx.id));
        }
    }
}

/// `updatePeekAmount()`: whether the eased peek moved.
fn update_peek_amount(cx: &mut MobCtx<'_>) -> bool {
    let Some(shell) = data_mut(&mut cx.mob_mut().species) else {
        return false;
    };
    // The previous value is kept even when the shell rests.
    shell.current_peek_old = shell.current_peek;
    let goal = f32::from(shell.peek) * 0.01;
    #[allow(clippy::float_cmp, reason = "vanilla's exact compare")]
    let resting = shell.current_peek == goal;
    if !resting {
        shell.current_peek = peek_after_one_tick(shell.current_peek, goal);
    }
    !resting
}

/// The shell opening one tick after `peek` on its way to `goal`, without overshooting it.
fn peek_after_one_tick(peek: f32, goal: f32) -> f32 {
    if peek > goal {
        (peek - PEEK_PER_TICK).clamp(goal, 1.0)
    } else {
        (peek + PEEK_PER_TICK).clamp(0.0, goal)
    }
}

/// `onPeekAmountChange()`: the box on the floor follows the physical peek, and the shell's
/// growth pushes the entities it opens into along its facing (`MoverType.SHULKER`).
fn on_peek_amount_change(cx: &mut MobCtx<'_>) {
    let (face, old, new) = {
        let data = shulker(cx);
        (data.attach_face, data.current_peek_old, data.current_peek)
    };
    let id = cx.id;
    let pos = cx.base().pos;
    let scale = super::super::scale_of(cx.mob());
    let height = box_height(&cx.mob().species, scale).unwrap_or(scale);
    cx.base_mut().height = height;
    cx.world.context().entities.moved(id);
    let direction = face.opposite();
    let old = physical_peek(old);
    let new = physical_peek(new);
    let push = (new - old) * scale;
    if push <= 0.0 {
        return;
    }
    let area = progress_delta_aabb(scale, direction, old, new, pos);
    // `EntitySelector.NO_SPECTATORS.and(e -> !e.isPassengerOfSameVehicle(this))`: the stored
    // entities and the players, whose move the application performs.
    let targets: Vec<PeekTarget> = {
        let world = cx.world.as_dyn();
        let players = &*cx.players;
        let mut targets = Vec::new();
        world
            .context_ref()
            .entities
            .query_each(&area, |entry, entity| match entry {
                crate::entity::index::IndexEntry::Entity(target) => {
                    let Some(entity) = entity else {
                        return;
                    };
                    if matches!(&entity.kind, EntityKind::Mob(mob)
                        if matches!(mob.species, Species::Shulker(_)))
                    {
                        return;
                    }
                    targets.push(PeekTarget::Stored(target));
                }
                crate::entity::index::IndexEntry::Player(player) => {
                    if players.living(player).is_some_and(|p| !p.spectator) {
                        targets.push(PeekTarget::Player(player));
                    }
                }
            });
        let own_root = crate::entity::mount::root_vehicle(world, players, id);
        targets.retain(|target| {
            crate::entity::mount::root_vehicle(world, players, target.id()) != own_root
        });
        targets
    };
    let [sx, sy, sz] = crate::blocks::families::state::step(direction);
    #[allow(clippy::cast_precision_loss, reason = "a small step count")]
    let delta = Vec3::new(
        f64::from(push * sx as f32),
        f64::from(push * sy as f32),
        f64::from(push * sz as f32),
    );
    for target in targets {
        match target {
            PeekTarget::Stored(target) => {
                crate::entity::physics::movement::move_entity(
                    cx.world,
                    target,
                    crate::entity::physics::movement::MoverType::Shulker,
                    delta,
                );
            }
            PeekTarget::Player(target) => {
                cx.world.context().events.entities.push(
                    crate::entity::events::EntityEvent::PlayerMove {
                        target,
                        mover: crate::entity::physics::movement::MoverType::Shulker,
                        delta,
                    },
                );
            }
        }
    }
}

/// One entity the opening shell pushes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PeekTarget {
    /// A stored record, moved here.
    Stored(i32),
    /// A player, moved by the application through the event.
    Player(i32),
}

impl PeekTarget {
    /// The entity id.
    const fn id(self) -> i32 {
        match self {
            Self::Stored(id) | Self::Player(id) => id,
        }
    }
}

/// `getProgressDeltaAabb(size, direction, from, to, position)`: the box the opening shell
/// sweeps, from the bottom centre box expanded towards the larger progress and contracted
/// back by the smaller one.
pub fn progress_delta_aabb(
    size: f32,
    direction: Direction,
    from: f32,
    to: f32,
    position: Vec3,
) -> Aabb {
    let size = f64::from(size);
    let [sx, sy, sz] = crate::blocks::families::state::step(direction);
    let [sx, sy, sz] = [f64::from(sx), f64::from(sy), f64::from(sz)];
    let max = f64::from(from.max(to));
    let min = f64::from(from.min(to));
    let mut area: Aabb = [-size * 0.5, 0.0, -size * 0.5, size * 0.5, size, size * 0.5];
    // `expandTowards(direction * max * size)`.
    for (axis, step) in [sx, sy, sz].into_iter().enumerate() {
        let by = step * max * size;
        area[axis] += by.min(0.0);
        area[axis + 3] += by.max(0.0);
    }
    // `contract(-direction * (1 + min) * size)`.
    for (axis, step) in [sx, sy, sz].into_iter().enumerate() {
        let by = -step * (1.0 + min) * size;
        area[axis] += by;
        area[axis + 3] -= by;
    }
    // `move(position)`.
    for (axis, coord) in [position.x, position.y, position.z].into_iter().enumerate() {
        area[axis] += coord;
        area[axis + 3] += coord;
    }
    area
}

/// The box height of a shulker at `scale`: on the floor the physical peek adds to the
/// shell's height, scaled by `getScale` like every dimension; `None` for another mob.
pub fn box_height(species: &Species, scale: f32) -> Option<f32> {
    let data = data(species)?;
    let height = if data.attach_face == Direction::Down {
        1.0 + physical_peek(data.current_peek)
    } else {
        1.0
    };
    Some(height * scale)
}

/// The eye height of a shulker (`getDefaultDimensions` scaled by `1 + peek` on the floor);
/// `None` for another mob.
pub fn eye_height(species: &Species, eye: f32) -> Option<f32> {
    let data = data(species)?;
    Some(
        if data.attach_face == Direction::Down && data.current_peek > 0.0 {
            eye * (1.0 + data.current_peek)
        } else {
            eye
        },
    )
}

/// `ShulkerLookControl.tick` (see the module documentation).
pub fn look_tick(cx: &mut MobCtx<'_>, look: &mut LookControl) {
    let face = shulker(cx).attach_face.opposite();
    let pos = cx.base().pos;
    let eye_y = cx.eye_pos().y;
    cx.base_mut().pitch = 0.0;
    let mut head = cx.mob().mob.body.head_yaw;
    if look.look_at_cooldown > 0 {
        look.look_at_cooldown -= 1;
        if let Some(yaw) = wanted_yaw(face, look.wanted, pos, eye_y) {
            head = rotate_towards(head, yaw, look.y_max_rot_speed);
        }
        let pitch = rotate_towards(0.0, 0.0, look.x_max_rot_angle);
        cx.base_mut().pitch = pitch;
    } else {
        let body = cx.mob().mob.body.body_yaw;
        head = rotate_towards(head, body, 10.0);
    }
    cx.mob_mut().mob.body.head_yaw = head;
}

/// `ShulkerLookControl.getYRotD()`: the wanted point in the frame of the face the shulker
/// points to (`forward` is south turned by the face's rotation, `right` its normal crossed with
/// it; the rotations' float residues are left out).
pub fn wanted_yaw(face: Direction, wanted: Vec3, pos: Vec3, eye_y: f64) -> Option<f32> {
    let (forward, right): ([f32; 3], [f32; 3]) = match face {
        Direction::Up => ([0.0, 0.0, 1.0], [1.0, 0.0, 0.0]),
        Direction::Down => ([0.0, 0.0, -1.0], [1.0, 0.0, 0.0]),
        Direction::South => ([0.0, -1.0, 0.0], [1.0, 0.0, 0.0]),
        Direction::North => ([0.0, -1.0, 0.0], [-1.0, 0.0, 0.0]),
        Direction::West => ([0.0, -1.0, 0.0], [0.0, 0.0, 1.0]),
        Direction::East => ([0.0, -1.0, 0.0], [0.0, 0.0, -1.0]),
    };
    #[allow(clippy::cast_possible_truncation, reason = "vanilla's (float) casts")]
    let out = [
        (wanted.x - pos.x) as f32,
        (wanted.y - eye_y) as f32,
        (wanted.z - pos.z) as f32,
    ];
    let dot = |v: [f32; 3]| v[0] * out[0] + v[1] * out[1] + v[2] * out[2];
    let (delta_right, delta_forward) = (dot(right), dot(forward));
    if delta_right.abs() <= 1.0e-5 && delta_forward.abs() <= 1.0e-5 {
        return None;
    }
    #[allow(clippy::cast_possible_truncation, reason = "vanilla's (float) cast")]
    let yaw = (crate::util::mth::atan2(f64::from(-delta_right), f64::from(delta_forward)) * 180.0
        / f64::from(std::f32::consts::PI)) as f32;
    Some(yaw)
}

// =============================================================================================
// Hurts
// =============================================================================================

/// The species part of `actuallyHurt` after a hurt.
pub fn on_hurt(cx: &mut MobCtx<'_>, source: &DamageSource, outcome: &HurtOutcome) {
    let _ = (cx, source, outcome);
}

/// `Shulker.hurtServer` after the living one (see the module documentation).
pub fn after_hurt(cx: &mut MobCtx<'_>, source: &DamageSource, outcome: &HurtOutcome) {
    if !outcome.hurt || !is_shulker(&cx.mob().species) {
        return;
    }
    let max = cx.attribute("minecraft:max_health");
    let health = f64::from(cx.mob().living.health);
    if health < max * 0.5 && cx.e().next_int(4) == 0 {
        teleport_somewhere(cx);
    } else if source.is_tagged("minecraft:is_projectile")
        && let Some(EntityRef::Stored(direct)) = source.direct
        && shulker_bullet::is_bullet(cx.world.as_dyn(), direct)
    {
        hit_by_shulker_bullet(cx);
    }
}

/// `hitByShulkerBullet()` (see the module documentation).
fn hit_by_shulker_bullet(cx: &mut MobCtx<'_>) {
    let old_pos = cx.base().pos;
    let old_box = cx.base().bounding_box();
    if shulker(cx).is_closed() || !teleport_somewhere(cx) {
        return;
    }
    let area = [
        old_box[0] - 8.0,
        old_box[1] - 8.0,
        old_box[2] - 8.0,
        old_box[3] + 8.0,
        old_box[4] + 8.0,
        old_box[5] + 8.0,
    ];
    let type_id = cx.base().type_id;
    let count = {
        let entities = &cx.world.context_ref().entities;
        entities
            .query(&area, |_| true)
            .into_iter()
            .filter_map(|entry| match entry {
                crate::entity::index::IndexEntry::Entity(id) => entities.get(id),
                crate::entity::index::IndexEntry::Player(_) => None,
            })
            .filter(|entity| {
                entity.base.type_id == type_id
                    && entity.base.is_alive()
                    && matches!(&entity.kind, EntityKind::Mob(mob) if mob.living.health > 0.0)
            })
            .count()
    };
    #[allow(
        clippy::cast_precision_loss,
        reason = "a small count as vanilla's float"
    )]
    let failure = (count as f32 - 1.0) / 5.0;
    if cx.world.context().random.next_float() < failure {
        return;
    }
    let color = shulker(cx).color;
    let mut baby = super::super::spawn::create(cx.world, type_id, old_pos);
    if let EntityKind::Mob(mob) = &mut baby.kind
        && let Some(data) = data_mut(&mut mob.species)
    {
        data.color = color;
    }
    super::super::spawn::sync_data(&mut baby);
    super::super::spawn::add_mob(cx.world, baby, SpawnReason::Breeding);
}

/// `Shulker.hurtServer` before the living one: a closed shell refuses arrows.
pub fn before_hurt(
    world: &mut dyn BlockWorld,
    id: i32,
    source: &DamageSource,
    amount: f32,
) -> Option<HurtOutcome> {
    let _ = amount;
    let closed = match world.context_ref().entities.get(id).map(|e| &e.kind) {
        Some(EntityKind::Mob(mob)) => is_closed(mob),
        _ => false,
    };
    let arrow = match source.direct {
        Some(EntityRef::Stored(direct)) => crate::entity::projectile::get(world.as_dyn(), direct)
            .is_some_and(|p| p.kind.is_arrow()),
        _ => false,
    };
    (closed && arrow).then(HurtOutcome::default)
}

// =============================================================================================
// The rest
// =============================================================================================

/// `mobInteract`.
pub fn interact(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    let _ = (cx, player, hand);
    InteractionResult::Pass
}

/// The shulker's sounds: the closed hurt sound while closed.
pub fn sounds(mob: &Mob, type_id: i32) -> MobSoundSet {
    let _ = type_id;
    let hurt = if is_closed(mob) {
        "minecraft:entity.shulker.hurt_closed"
    } else {
        "minecraft:entity.shulker.hurt"
    };
    MobSoundSet {
        ambient: sound_id("minecraft:entity.shulker.ambient"),
        hurt: sound_id(hurt),
        death: sound_id("minecraft:entity.shulker.death"),
        step: None,
    }
}

/// `getBaseExperienceReward`: `xpReward` 5 and the worn items.
pub fn experience_reward(cx: &mut MobCtx<'_>) -> i32 {
    super::super::drops::base_experience_reward(cx)
}

/// `getMaxHeadYRot`: 180.
pub fn max_head_yaw(mob: &Mob) -> f32 {
    let _ = mob;
    180.0
}

/// `performRangedAttack(target, power)`.
pub fn perform_ranged_attack(cx: &mut AiCx<'_, '_>, target: EntityRef, power: f32) {
    let _ = (cx, target, power);
}

/// The species' own move control: none (the default one has nothing to move).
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

/// Whether the kind replaces the ground `travel`: a shulker never moves by itself.
pub fn overrides_travel(mob: &Mob) -> bool {
    is_shulker(&mob.species)
}

/// The shulker's `travel`: nothing (its motion is always zero).
pub fn travel(world: &mut dyn BlockWorld, id: i32) -> Option<Landing> {
    if let Some(entity) = world.context().entities.get_mut(id) {
        entity.base.motion = Vec3::ZERO;
    }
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

/// `removeWhenFarAway`: an `AbstractGolem` never despawns far away.
pub fn remove_when_far_away(
    species: &crate::entity::mob::species::Species,
    named: bool,
) -> Option<bool> {
    let _ = named;
    is_shulker(species).then_some(false)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "test data")]

    use plank_types::{BlockPos, Vec3};

    use super::{post_tick, set_raw_peek};
    use crate::entity::ai::test_support::Harness;
    use crate::world::BlockWorld;

    /// A shulker on a stone floor at (0.5, 64, 0.5).
    fn shulker_on_floor() -> Harness {
        let mut h = Harness::new("minecraft:shulker", Vec3::new(0.5, 64.0, 0.5));
        let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
        for x in -8..=8 {
            for z in -8..=8 {
                h.world.put(BlockPos::new(x, 63, z), stone);
            }
        }
        h
    }

    /// Opening the shell pushes a nearby entity along its facing; closing pulls nothing.
    #[test]
    fn m11d_bt_shulker_peek_pushes_entities() {
        let mut h = shulker_on_floor();
        let centre = h.world.context_ref().entities.get(h.id).unwrap().base.pos;
        let zombie = h.world.add_mob(
            "minecraft:zombie",
            Vec3::new(centre.x, centre.y + 1.1, centre.z),
        );
        let start = h.world.context_ref().entities.get(zombie).unwrap().base.pos;
        h.mob(|cx| set_raw_peek(cx, 100));
        for _ in 0..5 {
            h.mob(post_tick);
        }
        let opened = h.world.context_ref().entities.get(zombie).unwrap().base.pos;
        assert!(opened.y > start.y, "pushed up: {start:?} -> {opened:?}");
        h.mob(|cx| set_raw_peek(cx, 0));
        let before = h.world.context_ref().entities.get(zombie).unwrap().base.pos;
        for _ in 0..5 {
            h.mob(post_tick);
        }
        let closed = h.world.context_ref().entities.get(zombie).unwrap().base.pos;
        assert_eq!(closed, before);
    }

    /// One peek step from the given raw and current amounts: whether it moved, then the
    /// saved old amount and the new current amount.
    fn peek_step(h: &mut Harness, raw: i8, current: f32) -> (bool, f32, f32) {
        h.mob(|cx| {
            let data = super::data_mut(&mut cx.mob_mut().species).unwrap();
            data.peek = raw;
            data.current_peek = current;
            data.current_peek_old = 9.9;
            let moved = super::update_peek_amount(cx);
            let data = super::data_mut(&mut cx.mob_mut().species).unwrap();
            (moved, data.current_peek_old, data.current_peek)
        })
    }

    #[test]
    fn peek_amount_steps_by_one_tick_clamped_toward_the_target() {
        let mut h = shulker_on_floor();
        // Opening: one tick up from zero, and the old amount is saved first.
        let (moved, old, now) = peek_step(&mut h, 100, 0.0);
        assert!(moved);
        assert!((old - 0.0).abs() < 1e-6, "old saved: {old}");
        assert!((now - 0.05).abs() < 1e-6, "one tick up: {now}");
        // Opening stops exactly at the target instead of overshooting it.
        let (_, _, now) = peek_step(&mut h, 100, 0.98);
        assert!((now - 1.0).abs() < 1e-6, "clamped at target: {now}");
        // Closing: one tick down, again clamped at the target from above.
        let (moved, old, now) = peek_step(&mut h, 50, 1.0);
        assert!(moved);
        assert!((old - 1.0).abs() < 1e-6, "old saved: {old}");
        assert!((now - 0.95).abs() < 1e-6, "one tick down: {now}");
        let (_, _, now) = peek_step(&mut h, 50, 0.52);
        assert!((now - 0.5).abs() < 1e-6, "clamped at target: {now}");
        // Already at the target: no move, and the old amount is still saved first.
        let (moved, old, now) = peek_step(&mut h, 50, 0.5);
        assert!(!moved);
        assert!((old - 0.5).abs() < 1e-6, "old saved before the exit: {old}");
        assert!((now - 0.5).abs() < 1e-6, "unchanged: {now}");
    }

    /// Opening the shell pushes a nearby player too: the move goes to the application as a
    /// `PlayerMove` event with the shulker mover (the port is not asked to move it here).
    #[test]
    fn m11d_bt_shulker_peek_pushes_a_player() {
        use crate::entity::events::EntityEvent;
        use crate::entity::mob::MobCtx;
        use crate::entity::physics::movement::MoverType;
        use crate::world::memory::{MemoryPlayers, MemoryWorld};

        let mut world = MemoryWorld::new();
        let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
        for x in -8..=8 {
            for z in -8..=8 {
                world.put(BlockPos::new(x, 63, z), stone);
            }
        }
        let id = world.add_mob("minecraft:shulker", Vec3::new(0.5, 64.0, 0.5));
        let facts = crate::world::PlayerFacts::standing(50, Vec3::new(0.5, 65.1, 0.5));
        world.add_player(facts);
        let mut players = MemoryPlayers::new();
        players.add(crate::world::PlayerFacts::standing(
            50,
            Vec3::new(0.5, 65.1, 0.5),
        ));
        {
            let mut cx = MobCtx {
                world: &mut world,
                players: &mut players,
                id,
            };
            set_raw_peek(&mut cx, 100);
        }
        for _ in 0..5 {
            let mut cx = MobCtx {
                world: &mut world,
                players: &mut players,
                id,
            };
            post_tick(&mut cx);
        }
        let events = world.context_ref().events.entities.events().to_vec();
        assert!(
            events.iter().any(|event| matches!(
                event,
                EntityEvent::PlayerMove {
                    target: 50,
                    mover: MoverType::Shulker,
                    ..
                }
            )),
            "{events:?}"
        );

        // A spectator is not pushed (`NO_SPECTATORS`).
        let mut world = MemoryWorld::new();
        for x in -8..=8 {
            for z in -8..=8 {
                world.put(BlockPos::new(x, 63, z), stone);
            }
        }
        let id = world.add_mob("minecraft:shulker", Vec3::new(0.5, 64.0, 0.5));
        let mut spectating = crate::world::PlayerFacts::standing(51, Vec3::new(0.5, 65.1, 0.5));
        spectating.spectator = true;
        world.add_player(spectating);
        let mut players = MemoryPlayers::new();
        players.add(spectating);
        {
            let mut cx = MobCtx {
                world: &mut world,
                players: &mut players,
                id,
            };
            set_raw_peek(&mut cx, 100);
        }
        for _ in 0..5 {
            let mut cx = MobCtx {
                world: &mut world,
                players: &mut players,
                id,
            };
            post_tick(&mut cx);
        }
        let events = world.context_ref().events.entities.events().to_vec();
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, EntityEvent::PlayerMove { .. })),
            "{events:?}"
        );
    }

    /// `Shulker.tick`: the brittle-ice step-on at the end reads the attach face and the block
    /// position after the attachment search, so a face change in the same tick cracks the ice
    /// below the new attachment.
    #[test]
    fn the_brittle_ice_step_reads_the_new_attachment() {
        use plank_data::{GameVersion, game_data};

        use crate::world::Direction;

        game_data::with_version(GameVersion::V26_4, || {
            let mut h = shulker_on_floor();
            let brittle = plank_data::blocks::default_state("minecraft:brittle_ice").unwrap();
            h.world.put(BlockPos::new(0, 63, 0), brittle);
            // Attached to a wall that is not there: the search re-attaches it to the floor.
            h.mob(|cx| {
                super::data_mut(&mut cx.mob_mut().species)
                    .unwrap()
                    .attach_face = Direction::East;
            });
            h.mob(post_tick);
            let face = h.mob(|cx| super::shulker(cx).attach_face);
            assert_eq!(face, Direction::Down, "re-attached to the floor");
            let state = h.world.state(BlockPos::new(0, 63, 0));
            assert_eq!(
                crate::blocks::families::state::get_int(state, "age"),
                Some(1),
                "the ice below the new attachment cracks"
            );
        });
    }
}
