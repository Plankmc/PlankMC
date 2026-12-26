//! `minecraft:silverfish` (M11c1 SP): the stone pest.
//!
//! **Goals** ([`register_goals`], insertion order): float 1, climb on top of powder snow 1,
//! wake friends 3, melee 1.0 (4), merge with stone 5 (a stroll of interval 10); targets: hurt
//! by (alerting others) 1, players 2.
//!
//! **Waking friends**: a hurt by an entity (or by `#always_triggers_silverfish`) starts a
//! 20-tick countdown (`lookForFriends`, kept in [`SilverfishData`]); at its end the infested
//! blocks within 10 x 5 x 10 are destroyed with drops (`mob_griefing`) or turned back to their
//! host, and each has a half chance to end the search ([`SilverfishGoal`]).
//!
//! **Merging**: with `mob_griefing`, an idle silverfish enters an infested-compatible block
//! next to it one time in ten; the block becomes its infested twin and the silverfish is
//! discarded at the end of that tick (vanilla discards it at once).
//!
//! **Spawning**: [`check_spawn_rules`] (any light, and no player within 5 blocks but for a
//! spawner); `getWalkTargetValue` is 10 above a compatible host block
//! ([`crate::entity::ai::goal::movement`]). Body rotation follows the yaw (`yBodyRot =
//! yRot`); the `setYBodyRot` override is not modelled.
use plank_items::{ItemId, ItemStack};
use plank_nbt::Compound;
use plank_types::Vec3;

use super::super::sounds::MobSoundSet;
use super::super::spawn::{Finalize, SpawnGroupData};
use super::super::species::Species;
use super::super::{Mob, MobCtx};
use super::zombie::sound;
use crate::blocks::families::state;
use crate::blocks::infested;
use crate::entity::EntityKind;
use crate::entity::EntityRef;
use crate::entity::RemovalReason;
use crate::entity::ai::brain::Brain;
use crate::entity::ai::control::{JumpControl, MoveControl};
use crate::entity::ai::goal::combat::{MeleeAttackGoal, MeleeKind};
use crate::entity::ai::goal::movement::{FloatGoal, RandomStrollGoal};
use crate::entity::ai::goal::reduced_tick_delay;
use crate::entity::ai::goal::target::{EntityClass, HurtByTargetGoal, NearestAttackableTargetGoal};
use crate::entity::ai::goal::{Flags, MOVE};
use crate::entity::ai::goal::{GoalKind, JUMP};
use crate::entity::ai::{AiCx, LivingFacts, MobAi};
use crate::entity::data::SynchedData;
use crate::entity::lightning::ThunderOutcome;
use crate::entity::mob::tick::type_tagged;
use crate::entity::physics::movement::Landing;
use crate::hooks::{Decision, EntityChangeBlock};
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::InteractionResult;
use crate::living::damage::{DamageSource, HurtOutcome};
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;
use plank_types::BlockPos;

/// `SilverfishWakeUpFriendsGoal.notifyHurt`'s `adjustedTickDelay(20)`.
const WAKE_UP_DELAY: i32 = 20;
/// The entity event of `Mob.spawnAnim`.
const SPAWN_ANIM_EVENT: i8 = 20;

/// `Silverfish`'s fields.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SilverfishData {
    /// `SilverfishWakeUpFriendsGoal.lookForFriends`: the ticks until the friends wake (0:
    /// not hurt). Not saved.
    pub look_for_friends: i32,
    /// The silverfish entered a block this tick and is discarded at its end. Not saved.
    pub merged: bool,
}

impl SilverfishData {
    /// `readAdditionalSaveData`'s species part (none yet).
    pub fn load(&mut self, nbt: &Compound) {
        let _ = nbt;
    }

    /// `addAdditionalSaveData`'s species part (none yet).
    pub fn save(&self, out: &mut Compound) {
        let _ = out;
    }
}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &[];

/// `Silverfish.registerGoals` (see the module documentation).
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    let _ = type_id;
    // The behaviour programme is a table: each entry is registered in
    // turn, so the priorities read top to bottom.
    let swim_goal = FloatGoal::new(&mut ai.navigation);
    let programme = [
        (1, GoalKind::Float(swim_goal)),
        (1, GoalKind::Silverfish(SilverfishGoal::ClimbOnPowderSnow)),
        (3, GoalKind::Silverfish(SilverfishGoal::WakeUpFriends)),
        (
            4,
            GoalKind::MeleeAttack(MeleeAttackGoal::new(MeleeKind::Plain, 1.0, false)),
        ),
        (
            5,
            GoalKind::Silverfish(SilverfishGoal::MergeWithStone(MergeWithStone::new())),
        ),
    ];
    for (priority, goal) in programme {
        ai.goals.add(priority, goal);
    }
    let retaliation = HurtByTargetGoal::new(Vec::new()).alert_others(Vec::new());
    let player_hunt = NearestAttackableTargetGoal::simple(EntityClass::Player, true);
    ai.targets.add(1, GoalKind::HurtByTarget(retaliation));
    ai.targets
        .add(2, GoalKind::NearestAttackableTarget(player_hunt));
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
    let _ = (pos, yaw);
    fin.generic(group);
}

