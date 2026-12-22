//! `minecraft:vindicator` (M11c1 IP): an illager with an iron axe.
//!
//! - **Goals** (insertion order): the raider goals, float 0, avoid creakings 1, break doors 2
//!   (a `BreakDoorGoal` only in a raid, after a 1-in-5 draw), open doors 3 (raids only), hold
//!   ground 4 (hostile radius 10), melee 5 (speed 1); targets: hurt by (ignoring raiders,
//!   alerting the others) 1, players 2, villagers 3, iron golems 3 (all must see), then
//!   Johnny's 4; then stroll 0.6 8, look at players within 3 (always) 9, look at mobs within 8
//!   10.
//! - **Johnny** (`Johnny`, saved only when set): the Johnny goal targets any attackable living
//!   entity it can see and reach (no interval) and resets the no-action time when it starts.
//!   A load reads the `Johnny` key after the custom name (so a saved `CustomName` of "Johnny"
//!   alone does not set it); a later rename to "Johnny" (a name tag) sets it, and it is never
//!   cleared.
//! - **`finalizeSpawn`**: the raider part and `Mob`'s first, then doors may open, the iron axe
//!   (no raid) and the enchantment rolls.
//! - **`customServerAiStep`**: a ground navigation may open doors only in a raided village
//!   (an active raid within 96 blocks).

use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ItemId, ItemStack};
use plank_nbt::Compound;
use plank_types::Vec3;

use super::super::sounds::{MobSoundSet, sound_id};
use super::super::spawn::{Finalize, SpawnGroupData};
use super::super::species::RaiderData;
use super::super::{Mob, MobCtx};
use crate::entity::EntityRef;
use crate::entity::ai::brain::Brain;
use crate::entity::ai::control::{JumpControl, MoveControl};
use crate::entity::ai::goal::combat::{MeleeAttackGoal, MeleeKind};
use crate::entity::ai::goal::door::{BreakDoorGoal, OpenDoorGoal};
use crate::entity::ai::goal::look::LookAtPlayerGoal;
use crate::entity::ai::goal::movement::RandomStrollGoal;
use crate::entity::ai::goal::raider::{RaiderGoal, register_raider_goals};
use crate::entity::ai::goal::reduced_tick_delay;
use crate::entity::ai::goal::target::{EntityClass, NearestAttackableTargetGoal, TargetSelector};
use crate::entity::ai::goal::{Flags, GoalKind, MOVE, TARGET};
use crate::entity::ai::{AiCx, LivingFacts, MobAi, Navigator};
use crate::entity::data::SynchedData;
use crate::entity::lightning::ThunderOutcome;
use crate::entity::physics::movement::Landing;
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::InteractionResult;
use crate::living::damage::{DamageSource, HurtOutcome};
use crate::util::java_random::JavaRandom;
use crate::village::raid_raider::has_active_raid;
use crate::world::BlockWorld;

/// `Vindicator`'s fields.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct VindicatorData {
    /// The `PatrollingMonster` and `Raider` fields.
    pub raider: RaiderData,
    /// `isJohnny` (`Johnny`).
    pub johnny: bool,
}

impl VindicatorData {
    /// `readAdditionalSaveData`: the raider fields, then `Johnny`.
    pub fn load(&mut self, nbt: &Compound) {
        self.raider.load(nbt);
        self.johnny = nbt.boolean("Johnny").unwrap_or(false);
    }

    /// `addAdditionalSaveData`: the raider fields, then `Johnny` when set.
    pub fn save(&self, out: &mut Compound) {
        self.raider.save(out);
        if self.johnny {
            out.insert("Johnny", true);
        }
    }
}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &["Johnny"];

/// `Vindicator.setCustomName`: a name whose plain text is exactly "Johnny" sets the Johnny
/// flag, which is never cleared (not even by a later rename).
pub fn set_custom_name(data: &mut VindicatorData, name: &plank_types::TextComponent) {
    if !data.johnny && name.to_plain_string() == "Johnny" {
        data.johnny = true;
    }
}

