//! `minecraft:ghast` (M11c1 NF): a big flying monster that floats and shoots large fireballs.
//!
//! **Goals**: random float around 5 (MOVE), look 7 (LOOK, every tick), shoot fireball 7 (no
//! flags, every tick); target: the nearest player within follow range that can be seen and is
//! at most 4 blocks away vertically (interval 10, no reach test).
//!
//! **The move control** ([`move_control_tick`], `GhastMoveControl` with `careful` false): in
//! `MOVE_TO`, a counter (`floatDuration`) counts down to 0 and then refills by `E.nextInt(5) + 2`
//! (on top of its decremented value); at each refill the straight way to the wanted position
//! is tested (`can_reach`: every block the box meets sweeping along it must have no
//! collision shape the box would hit moving along it, `collidedWithShapeMovingFrom`, and the
//! blocks overlapping the box where it stands are ignored) and, if free, the motion gains the
//! unit vector to it times `flying_speed * 5 / 3`; else the control waits. The goal picks a
//! new point (three `E` floats, ±16 on each axis, 64 tries at most, which only a home can
//! refuse) when it has none or it is closer than 1 block or farther than 60.
//!
//! **Travel** ([`travel`]): `travelFlying(input, 0.02)`: the box moves by its motion, which is
//! then scaled by 0.8 in water, 0.5 in lava, 0.91 in air; no gravity and no fall damage. The
//! move control never sets an input, so `moveRelative` adds nothing.
//!
//! **Shooting**: while the target is within 64 blocks and in sight the charge counts up; at 10
//! the warning event 1015 (unless silent) and the charging flag (synched, set while above 10),
//! at 20 the event 1016 and a large fireball with the saved `ExplosionPower` (default 1) four
//! blocks along its view, then -40. Out of sight the charge falls back to 0 (never from a
//! negative one: it counts up again first). A fireball reflected by a player kills it (1000
//! damage, even though it is fire immune): see [`is_reflected_fireball`].
//!
//! Spawn: not peaceful, `1 / 20`, and a solid spawn floor below. At most one per cluster.
use plank_items::{ItemId, ItemStack};
use plank_nbt::Compound;
use plank_types::{BlockPos, Vec3};

use super::super::sounds::MobSoundSet;
use super::super::spawn::{Finalize, SpawnGroupData};
use super::super::{Mob, MobCtx};
use crate::entity::ai::brain::Brain;
use crate::entity::ai::control::{JumpControl, MoveControl, MoveOperation};
use crate::entity::ai::goal::target::{EntityClass, NearestAttackableTargetGoal, TargetSelector};
use crate::entity::ai::goal::{Flags, GoalKind, LOOK, MOVE};
use crate::entity::ai::{AiCx, LivingFacts, MobAi};
use crate::entity::data::{DataValue, SynchedData, index};
use crate::entity::lightning::ThunderOutcome;
use crate::entity::physics::inside::{
    ContactBody, collided_with_shape_moving_from, for_each_block_intersected_between,
};
use crate::entity::physics::movement::{self, Landing, MoveFacts, MoverType};
use crate::entity::physics::shapes::{CollisionContext, collision_shape_for};
use crate::entity::projectile::ProjectileKind;
use crate::entity::projectile::motion::{normalize, scale};
use crate::entity::{EntityKind, EntityRef};
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::InteractionResult;
use crate::living::damage::{DamageSource, HurtOutcome};
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;

/// `Ghast.DEFAULT_EXPLOSION_POWER`.
const DEFAULT_EXPLOSION_POWER: i8 = 1;
/// The fireball's distance in front of the ghast, and the charge that fires it.
const FIREBALL_REACH: f64 = 4.0;

/// `Ghast`'s fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GhastData {
    /// `explosionPower` (`ExplosionPower`, a byte).
    pub explosion_power: i8,
    /// `GhastMoveControl.floatDuration` (not saved).
    pub float_duration: i32,
}

impl Default for GhastData {
    fn default() -> Self {
        Self {
            explosion_power: DEFAULT_EXPLOSION_POWER,
            float_duration: 0,
        }
    }
}

