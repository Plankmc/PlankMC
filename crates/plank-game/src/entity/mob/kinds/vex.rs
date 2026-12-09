//! `minecraft:vex` (M11c1 IS): the evoker's flying summon.
//!
//! **Physics**: it has no physics against blocks (the move ignores collisions,
//! [`crate::entity::physics::movement::MoveFacts::for_living`]) and no gravity (set after
//! every tick). Its own move control ([`move_control_tick`]) pulls its motion towards the
//! wanted position by `speed * 0.05` per tick and stops (halving the motion) within the mean
//! edge length of its box; it faces the target, else its motion.
//!
//! **Goals**: float 0, charge attack 4, random move 8, look at players within 3 (probability
//! 1.0) 9, look at mobs within 8 at 10; targets: hurt by raiders (alerting its kind) 1, copy
//! the owner's target 2, players 3 (must see). The charge starts with `E.nextInt(4) == 0`
//! (`reducedTickDelay(7)`) while it has no wanted position and a target farther than 2
//! blocks, flies to the target's eyes at speed 1.0, hits it on contact (`doHurtTarget`) and
//! ends; the random move picks up to three offsets (`nextInt(15) - 7`, `nextInt(11) - 5`,
//! `nextInt(15) - 7`) around its bound origin (its own block without one) and flies to the
//! first empty loaded one at speed 0.25.
//!
//! **State**: `owner` (a UUID), `bound_pos`, and `life_ticks` when the life is limited (the
//! vex then takes 1 `starve` damage every 20 ticks once they run out); the charging flag is
//! synched only. `finalizeSpawn`: an iron sword in the main hand that never drops, the
//! enchantment rolls, then the mob part.
use plank_items::{ItemId, ItemStack};
use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};

use super::super::sounds::{MobSoundSet, sound_id};
use super::super::spawn::{Finalize, SpawnGroupData};
use super::super::{Mob, MobCtx};
use crate::entity::ai::brain::Brain;
use crate::entity::ai::control::{JumpControl, MoveControl, MoveOperation};
use crate::entity::ai::goal::look::LookAtPlayerGoal;
use crate::entity::ai::goal::movement::FloatGoal;
use crate::entity::ai::goal::target::{
    EntityClass, HurtByTargetGoal, NearestAttackableTargetGoal, TargetBase,
};
use crate::entity::ai::goal::{Flags, GoalKind, MOVE, TARGET, reduced_tick_delay};
use crate::entity::ai::targeting::TargetingConditions;
use crate::entity::ai::{AiCx, LivingFacts, MobAi};
use crate::entity::data::{DataValue, SynchedData, index};
use crate::entity::lightning::ThunderOutcome;
use crate::entity::physics::movement::Landing;
use crate::entity::{EntityKind, EntityRef};
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::InteractionResult;
use crate::living::damage::{DamageSource, HurtOutcome};
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;

/// `Vex`'s fields.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct VexData {
    /// `owner` (`owner`): the summoning evoker's UUID.
    pub owner: Option<u128>,
    /// `boundOrigin` (`bound_pos`).
    pub bound_origin: Option<BlockPos>,
    /// `hasLimitedLife` with `limitedLifeTicks` (`life_ticks`).
    pub limited_life: Option<i32>,
    /// `FLAG_IS_CHARGING` (synched, not saved).
    pub charging: bool,
}

impl VexData {
    /// `readAdditionalSaveData`'s species part.
    pub fn load(&mut self, nbt: &Compound) {
        self.bound_origin = match nbt.get("bound_pos") {
            Some(Tag::IntArray(xyz)) if xyz.len() == 3 => {
                Some(BlockPos::new(xyz[0], xyz[1], xyz[2]))
            }
            _ => None,
        };
        self.limited_life = nbt.int("life_ticks");
        self.owner = match nbt.int_array("owner") {
            Some(parts @ [_, _, _, _]) => Some(parts.iter().fold(0u128, |acc, part| {
                (acc << 32) | u128::from(part.cast_unsigned())
            })),
            _ => None,
        };
    }

    /// `addAdditionalSaveData`'s species part.
    pub fn save(&self, out: &mut Compound) {
        if let Some(pos) = self.bound_origin {
            out.insert("bound_pos", Tag::IntArray(vec![pos.x, pos.y, pos.z]));
        }
        if let Some(life) = self.limited_life {
            out.insert("life_ticks", life);
        }
        if let Some(owner) = self.owner {
            out.insert("owner", crate::entity::item::uuid_tag(owner));
        }
    }
}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &["bound_pos", "life_ticks", "owner"];

/// Whether `species` is a vex.
pub const fn is_vex(species: &super::super::species::Species) -> bool {
    matches!(species, super::super::species::Species::Vex(_))
}