/// `registerGoals` (or the brain of a brain mob).
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    let _ = type_id;
    register_raider_goals(ai);
    super::pillager::register_illager_goals(ai);
    let goals = &mut ai.goals;
    goals.add(
        2,
        GoalKind::Vindicator(VindicatorGoal::BreakDoor(BreakDoorGoal::new(
            DOOR_DIFFICULTIES,
        ))),
    );
    goals.add(
        3,
        GoalKind::Raider(RaiderGoal::RaiderOpenDoor(OpenDoorGoal::new(false))),
    );
    super::pillager::hold_ground(ai, 4);
    ai.goals.add(
        5,
        GoalKind::MeleeAttack(MeleeAttackGoal::new(MeleeKind::Plain, 1.0, false)),
    );
    super::pillager::register_illager_targets(ai, true);
    ai.targets.add(
        4,
        GoalKind::Vindicator(VindicatorGoal::JohnnyAttack(Some(Box::new(johnny_goal())))),
    );
    let goals = &mut ai.goals;
    goals.add(8, GoalKind::RandomStroll(RandomStrollGoal::new(0.6)));
    goals.add(
        9,
        GoalKind::LookAtPlayer(LookAtPlayerGoal::with(EntityClass::Player, 3.0, 1.0, false)),
    );
    goals.add(
        10,
        GoalKind::LookAtPlayer(LookAtPlayerGoal::new(EntityClass::Mob, 8.0)),
    );
}

/// `new NearestAttackableTargetGoal(mob, LivingEntity.class, 0, true, true, attackable)`.
fn johnny_goal() -> NearestAttackableTargetGoal {
    NearestAttackableTargetGoal::new(
        EntityClass::Living,
        0,
        true,
        true,
        TargetSelector::Attackable,
    )
}

/// The constructor's species draws from `E` after the goals.
pub fn constructor_draws(ai: &mut MobAi, e: &mut JavaRandom) {
    let _ = (ai, e);
}

/// `finalizeSpawn`: the generic finalize until the kind has its own.
pub(crate) fn finalize(
    fin: &mut Finalize<'_, '_>,
    group: &mut SpawnGroupData,
    pos: Vec3,
    yaw: f32,
) {
    let _ = (group, pos, yaw);
    super::illager::raider_finalize(fin, true);
    fin.mob_part();
    if let Some(ai) = fin.mob.ai.as_deref_mut() {
        ai.navigation.set_can_open_doors(true);
    }
    fin.equip(EquipmentSlot::Mainhand, "minecraft:iron_axe");
    fin.enchantment_rolls();
}

/// The synched values the record decides.
pub fn sync_data(type_id: i32, data: &VindicatorData, synched: &mut SynchedData) {
    let _ = (type_id, data, synched);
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
#[allow(
    clippy::needless_pass_by_value,
    reason = "the kinds' shared hook signature"
)]
pub fn custom_server_ai_step(cx: &mut AiCx<'_, '_>, brain: Option<&mut Brain>) {
    let _ = brain;
    // `Vindicator.customServerAiStep`: a ground navigation may open doors only in a raided
    // village (`level.isRaided(pos)`: an active raid within 96 blocks).
    if !cx.mob.mob().mob.no_ai && cx.nav.is_ground() {
        let pos = cx.mob.base().block_pos();
        let raided =
            crate::village::raid_raider::nearby_active_raid(&mut *cx.mob.world, pos).is_some();
        cx.nav.set_can_open_doors(raided);
    }
}

/// The species part of `aiStep` before `LivingEntity.aiStep`: `Raider.updateNoActionTime`.
pub fn pre_ai_step(cx: &mut MobCtx<'_>) {
    super::illager::raider_no_action_time(cx);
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
        ambient: sound_id("minecraft:entity.vindicator.ambient"),
        hurt: sound_id("minecraft:entity.vindicator.hurt"),
        death: sound_id("minecraft:entity.vindicator.death"),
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
    let _ = (cx, moves, jump, nav_done);
    false
}

/// `isFood`.
pub fn is_food(item: ItemId) -> bool {
    let _ = item;
    false
}