impl GhastData {
    /// `readAdditionalSaveData`'s species part: `ExplosionPower` (default 1).
    pub fn load(&mut self, nbt: &Compound) {
        self.explosion_power = nbt
            .byte("ExplosionPower")
            .unwrap_or(DEFAULT_EXPLOSION_POWER);
    }

    /// `addAdditionalSaveData`'s species part.
    pub fn save(&self, out: &mut Compound) {
        out.insert("ExplosionPower", self.explosion_power);
    }
}

/// The ghast's fields of a mob.
pub fn data_mut(mob: &mut Mob) -> Option<&mut GhastData> {
    match &mut mob.species {
        super::super::species::Species::Ghast(data) => Some(data),
        _ => None,
    }
}

/// The ghast's fields of a mob.
pub fn data(mob: &Mob) -> Option<&GhastData> {
    match &mob.species {
        super::super::species::Species::Ghast(data) => Some(data),
        _ => None,
    }
}

/// `setCharging(value)`: the synched `DATA_IS_CHARGING`.
fn set_charging(world: &mut dyn BlockWorld, id: i32, charging: bool) {
    let Some(entity) = world.context().entities.get_mut(id) else {
        return;
    };
    let type_id = entity.base.type_id;
    if let Some(slot) = index(type_id, "DATA_IS_CHARGING") {
        entity
            .base
            .data
            .set_typed(type_id, slot, DataValue::Boolean(charging));
    }
}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &["ExplosionPower"];

/// `registerGoals`.
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    let _ = type_id;
    ai.goals
        .add(5, GoalKind::Ghast(GhastGoal::RandomFloatAround));
    ai.goals.add(7, GoalKind::Ghast(GhastGoal::Look));
    ai.goals.add(
        7,
        GoalKind::Ghast(GhastGoal::ShootFireball(GhastShoot::NEW)),
    );
    ai.targets.add(
        1,
        GoalKind::NearestAttackableTarget(NearestAttackableTargetGoal::new(
            EntityClass::Player,
            10,
            true,
            false,
            TargetSelector::WithinHeight4,
        )),
    );
}

/// The constructor's species draws from `E` after the goals.
pub fn constructor_draws(ai: &mut MobAi, e: &mut JavaRandom) {
    let _ = (ai, e);
}

/// `finalizeSpawn`: the generic finalize.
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
pub fn sync_data(type_id: i32, data: &GhastData, synched: &mut SynchedData) {
    let _ = (type_id, data, synched);
}

/// `Ghast.checkGhastSpawnRules`: not peaceful, `L.nextInt(20) == 0`, then
/// `Mob.checkMobSpawnRules`.
pub fn check_spawn_rules(
    world: &dyn BlockWorld,
    type_id: i32,
    reason: crate::hooks::SpawnReason,
    pos: BlockPos,
    l: &mut dyn crate::loot::random::RandomSource,
) -> bool {
    let _ = type_id;
    world.context_ref().environment.difficulty != 0
        && l.next_int_bounded(20) == 0
        && super::blaze::mob_spawn_floor(world, reason, pos)
}