/// `registerGoals` (see the module documentation).
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    let _ = type_id;
    let float = FloatGoal::new(&mut ai.navigation);
    let goals = &mut ai.goals;
    goals.add(0, GoalKind::Float(float));
    goals.add(4, GoalKind::Vex(VexGoal::ChargeAttack));
    goals.add(8, GoalKind::Vex(VexGoal::RandomMove));
    goals.add(
        9,
        GoalKind::LookAtPlayer(LookAtPlayerGoal::with(EntityClass::Player, 3.0, 1.0, false)),
    );
    goals.add(
        10,
        GoalKind::LookAtPlayer(LookAtPlayerGoal::new(EntityClass::Mob, 8.0)),
    );
    let targets = &mut ai.targets;
    targets.add(
        1,
        GoalKind::HurtByTarget(
            HurtByTargetGoal::new(vec![EntityClass::Raider]).alert_others(Vec::new()),
        ),
    );
    targets.add(
        2,
        GoalKind::Vex(VexGoal::CopyOwnerTarget(TargetBase::new(false, false))),
    );
    targets.add(
        3,
        GoalKind::NearestAttackableTarget(NearestAttackableTargetGoal::simple(
            EntityClass::Player,
            true,
        )),
    );
}

/// The constructor's species draws from `E` after the goals.
pub fn constructor_draws(ai: &mut MobAi, e: &mut JavaRandom) {
    let _ = (ai, e);
}

/// `finalizeSpawn` (see the module documentation).
pub(crate) fn finalize(
    fin: &mut Finalize<'_, '_>,
    group: &mut SpawnGroupData,
    pos: Vec3,
    yaw: f32,
) {
    use plank_items::components::equippable::EquipmentSlot;
    let _ = (group, pos, yaw);
    fin.equip(EquipmentSlot::Mainhand, "minecraft:iron_sword");
    fin.mob.mob.drop_chances.set(EquipmentSlot::Mainhand, 0.0);
    fin.enchantment_rolls();
    fin.mob_part();
}

/// The synched values the record decides: the charging flag (`DATA_FLAGS_ID`, bit 1).
pub fn sync_data(type_id: i32, data: &VexData, synched: &mut SynchedData) {
    let Some(slot) = index(type_id, "DATA_FLAGS_ID") else {
        return;
    };
    if data.charging {
        synched.set(slot, DataValue::Byte(1));
    } else {
        synched.reset(slot);
    }
}

/// `setIsCharging`.
fn set_charging(cx: &mut MobCtx<'_>, value: bool) {
    let type_id = cx.type_id();
    let data = match &mut cx.mob_mut().species {
        super::super::species::Species::Vex(data) => {
            data.charging = value;
            data.clone()
        }
        _ => return,
    };
    sync_data(type_id, &data, &mut cx.base_mut().data);
}

/// `isCharging`.
fn is_charging(cx: &MobCtx<'_>) -> bool {
    matches!(&cx.mob().species, super::super::species::Species::Vex(data) if data.charging)
}