/// `canAttack(target)`: `AbstractIllager`'s.
pub fn can_attack(cx: &MobCtx<'_>, target: &LivingFacts) -> bool {
    super::illager::can_attack(cx, target)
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

/// `Vindicator.DOOR_BREAKING_PREDICATE`: normal or hard (Paper's configurable
/// `door-breaking-difficulty` list defaults to the predicate's difficulties). The difficulty
/// ids are peaceful 0, easy 1, normal 2, hard 3 (hardcore is hard).
pub const DOOR_DIFFICULTIES: u8 = (1 << 2) | (1 << 3);

/// The vindicator's own goals.
#[derive(Debug, Clone, PartialEq)]
pub enum VindicatorGoal {
    /// `VindicatorBreakDoorGoal`: a `BreakDoorGoal` (the 6-second argument is below the
    /// 240-tick default, `getDoorBreakTime` being `max(240, doorBreakTime)`) that needs an
    /// active raid (checked before the `nextInt(reducedTickDelay(10))` draw, which comes
    /// before the door search) and resets the no-action time when it starts.
    BreakDoor(BreakDoorGoal),
    /// `VindicatorJohnnyAttackGoal` (`None` only in [`Self::ALL`]; registered with its goal).
    JohnnyAttack(Option<Box<NearestAttackableTargetGoal>>),
}

/// Whether the mob in `cx` is a Johnny vindicator.
fn is_johnny(cx: &AiCx<'_, '_>) -> bool {
    matches!(&cx.mob.mob().species, crate::entity::mob::species::Species::Vindicator(data) if data.johnny)
}

impl VindicatorGoal {
    /// Every goal of the enum, in declaration order.
    pub const ALL: &'static [Self] = &[
        Self::BreakDoor(BreakDoorGoal::new(DOOR_DIFFICULTIES)),
        Self::JohnnyAttack(None),
    ];

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        match self {
            Self::BreakDoor(_) => MOVE,
            Self::JohnnyAttack(_) => TARGET,
        }
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        match self {
            Self::BreakDoor(_) => "VindicatorBreakDoorGoal",
            Self::JohnnyAttack(_) => "VindicatorJohnnyAttackGoal",
        }
    }

    /// `canUse`: the raid gate, then the 1-in-5 draw, then the shared break rules.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::BreakDoor(goal) => {
                if !has_active_raid(cx.mob.world.as_dyn(), cx.mob.base().uuid) {
                    return false;
                }
                if cx.mob.e().next_int(reduced_tick_delay(10)) != 0 {
                    return false;
                }
                goal.can_use(cx)
            }
            Self::JohnnyAttack(goal) => {
                is_johnny(cx)
                    && goal
                        .get_or_insert_with(|| Box::new(johnny_goal()))
                        .can_use(cx)
            }
        }
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::BreakDoor(goal) => {
                has_active_raid(cx.mob.world.as_dyn(), cx.mob.base().uuid) && goal.can_continue(cx)
            }
            Self::JohnnyAttack(None) => false,
            Self::JohnnyAttack(Some(goal)) => goal.can_continue(cx),
        }
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        let _ = self;
        true
    }

    /// `start`: the break goal's, then the no-action time reset; Johnny's resets it too.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::BreakDoor(goal) => {
                goal.start(cx);
                if cx.mob.entity().is_some() {
                    cx.mob.mob_mut().mob.body.no_action_time = 0;
                }
            }
            Self::JohnnyAttack(Some(goal)) => {
                goal.start(cx);
                if cx.mob.entity().is_some() {
                    cx.mob.mob_mut().mob.body.no_action_time = 0;
                }
            }
            Self::JohnnyAttack(None) => {}
        }
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::BreakDoor(goal) => goal.stop(cx),
            Self::JohnnyAttack(Some(goal)) => goal.stop(cx),
            Self::JohnnyAttack(None) => {}
        }
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::BreakDoor(goal) => goal.tick(cx),
            Self::JohnnyAttack(Some(goal)) => goal.tick(cx),
            Self::JohnnyAttack(None) => {}
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        match self {
            Self::BreakDoor(goal) => goal.requires_update_every_tick(),
            Self::JohnnyAttack(_) => false,
        }
    }
}