/// `customServerAiStep`.
pub fn custom_server_ai_step(cx: &mut AiCx<'_, '_>, brain: Option<&mut Brain>) {
    let _ = (cx, brain);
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

/// The species part of `hurtServer` after the living one.
pub fn after_hurt(cx: &mut MobCtx<'_>, source: &DamageSource, outcome: &HurtOutcome) {
    let _ = (cx, source, outcome);
}

/// `isReflectedFireball(source)`: a large fireball (the direct entity) a player (the causing
/// entity) hit back.
pub fn is_reflected_fireball(world: &dyn BlockWorld, source: &DamageSource) -> bool {
    matches!(source.causing, Some(EntityRef::Player(_)))
        && matches!(source.direct, Some(EntityRef::Stored(id))
        if world.context_ref().entities.get(id).is_some_and(|entity| {
            matches!(&entity.kind, EntityKind::Projectile(projectile)
                if matches!(projectile.kind, ProjectileKind::LargeFireball(_)))
        }))
}

/// Whether the entity of type `entity_type` is a ghast hit by a reflected fireball, which
/// `Ghast.isInvulnerableTo` lets through even its fire immunity.
pub fn reflected_against(world: &dyn BlockWorld, entity_type: &str, source: &DamageSource) -> bool {
    entity_type == "minecraft:ghast" && is_reflected_fireball(world, source)
}

/// `Ghast.hurtServer`: a reflected fireball hurts for 1000 (and answers true).
pub fn before_hurt(
    world: &mut dyn BlockWorld,
    id: i32,
    source: &DamageSource,
    amount: f32,
) -> Option<HurtOutcome> {
    if amount >= REFLECTED_DAMAGE || !is_reflected_fireball(world.as_dyn(), source) {
        return None;
    }
    let mut outcome = super::super::living::hurt_stored(world, id, source, REFLECTED_DAMAGE);
    outcome.hurt = true;
    Some(outcome)
}

/// The damage of a reflected fireball.
const REFLECTED_DAMAGE: f32 = 1000.0;

/// `mobInteract`.
pub fn interact(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    let _ = (cx, player, hand);
    InteractionResult::Pass
}

/// The mob's sound events (hostile, at volume 5: [`super::super::living::sound_volume`]).
pub fn sounds(mob: &Mob, type_id: i32) -> MobSoundSet {
    let _ = (mob, type_id);
    let sound = super::super::sounds::sound_id;
    MobSoundSet {
        ambient: sound("minecraft:entity.ghast.ambient"),
        hurt: sound("minecraft:entity.ghast.hurt"),
        death: sound("minecraft:entity.ghast.death"),
        step: None,
    }
}

/// `getBaseExperienceReward`: `xpReward` 5 (a monster's shared base).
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

/// Where the float counter stands after one tick of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FloatPhase {
    /// Still counting down: nothing travels this tick.
    Counting,
    /// The counter expired and was refilled: the way to the wanted point is tested now.
    Ready,
}

/// Advance the float counter by one tick from the value seen at entry. The stored
/// counter is decremented first, before the expiry test; only on expiry is the refill
/// drawn, and that draw happens here, before any reach test. The refill arithmetic
/// (decremented value, plus the draw, plus two) is pinned.
fn advance_float_clock(cx: &mut MobCtx<'_>, at_entry: i32) -> FloatPhase {
    if let Some(data) = data_mut(cx.mob_mut()) {
        data.float_duration = at_entry - 1;
    }
    if at_entry > 0 {
        return FloatPhase::Counting;
    }
    let refill = at_entry - 1 + cx.e().next_int(5) + 2;
    if let Some(data) = data_mut(cx.mob_mut()) {
        data.float_duration = refill;
    }
    FloatPhase::Ready
}

/// The push toward the wanted point when the straight way is free: the unit travel
/// vector scaled by the flying pace. The pace grouping (the attribute times five, then
/// divided by three) is pinned; when the way is blocked there is no push at all.
fn glide_push(cx: &MobCtx<'_>, origin: Vec3, travel: Vec3) -> Option<Vec3> {
    if !can_reach(&*cx.world, cx.id, origin, travel) {
        return None;
    }
    let pace = cx.attribute("minecraft:flying_speed") * 5.0 / 3.0;
    Some(scale(normalize(travel), pace))
}

/// The floating move control (see the module documentation); it replaces the default
/// control. Without a ghast's own fields it does not run; outside a move order it
/// holds position without touching the counter.
pub fn move_control_tick(
    cx: &mut MobCtx<'_>,
    moves: &mut MoveControl,
    jump: &mut JumpControl,
    nav_done: bool,
) -> bool {
    let _ = (jump, nav_done);
    let Some(clock_at_entry) = data(cx.mob()).map(|data| data.float_duration) else {
        return false;
    };
    if moves.operation != MoveOperation::MoveTo {
        return true;
    }
    if advance_float_clock(cx, clock_at_entry) == FloatPhase::Counting {
        return true;
    }
    let origin = cx.base().pos;
    let travel = Vec3::new(
        moves.wanted.x - origin.x,
        moves.wanted.y - origin.y,
        moves.wanted.z - origin.z,
    );
    match glide_push(cx, origin, travel) {
        Some(push) => {
            let base = cx.base_mut();
            base.motion = Vec3::new(
                base.motion.x + push.x,
                base.motion.y + push.y,
                base.motion.z + push.z,
            );
        }
        None => moves.operation = MoveOperation::Wait,
    }
    true
}