/// The type's spawn rule: `Monster.checkMonsterSpawnRules`.
pub fn check_spawn_rules(
    world: &dyn BlockWorld,
    type_id: i32,
    reason: crate::hooks::SpawnReason,
    pos: plank_types::BlockPos,
    l: &mut dyn crate::loot::random::RandomSource,
) -> bool {
    super::super::placement::monster_rule(world, type_id, reason, pos, l)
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

/// The species part of `tick` after the living tick: no gravity, then the limited life (1
/// `starve` damage every 20 ticks once it has run out).
pub fn post_tick(cx: &mut MobCtx<'_>) {
    set_no_gravity(cx);
    let hurt = match &mut cx.mob_mut().species {
        super::super::species::Species::Vex(data) => match &mut data.limited_life {
            Some(life) => {
                *life -= 1;
                if *life <= 0 {
                    *life = 20;
                    true
                } else {
                    false
                }
            }
            None => false,
        },
        _ => false,
    };
    if hurt {
        let me = EntityRef::Stored(cx.id);
        cx.hurt(me, &DamageSource::of("minecraft:starve"), 1.0);
    }
}

/// `setNoGravity(true)`: the flag and its synched value.
fn set_no_gravity(cx: &mut MobCtx<'_>) {
    let type_id = cx.type_id();
    let base = cx.base_mut();
    if !base.no_gravity {
        base.no_gravity = true;
        if let Some(slot) = index(type_id, "DATA_NO_GRAVITY") {
            base.data.set(slot, DataValue::Boolean(true));
        }
    }
}

/// The species part of `actuallyHurt` after a hurt.
pub fn on_hurt(cx: &mut MobCtx<'_>, source: &DamageSource, outcome: &HurtOutcome) {
    let _ = (cx, source, outcome);
}

/// The species part of `hurtServer` after the living one.
pub fn after_hurt(cx: &mut MobCtx<'_>, source: &DamageSource, outcome: &HurtOutcome) {
    let _ = (cx, source, outcome);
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

/// The mob's sound events.
pub fn sounds(mob: &Mob, type_id: i32) -> MobSoundSet {
    let _ = (mob, type_id);
    MobSoundSet {
        ambient: sound_id("minecraft:entity.vex.ambient"),
        hurt: sound_id("minecraft:entity.vex.hurt"),
        death: sound_id("minecraft:entity.vex.death"),
        step: None,
    }
}

/// `getBaseExperienceReward`.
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

/// The species' own move control: whether it ran instead of the default one.
pub fn move_control_tick(
    cx: &mut MobCtx<'_>,
    moves: &mut MoveControl,
    jump: &mut JumpControl,
    nav_done: bool,
) -> bool {
    let _ = (jump, nav_done);
    if moves.operation != MoveOperation::MoveTo {
        return true;
    }
    let base = cx.base();
    let (pos, bounds, motion) = (base.pos, base.bounding_box(), base.motion);
    let delta = Vec3::new(
        moves.wanted.x - pos.x,
        moves.wanted.y - pos.y,
        moves.wanted.z - pos.z,
    );
    let length = (delta.x * delta.x + delta.y * delta.y + delta.z * delta.z).sqrt();
    // `AABB.getSize`: the mean edge length.
    let size = ((bounds[3] - bounds[0]) + (bounds[4] - bounds[1]) + (bounds[5] - bounds[2])) / 3.0;
    if length < size {
        moves.operation = MoveOperation::Wait;
        cx.base_mut().motion = Vec3::new(motion.x * 0.5, motion.y * 0.5, motion.z * 0.5);
        return true;
    }
    let scale = moves.speed_modifier * 0.05 / length;
    let motion = Vec3::new(
        motion.x + delta.x * scale,
        motion.y + delta.y * scale,
        motion.z + delta.z * scale,
    );
    cx.base_mut().motion = motion;
    let facing = match cx.target().and_then(|target| cx.living(target)) {
        Some(target) => (target.pos.x - pos.x, target.pos.z - pos.z),
        None => (motion.x, motion.z),
    };
    #[allow(clippy::cast_possible_truncation, reason = "`(float) Mth.atan2`")]
    let yaw =
        -(crate::util::mth::atan2(facing.0, facing.1) as f32) * (180.0_f32 / std::f32::consts::PI);
    cx.base_mut().yaw = yaw;
    cx.mob_mut().mob.body.body_yaw = yaw;
    true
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

/// The vex's own goals.
#[derive(Debug, Clone, PartialEq)]
pub enum VexGoal {
    /// `VexChargeAttackGoal`.
    ChargeAttack,
    /// `VexRandomMoveGoal`.
    RandomMove,
    /// `VexCopyOwnerTargetGoal` (a `TargetGoal` that does not need to see).
    CopyOwnerTarget(TargetBase),
}

/// The vex's owner (`getOwner`): the living entity its owner UUID names, if it is still
/// there.
fn owner_of(cx: &MobCtx<'_>) -> Option<EntityRef> {
    let uuid = match &cx.mob().species {
        super::super::species::Species::Vex(data) => data.owner?,
        _ => return None,
    };
    crate::entity::projectile::resolve_uuid(cx.world.as_dyn(), &*cx.players, uuid)
}

/// The target of the mob `owner` (`Targeting.getTarget`), if it is a stored mob.
fn target_of(cx: &MobCtx<'_>, owner: EntityRef) -> Option<EntityRef> {
    let EntityRef::Stored(id) = owner else {
        return None;
    };
    match &cx.world.context_ref().entities.get(id)?.kind {
        EntityKind::Mob(mob) => mob.mob.target,
        _ => None,
    }
}

impl VexGoal {
    /// Every goal of the enum, in declaration order.
    pub const ALL: &'static [Self] = &[
        Self::ChargeAttack,
        Self::RandomMove,
        Self::CopyOwnerTarget(TargetBase::new(false, false)),
    ];

    /// The goal's flags.
    #[allow(clippy::match_same_arms, reason = "one arm per vanilla goal")]
    pub fn flags(&self) -> Flags {
        match self {
            Self::ChargeAttack => MOVE,
            Self::RandomMove => MOVE,
            Self::CopyOwnerTarget(_) => TARGET,
        }
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        match self {
            Self::ChargeAttack => "VexChargeAttackGoal",
            Self::RandomMove => "VexRandomMoveGoal",
            Self::CopyOwnerTarget(_) => "VexCopyOwnerTargetGoal",
        }
    }

    /// `canUse`.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::ChargeAttack => {
                let Some(target) = cx.mob.target() else {
                    return false;
                };
                let Some(facts) = cx.mob.living(target) else {
                    return false;
                };
                if !facts.alive
                    || cx.moves.has_wanted()
                    || cx.mob.e().next_int(reduced_tick_delay(7)) != 0
                {
                    return false;
                }
                let pos = cx.mob.base().pos;
                let (dx, dy, dz) = (
                    pos.x - facts.pos.x,
                    pos.y - facts.pos.y,
                    pos.z - facts.pos.z,
                );
                dx * dx + dy * dy + dz * dz > 4.0
            }
            Self::RandomMove => {
                !cx.moves.has_wanted() && cx.mob.e().next_int(reduced_tick_delay(7)) == 0
            }
            Self::CopyOwnerTarget(base) => {
                let Some(owner) = owner_of(cx.mob) else {
                    return false;
                };
                let Some(target) = target_of(cx.mob, owner) else {
                    return false;
                };
                let Some(facts) = cx.mob.living(target) else {
                    return false;
                };
                let conditions = TargetingConditions::non_combat()
                    .ignore_line_of_sight()
                    .ignore_invisibility_testing();
                base.can_attack(cx, &facts, &conditions)
            }
        }
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::ChargeAttack => {
                cx.moves.has_wanted()
                    && is_charging(cx.mob)
                    && cx
                        .mob
                        .target()
                        .and_then(|target| cx.mob.living(target))
                        .is_some_and(|facts| facts.alive)
            }
            Self::RandomMove => false,
            Self::CopyOwnerTarget(base) => base.can_continue(cx),
        }
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::ChargeAttack => {
                if let Some(facts) = cx.mob.target().and_then(|target| cx.mob.living(target)) {
                    let eyes = facts.eye_pos;
                    cx.moves.set_wanted_position(eyes.x, eyes.y, eyes.z, 1.0);
                }
                set_charging(cx.mob, true);
                if let Some(sound) = sound_id("minecraft:entity.vex.charge") {
                    cx.mob.sound(sound, 1.0, 1.0);
                }
            }
            Self::RandomMove => {}
            Self::CopyOwnerTarget(base) => {
                let target = owner_of(cx.mob).and_then(|owner| target_of(cx.mob, owner));
                cx.mob
                    .set_target(target, crate::hooks::TargetReason::OwnerAttackedTarget);
                base.start();
            }
        }
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::ChargeAttack => set_charging(cx.mob, false),
            Self::RandomMove => {}
            Self::CopyOwnerTarget(base) => base.stop(cx),
        }
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::ChargeAttack => {
                let Some(target) = cx.mob.target() else {
                    return;
                };
                let Some(facts) = cx.mob.living(target) else {
                    return;
                };
                let mine = cx.mob.base().bounding_box();
                let theirs = facts.bounding_box;
                let touching = mine[0] < theirs[3]
                    && mine[3] > theirs[0]
                    && mine[1] < theirs[4]
                    && mine[4] > theirs[1]
                    && mine[2] < theirs[5]
                    && mine[5] > theirs[2];
                if touching {
                    super::super::attack::do_hurt_target(cx.mob, target);
                    set_charging(cx.mob, false);
                } else {
                    let pos = cx.mob.base().pos;
                    let (dx, dy, dz) = (
                        pos.x - facts.pos.x,
                        pos.y - facts.pos.y,
                        pos.z - facts.pos.z,
                    );
                    if dx * dx + dy * dy + dz * dz < 9.0 {
                        let eyes = facts.eye_pos;
                        cx.moves.set_wanted_position(eyes.x, eyes.y, eyes.z, 1.0);
                    }
                }
            }
            Self::RandomMove => {
                let origin = match &cx.mob.mob().species {
                    super::super::species::Species::Vex(data) => data.bound_origin,
                    _ => None,
                }
                .unwrap_or_else(|| cx.mob.base().block_pos());
                for _ in 0..3 {
                    let dx = cx.mob.e().next_int(15) - 7;
                    let dy = cx.mob.e().next_int(11) - 5;
                    let dz = cx.mob.e().next_int(15) - 7;
                    let test = BlockPos::new(origin.x + dx, origin.y + dy, origin.z + dz);
                    let empty = cx
                        .mob
                        .world
                        .state_if_loaded(test)
                        .is_some_and(crate::blocks::families::state::is_air);
                    if empty {
                        let (x, y, z) = (
                            f64::from(test.x) + 0.5,
                            f64::from(test.y) + 0.5,
                            f64::from(test.z) + 0.5,
                        );
                        cx.moves.set_wanted_position(x, y, z, 0.25);
                        if cx.mob.target().is_none() {
                            cx.look.set_look_at(x, y, z, 180.0, 20.0);
                        }
                        break;
                    }
                }
            }
            Self::CopyOwnerTarget(_) => {}
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        matches!(self, Self::ChargeAttack)
    }
}