/// The synched values the record decides.
pub fn sync_data(type_id: i32, data: &SilverfishData, synched: &mut SynchedData) {
    let _ = (type_id, data, synched);
}

/// `Silverfish.checkSilverfishSpawnRules`: the floor rule (`checkMobSpawnRules`) and, but for a
/// spawner, no player that affects spawning (alive, neither creative nor spectator) within 5
/// blocks of the block's centre.
pub fn check_spawn_rules(
    world: &dyn BlockWorld,
    type_id: i32,
    reason: crate::hooks::SpawnReason,
    pos: plank_types::BlockPos,
    l: &mut dyn crate::loot::random::RandomSource,
) -> bool {
    let _ = l;
    any_light_rule(world, type_id, reason, pos)
}

/// `checkAnyLightMonsterSpawnRules` and the nearby-player rule of the silverfish and the
/// endermite.
pub(crate) fn any_light_rule(
    world: &dyn BlockWorld,
    type_id: i32,
    reason: crate::hooks::SpawnReason,
    pos: plank_types::BlockPos,
) -> bool {
    let spawner = matches!(
        reason,
        crate::hooks::SpawnReason::Spawner | crate::hooks::SpawnReason::TrialSpawner
    );
    let below = plank_types::BlockPos::new(pos.x, pos.y - 1, pos.z);
    if !spawner && !super::zombie::valid_spawn_floor(world.state(below), type_id) {
        return false;
    }
    if spawner {
        return true;
    }
    let (x, y, z) = (
        f64::from(pos.x) + 0.5,
        f64::from(pos.y) + 0.5,
        f64::from(pos.z) + 0.5,
    );
    !world.players().iter().any(|player| {
        let (dx, dy, dz) = (player.feet.x - x, player.feet.y - y, player.feet.z - z);
        player.alive
            && !player.spectator
            && player.game_mode != plank_types::GameMode::Creative
            && dx * dx + dy * dy + dz * dz < 25.0
    })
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

/// `Silverfish.tick` before the living tick: `yBodyRot = getYRot()`.
pub fn pre_tick(cx: &mut MobCtx<'_>) -> bool {
    let yaw = cx.base().yaw;
    cx.mob_mut().mob.body.body_yaw = yaw;
    false
}

/// `Silverfish.tick` after the living tick: a silverfish that entered a block leaves.
pub fn post_tick(cx: &mut MobCtx<'_>) {
    let merged = matches!(&cx.mob().species, Species::Silverfish(data) if data.merged);
    if merged {
        super::super::remove_mob(cx.world, cx.id, RemovalReason::Discarded);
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

/// `Silverfish.hurtServer` before the living one: a hurt by an entity (or by
/// `#always_triggers_silverfish`) of a silverfish that is not invulnerable to it starts the
/// 20-tick wake-up countdown when it is not running.
pub fn before_hurt(
    world: &mut dyn BlockWorld,
    id: i32,
    source: &DamageSource,
    amount: f32,
) -> Option<HurtOutcome> {
    let _ = amount;
    let bypasses = source.is_tagged("minecraft:bypasses_invulnerability");
    let entity = world.context().entities.get_mut(id)?;
    if entity.base.invulnerable && !bypasses || entity.base.removal.is_some() {
        return None;
    }
    if source.causing.is_none() && !source.is_tagged("minecraft:always_triggers_silverfish") {
        return None;
    }
    let world_entity = world.context().entities.get_mut(id)?;
    if let EntityKind::Mob(mob) = &mut world_entity.kind
        && let Species::Silverfish(data) = &mut mob.species
        && data.look_for_friends == 0
    {
        data.look_for_friends = WAKE_UP_DELAY;
    }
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
        ambient: sound("minecraft:entity.silverfish.ambient"),
        hurt: sound("minecraft:entity.silverfish.hurt"),
        death: sound("minecraft:entity.silverfish.death"),
        step: sound("minecraft:entity.silverfish.step"),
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
#[derive(Debug, Clone, PartialEq)]
pub enum SilverfishGoal {
    /// `ClimbOnTopOfPowderSnowGoal`.
    ClimbOnPowderSnow,
    /// `SilverfishMergeWithStoneGoal`: a `RandomStrollGoal` (speed 1, interval 10) that
    /// sometimes enters a block instead.
    MergeWithStone(MergeWithStone),
    /// `SilverfishWakeUpFriendsGoal`; its `lookForFriends` is [`SilverfishData`]'s (the hurt
    /// sets it).
    WakeUpFriends,
}

/// `SilverfishMergeWithStoneGoal`'s fields.
#[derive(Debug, Clone, PartialEq)]
pub struct MergeWithStone {
    /// The `RandomStrollGoal` it extends.
    pub stroll: RandomStrollGoal,
    /// `selectedDirection`: the offset of the block it enters.
    pub direction: (i32, i32, i32),
    /// `doMerge`.
    pub do_merge: bool,
}

impl MergeWithStone {
    /// A fresh `SilverfishMergeWithStoneGoal`: a stroll of speed 1 and interval 10.
    pub const NEW: Self = Self {
        stroll: RandomStrollGoal {
            speed: 1.0,
            interval: 10,
            check_no_action_time: true,
            water_avoiding: false,
            probability: 0.001,
            force_trigger: false,
            wanted: Vec3::ZERO,
        },
        direction: (0, 0, 0),
        do_merge: false,
    };

    /// `new SilverfishMergeWithStoneGoal(silverfish)`.
    pub const fn new() -> Self {
        Self::NEW
    }

    /// The block `direction` away from the feet block (taken at half a block up).
    fn target(&self, cx: &AiCx<'_, '_>) -> BlockPos {
        let base = cx.mob.base();
        let at = crate::entity::ai::navigation::containing(Vec3::new(
            base.pos.x,
            base.pos.y + 0.5,
            base.pos.z,
        ));
        BlockPos::new(
            at.x + self.direction.0,
            at.y + self.direction.1,
            at.z + self.direction.2,
        )
    }
}

impl Default for MergeWithStone {
    fn default() -> Self {
        Self::new()
    }
}

/// `Direction.values()`: down, up, north, south, west, east (`Direction.getRandom` picks one
/// with `nextInt(6)`).
const DIRECTIONS: [(i32, i32, i32); 6] = [
    (0, -1, 0),
    (0, 1, 0),
    (0, 0, -1),
    (0, 0, 1),
    (-1, 0, 0),
    (1, 0, 0),
];

/// The offsets `0, 1, -1, 2, -2, ..., n, -n` of the wake-up loops
/// (`i = (i <= 0 ? 1 : 0) - i`).
fn spiral(n: i32) -> Vec<i32> {
    let mut out = vec![0];
    for i in 1..=n {
        out.push(i);
        out.push(-i);
    }
    out
}

impl SilverfishGoal {
    /// Every goal of the enum, in declaration order.
    pub const ALL: &'static [Self] = &[
        Self::ClimbOnPowderSnow,
        Self::MergeWithStone(MergeWithStone::NEW),
        Self::WakeUpFriends,
    ];

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        match self {
            Self::ClimbOnPowderSnow => JUMP,
            Self::MergeWithStone(_) => MOVE,
            Self::WakeUpFriends => 0,
        }
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        match self {
            Self::ClimbOnPowderSnow => "ClimbOnTopOfPowderSnowGoal",
            Self::MergeWithStone(_) => "SilverfishMergeWithStoneGoal",
            Self::WakeUpFriends => "SilverfishWakeUpFriendsGoal",
        }
    }

    /// `canUse`.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::ClimbOnPowderSnow => climb_can_use(cx),
            Self::WakeUpFriends => look_for_friends(cx.mob) > 0,
            Self::MergeWithStone(goal) => {
                if cx.mob.target().is_some() || !cx.nav.is_done() {
                    return false;
                }
                if cx.mob.rules().mob_griefing && cx.mob.e().next_int(reduced_tick_delay(10)) == 0 {
                    let pick = usize::try_from(cx.mob.e().next_int(6)).unwrap_or(0);
                    goal.direction = DIRECTIONS[pick.min(5)];
                    let at = goal.target(cx);
                    if infested::is_compatible_host(cx.mob.world.state(at)) {
                        goal.do_merge = true;
                        return true;
                    }
                }
                goal.do_merge = false;
                goal.stroll.can_use(cx)
            }
        }
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::MergeWithStone(goal) => !goal.do_merge && goal.stroll.can_continue(cx),
            _ => self.can_use(cx),
        }
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`: the merge enters the block.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        let Self::MergeWithStone(goal) = self else {
            return;
        };
        if !goal.do_merge {
            goal.stroll.start(cx);
            return;
        }
        let at = goal.target(cx);
        let state = cx.mob.world.state(at);
        let Some(infested) = infested::infested_by_host(state) else {
            return;
        };
        // Paper's `EntityChangeBlockEvent`: a cancel keeps the silverfish out.
        if !change_block(cx.mob, at, infested) {
            return;
        }
        cx.mob
            .set_block(at, infested, crate::world::flags::UpdateFlags::ALL);
        // `spawnAnim` then `discard`: the mob leaves at the end of its tick.
        cx.mob.entity_event(SPAWN_ANIM_EVENT);
        if let Species::Silverfish(data) = &mut cx.mob.mob_mut().species {
            data.merged = true;
        }
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        if let Self::MergeWithStone(goal) = self {
            goal.stroll.stop(cx);
        }
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::ClimbOnPowderSnow => cx.jump.jump(),
            Self::WakeUpFriends => wake_up_friends_tick(cx),
            Self::MergeWithStone(_) => {}
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        matches!(self, Self::ClimbOnPowderSnow)
    }
}

/// `ClimbOnTopOfPowderSnowGoal.canUse`: in powder snow (the inside pass's flag, this tick or
/// the last: the goal ticks before the move that sets it), of a type of
/// `#powder_snow_walkable_mobs`, with powder snow or no collision in the block above.
pub fn climb_can_use(cx: &mut AiCx<'_, '_>) -> bool {
    let feet = cx.mob.base().block_pos();
    let in_powder_snow = cx.mob.base().in_powder_snow || cx.mob.base().was_in_powder_snow;
    if !in_powder_snow || !type_tagged(cx.mob.type_id(), "minecraft:powder_snow_walkable_mobs") {
        return false;
    }
    let above = cx
        .mob
        .world
        .state(BlockPos::new(feet.x, feet.y + 1, feet.z));
    state::name(above) == "minecraft:powder_snow"
        || crate::blocks::support::collision_shape(above).is_empty()
}

/// `lookForFriends` of the silverfish in `cx`.
fn look_for_friends(cx: &MobCtx<'_>) -> i32 {
    match &cx.mob().species {
        Species::Silverfish(data) => data.look_for_friends,
        _ => 0,
    }
}

/// `SilverfishWakeUpFriendsGoal.tick`: the countdown, then the infested blocks around (the
/// loops in vanilla's order: y 0 to ±5, x and z 0 to ±10, each `0, 1, -1, 2, -2, ...`) are
/// destroyed with drops (`mob_griefing`) or restored to their host; after each one
/// `nextBoolean` of `E` may end the loop.
fn wake_up_friends_tick(cx: &mut AiCx<'_, '_>) {
    let left = look_for_friends(cx.mob) - 1;
    if let Species::Silverfish(data) = &mut cx.mob.mob_mut().species {
        data.look_for_friends = left;
    }
    if left > 0 {
        return;
    }
    let base = cx.mob.base().block_pos();
    let griefing = cx.mob.rules().mob_griefing;
    let me = cx.mob.id;
    for y in spiral(5) {
        for x in spiral(10) {
            for z in spiral(10) {
                let at = BlockPos::new(base.x + x, base.y + y, base.z + z);
                let state = cx.mob.world.state(at);
                if !infested::is_infested(state) {
                    continue;
                }
                let after = if griefing {
                    crate::world::fluid_block(state)
                } else {
                    infested::host_by_infested(state).unwrap_or(state)
                };
                if !change_block(cx.mob, at, after) {
                    continue;
                }
                if griefing {
                    crate::world::destroy_block(
                        cx.mob.world,
                        at,
                        true,
                        Some(me),
                        crate::world::flags::UPDATE_LIMIT,
                    );
                } else {
                    cx.mob
                        .set_block(at, after, crate::world::flags::UpdateFlags::ALL);
                }
                if cx.mob.e().next_boolean() {
                    return;
                }
            }
        }
    }
}

/// Paper's `EntityChangeBlockEvent` (`entity.change_block`): whether the change goes ahead.
fn change_block(cx: &mut MobCtx<'_>, pos: BlockPos, to: u16) -> bool {
    let hooks = cx.hooks();
    let scope = cx.world.context_ref().hook_scope();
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