/// `GhastMoveControl.canReach(travel)` of the stored ghast `id` standing at `pos`.
fn can_reach(world: &dyn BlockWorld, id: i32, start: Vec3, travel: Vec3) -> bool {
    let Some(body) = ContactBody::of_stored(world, id) else {
        return false;
    };
    let aabb = body.box_at(start);
    let destination = [
        aabb[0] + travel.x,
        aabb[1] + travel.y,
        aabb[2] + travel.z,
        aabb[3] + travel.x,
        aabb[4] + travel.y,
        aabb[5] + travel.z,
    ];
    let end = Vec3::new(start.x + travel.x, start.y + travel.y, start.z + travel.z);
    for_each_block_intersected_between(start, end, &destination, &mut |block, _| {
        if intersects_block(&aabb, block) {
            return true;
        }
        let state = world.state(block);
        if plank_data::blocks::is_air(state) {
            return true;
        }
        let boxes: Vec<_> = collision_shape_for(world, state, block, &CollisionContext::empty())
            .iter()
            .map(|shape| {
                let (x, y, z) = (f64::from(block.x), f64::from(block.y), f64::from(block.z));
                [
                    shape[0] + x,
                    shape[1] + y,
                    shape[2] + z,
                    shape[3] + x,
                    shape[4] + y,
                    shape[5] + z,
                ]
            })
            .collect();
        !collided_with_shape_moving_from(&body, start, end, &boxes)
    })
}

/// `AABB.intersects(BlockPos)`: the box overlaps the block's cell (strictly).
fn intersects_block(aabb: &[f64; 6], block: BlockPos) -> bool {
    let (x, y, z) = (f64::from(block.x), f64::from(block.y), f64::from(block.z));
    aabb[0] < x + 1.0
        && aabb[3] > x
        && aabb[1] < y + 1.0
        && aabb[4] > y
        && aabb[2] < z + 1.0
        && aabb[5] > z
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

/// The ghast replaces the ground `travel` ([`travel`]).
pub fn overrides_travel(mob: &Mob) -> bool {
    data(mob).is_some()
}

/// `Ghast.travel`: `travelFlying(input, 0.02)` (see the module documentation). No landing is
/// reported: `checkFallDamage` does nothing.
pub fn travel(world: &mut dyn BlockWorld, id: i32) -> Option<Landing> {
    let (in_water, in_lava, motion) = {
        let entity = world.context_ref().entities.get(id)?;
        let first_tick = entity.base.tick_count <= 1;
        let lava = !first_tick
            && crate::entity::physics::fluid::lava_height(world.as_dyn(), id)
                .is_some_and(|height| height > 0.0);
        (entity.base.physics.in_water, lava, entity.base.motion)
    };
    let entity = world.context().entities.get_mut(id)?;
    let facts = MoveFacts::of(entity);
    let mut state = std::mem::take(&mut entity.base.physics);
    movement::move_with(world, id, &mut state, &facts, MoverType::SelfMove, motion);
    let entity = world.context().entities.get_mut(id)?;
    entity.base.physics = state;
    let factor = if in_water {
        f64::from(0.8_f32)
    } else if in_lava {
        0.5
    } else {
        f64::from(0.91_f32)
    };
    entity.base.motion = scale(entity.base.motion, factor);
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

/// The ghast's goals.
#[derive(Debug, Clone, PartialEq)]
pub enum GhastGoal {
    /// `RandomFloatAroundGoal` (`MOVE`).
    RandomFloatAround,
    /// `GhastLookGoal` (`LOOK`).
    Look,
    /// `GhastShootFireballGoal` (no flags).
    ShootFireball(GhastShoot),
}

impl GhastGoal {
    /// Every goal of the enum, in declaration order.
    pub const ALL: &'static [Self] = &[
        Self::RandomFloatAround,
        Self::Look,
        Self::ShootFireball(GhastShoot::NEW),
    ];

    /// The goal's flags.
    #[allow(clippy::match_same_arms, reason = "one arm per vanilla goal")]
    pub fn flags(&self) -> Flags {
        match self {
            Self::RandomFloatAround => MOVE,
            Self::Look => LOOK,
            Self::ShootFireball(_) => 0,
        }
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        match self {
            Self::RandomFloatAround => "RandomFloatAroundGoal",
            Self::Look => "GhastLookGoal",
            Self::ShootFireball(_) => "GhastShootFireballGoal",
        }
    }

    /// `canUse`.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::RandomFloatAround => {
                if !cx.moves.has_wanted() {
                    return true;
                }
                let pos = cx.mob.base().pos;
                let wanted = cx.moves.wanted;
                let (dx, dy, dz) = (wanted.x - pos.x, wanted.y - pos.y, wanted.z - pos.z);
                let distance = dx * dx + dy * dy + dz * dz;
                distance < 1.0 || distance > 3600.0
            }
            Self::Look => true,
            Self::ShootFireball(_) => cx.mob.target().is_some(),
        }
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::RandomFloatAround => false,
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
            Self::RandomFloatAround => {
                let to = suitable_fly_to_position(cx.mob);
                cx.moves.set_wanted_position(to.x, to.y, to.z, 1.0);
            }
            Self::Look => {}
            Self::ShootFireball(goal) => goal.charge_time = 0,
        }
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        if let Self::ShootFireball(_) = self {
            set_charging(cx.mob.world, cx.mob.id, false);
        }
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::RandomFloatAround => {}
            Self::Look => face_movement_direction(cx.mob),
            Self::ShootFireball(goal) => goal.tick(cx),
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        matches!(self, Self::Look | Self::ShootFireball(_))
    }
}

/// `RandomFloatAroundGoal.getSuitableFlyToPosition(mob, 0)`: the first of up to 64 random
/// points (three `E` floats each; one outside the home is refused) the home accepts; after
/// that a fresh point if none was made; a point under the terrain is mirrored above the mob's
/// height over it.
fn suitable_fly_to_position(cx: &mut MobCtx<'_>) -> Vec3 {
    let center = cx.base().pos;
    let has_home = cx.mob().mob.home.is_some_and(|(_, radius)| radius != -1);
    for _ in 0..64 {
        let point = random_position(cx, center);
        let inside = !has_home
            || crate::entity::ai::goal::target::within_home(
                cx,
                crate::entity::ai::goal::target::block_of(point),
            );
        if inside {
            return adjust_to_terrain(cx, center, point);
        }
    }
    let point = random_position(cx, center);
    adjust_to_terrain(cx, center, point)
}

/// `chooseRandomPosition`: ±16 blocks on each axis (the floats' sum in `double`).
fn random_position(cx: &mut MobCtx<'_>, center: Vec3) -> Vec3 {
    let mut axis = |from: f64| {
        let offset = (cx.e().next_float() * 2.0 - 1.0) * 16.0;
        from + f64::from(offset)
    };
    let x = axis(center.x);
    let y = axis(center.y);
    let z = axis(center.z);
    Vec3::new(x, y, z)
}

/// The tail of `getSuitableFlyToPosition`: under the motion-blocking height (above the world's
/// floor) the point's height is mirrored below the mob's.
fn adjust_to_terrain(cx: &MobCtx<'_>, center: Vec3, point: Vec3) -> Vec3 {
    let block = crate::entity::ai::goal::target::block_of(point);
    let height = crate::world::weather::motion_blocking_height(cx.world.as_dyn(), block.x, block.z);
    if height < block.y && height > cx.world.min_y() {
        Vec3::new(point.x, center.y - (center.y - point.y).abs(), point.z)
    } else {
        point
    }
}

/// `Ghast.faceMovementDirection(ghast)`: the yaw (and the body's) towards the motion without a
/// target, else towards a target within 64 blocks.
fn face_movement_direction(cx: &mut MobCtx<'_>) {
    let to_yaw = |x: f64, z: f64| -> f32 {
        #[allow(clippy::cast_possible_truncation, reason = "vanilla's (float) cast")]
        let angle = crate::util::mth::atan2(x, z) as f32;
        -angle * (180.0_f32 / std::f32::consts::PI)
    };
    let yaw = match cx.target() {
        None => {
            let motion = cx.base().motion;
            Some(to_yaw(motion.x, motion.z))
        }
        Some(target) => cx.living(target).and_then(|facts| {
            let pos = cx.base().pos;
            (crate::entity::ai::goal::target::dist_sqr(facts.pos, pos) < 4096.0)
                .then(|| to_yaw(facts.pos.x - pos.x, facts.pos.z - pos.z))
        }),
    };
    if let Some(yaw) = yaw {
        cx.base_mut().yaw = yaw;
        cx.mob_mut().mob.body.body_yaw = yaw;
    }
}

/// `GhastShootFireballGoal`'s state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GhastShoot {
    /// `chargeTime`.
    pub charge_time: i32,
}

impl GhastShoot {
    /// A fresh goal.
    pub const NEW: Self = Self { charge_time: 0 };

    /// `GhastShootFireballGoal.tick`.
    fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        let Some(target) = cx.mob.target() else {
            return;
        };
        let Some(facts) = cx.mob.living(target) else {
            return;
        };
        let pos = cx.mob.base().pos;
        let eyes = Vec3::new(pos.x, cx.mob.eye_pos().y, pos.z);
        let in_sight = crate::entity::ai::goal::target::dist_sqr(facts.pos, pos) < 4096.0
            && crate::entity::ai::sensing::line_of_sight(
                &*cx.mob.world,
                eyes,
                Vec3::new(facts.pos.x, facts.eye_pos.y, facts.pos.z),
            );
        if in_sight {
            self.charge_time += 1;
            if self.charge_time == 10 {
                level_event(cx.mob, 1015);
            }
            if self.charge_time == 20 {
                Self::fire(cx, &facts);
                self.charge_time = -40;
            }
        } else if self.charge_time > 0 {
            self.charge_time -= 1;
        }
        set_charging(cx.mob.world, cx.mob.id, self.charge_time > 10);
    }

    /// The large fireball: aimed from four blocks along the view at the target's middle.
    fn fire(cx: &mut AiCx<'_, '_>, target: &LivingFacts) {
        let (pos, yaw, pitch, height) = {
            let base = cx.mob.base();
            (base.pos, base.yaw, base.pitch, f64::from(base.height))
        };
        let view = crate::interaction::clip::view_vector(pitch, yaw);
        let target_height = target.bounding_box[4] - target.bounding_box[1];
        let direction = Vec3::new(
            target.pos.x - (pos.x + view.x * FIREBALL_REACH),
            (target.pos.y + target_height * 0.5) - (0.5 + (pos.y + height * 0.5)),
            target.pos.z - (pos.z + view.z * FIREBALL_REACH),
        );
        level_event(cx.mob, 1016);
        let power = data(cx.mob.mob()).map_or(DEFAULT_EXPLOSION_POWER, |data| data.explosion_power);
        let at = Vec3::new(
            pos.x + view.x * FIREBALL_REACH,
            pos.y + height * 0.5 + 0.5,
            pos.z + view.z * FIREBALL_REACH,
        );
        crate::entity::projectile::hurting::launch_from_mob(
            cx.mob,
            "minecraft:fireball",
            at,
            direction,
            power,
        );
    }
}

/// `level.levelEvent(null, event, blockPosition(), 0)` unless the ghast is silent.
fn level_event(cx: &mut MobCtx<'_>, event: i32) {
    if cx.base().silent {
        return;
    }
    let pos = cx.base().block_pos();
    cx.world
        .context()
        .events
        .entities
        .push(crate::entity::events::EntityEvent::LevelEvent {
            event,
            pos,
            data: 0,
        });
}
