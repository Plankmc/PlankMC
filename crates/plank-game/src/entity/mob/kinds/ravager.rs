//! `minecraft:ravager` (M11c1 IP): the raiders' beast.
//!
//! - **Goals** (insertion order): the raider goals, float 0, melee 4 (speed 1, follows unseen
//!   targets), water-avoiding stroll 0.4 5, look at players within 6 6, look at mobs within 8
//!   10; targets: hurt by (ignoring raiders, alerting the others) 2, players 3, villagers that
//!   are not babies 4, iron golems 4 (all must see). Leaves cost nothing to path through.
//! - **`aiStep`** ([`ai_step`], after `Mob.aiStep`): an immobile ravager's base speed is 0,
//!   otherwise it eases towards 0.35 with a target and 0.3 without (`lerp(0.1)`). A ravager
//!   that collided sideways with `mob_griefing` on destroys the leaves in its box grown by
//!   0.2 (each through Paper's `entity.change_block`, dropping them); when none broke it jumps
//!   from the ground (Paper's `entity.jump`). Then the roar counts down (the roar at 10), the
//!   attack counts down, and a stun counts down (`E.nextInt(6) == 0` draws two doubles for a
//!   particle the server does not send) and at its end it plays `entity.ravager.roar` and
//!   roars 20 ticks later.
//! - **Immobile** ([`is_immobile`]) while attacking, stunned or roaring: `LivingEntity.aiStep`
//!   skips its AI step.
//! - **The attack** ([`before_hurt_target`]): 10 attack ticks, entity event 4 and
//!   `entity.ravager.attack` before the melee hit; its attack box is shrunk by 0.05 sideways.
//! - **A shield** ([`blocked_by_item`], `blockedByItem`, not while roaring):
//!   `E.nextDouble() < 0.5` stuns it for 40 ticks (`entity.ravager.stunned`, entity event 39)
//!   and the defender and the ravager push each other apart; otherwise the defender is thrown
//!   back strongly.
//! - **The roar** ([`roar`]): every living entity but ravagers (and armor stands without
//!   `mob_griefing`) in its box grown by 4 takes 6 `mob_attack` damage unless it is an
//!   illager, and is thrown back unless it is a player; then entity event 69.
//! - **NBT**: `AttackTick`, `StunTick`, `RoarTick`. It never leads a patrol; 20 experience.
//!
//! Known differences: the ravager's control flags while a non-raider mob rides it
//! (`updateControlFlags`) are not modelled (no mob rides it outside raids), nor is the game
//! event of the roar.

use plank_items::{ItemId, ItemStack};
use plank_nbt::Compound;
use plank_types::{BlockPos, Vec3};

use super::super::sounds::{MobSoundSet, sound_id};
use super::super::spawn::{Finalize, SpawnGroupData};
use super::super::species::{RaiderData, Species};
use super::super::{Mob, MobCtx};
use crate::entity::EntityRef;
use crate::entity::ai::brain::Brain;
use crate::entity::ai::control::{JumpControl, MoveControl};
use crate::entity::ai::goal::GoalKind;
use crate::entity::ai::goal::combat::{MeleeAttackGoal, MeleeKind};
use crate::entity::ai::goal::look::LookAtPlayerGoal;
use crate::entity::ai::goal::movement::{FloatGoal, RandomStrollGoal};
use crate::entity::ai::goal::raider::register_raider_goals;
use crate::entity::ai::goal::target::{
    EntityClass, HurtByTargetGoal, NearestAttackableTargetGoal, TargetSelector,
};
use crate::entity::ai::path::types::PathType;
use crate::entity::ai::{AiCx, LivingFacts, MobAi};
use crate::entity::data::SynchedData;
use crate::entity::lightning::ThunderOutcome;
use crate::entity::physics::movement::Landing;
use crate::entity::players::{NoPlayers, PlayerChange};
use crate::hooks::{Decision, EntityChangeBlock, EntityJump};
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::InteractionResult;
use crate::living::LivingCtx;
use crate::living::damage::{DamageSource, HurtOutcome};
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;
use crate::world::game_event::GameEvent;

/// `Ravager`'s fields.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RavagerData {
    /// The `PatrollingMonster` and `Raider` fields.
    pub raider: RaiderData,
    /// `attackTick` (`AttackTick`).
    pub attack_tick: i32,
    /// `stunnedTick` (`StunTick`).
    pub stunned_tick: i32,
    /// `roarTick` (`RoarTick`).
    pub roar_tick: i32,
}

impl RavagerData {
    /// `readAdditionalSaveData`: the raider fields, then the three timers.
    pub fn load(&mut self, nbt: &Compound) {
        self.raider.load(nbt);
        self.attack_tick = nbt.int("AttackTick").unwrap_or(0);
        self.stunned_tick = nbt.int("StunTick").unwrap_or(0);
        self.roar_tick = nbt.int("RoarTick").unwrap_or(0);
    }

    /// `addAdditionalSaveData`: the raider fields, then the three timers.
    pub fn save(&self, out: &mut Compound) {
        self.raider.save(out);
        out.insert("AttackTick", self.attack_tick);
        out.insert("StunTick", self.stunned_tick);
        out.insert("RoarTick", self.roar_tick);
    }
}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &["AttackTick", "StunTick", "RoarTick"];

/// `registerGoals` (or the brain of a brain mob).
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    let _ = type_id;
    ai.navigation.set_malus(PathType::Leaves, 0.0);
    register_raider_goals(ai);
    let float = FloatGoal::new(&mut ai.navigation);
    let goals = &mut ai.goals;
    goals.add(0, GoalKind::Float(float));
    goals.add(
        4,
        GoalKind::MeleeAttack(MeleeAttackGoal::new(MeleeKind::Plain, 1.0, true)),
    );
    goals.add(
        5,
        GoalKind::RandomStroll(RandomStrollGoal::water_avoiding(0.4)),
    );
    goals.add(
        6,
        GoalKind::LookAtPlayer(LookAtPlayerGoal::new(EntityClass::Player, 6.0)),
    );
    goals.add(
        10,
        GoalKind::LookAtPlayer(LookAtPlayerGoal::new(EntityClass::Mob, 8.0)),
    );
    let targets = &mut ai.targets;
    targets.add(
        2,
        GoalKind::HurtByTarget(
            HurtByTargetGoal::new(vec![EntityClass::Raider]).alert_others(Vec::new()),
        ),
    );
    targets.add(
        3,
        GoalKind::NearestAttackableTarget(NearestAttackableTargetGoal::simple(
            EntityClass::Player,
            true,
        )),
    );
    targets.add(
        4,
        GoalKind::NearestAttackableTarget(NearestAttackableTargetGoal::new(
            EntityClass::AbstractVillager,
            10,
            true,
            false,
            TargetSelector::NotBaby,
        )),
    );
    targets.add(
        4,
        GoalKind::NearestAttackableTarget(NearestAttackableTargetGoal::simple(
            EntityClass::IronGolem,
            true,
        )),
    );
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
    super::illager::raider_finalize(fin, false);
    fin.mob_part();
}

/// The synched values the record decides.
pub fn sync_data(type_id: i32, data: &RavagerData, synched: &mut SynchedData) {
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
pub fn custom_server_ai_step(cx: &mut AiCx<'_, '_>, brain: Option<&mut Brain>) {
    let _ = (cx, brain);
}

/// The species part of `aiStep` before `LivingEntity.aiStep`: `Raider.updateNoActionTime`.
pub fn pre_ai_step(cx: &mut MobCtx<'_>) {
    super::illager::raider_no_action_time(cx);
}

/// `minecraft:movement_speed`.
const RAVAGER_SPEED_ATTRIBUTE: &str = "minecraft:movement_speed";

/// The ravager fields of the mob in `cx`.
fn data(cx: &MobCtx<'_>) -> RavagerData {
    match &cx.mob().species {
        Species::Ravager(data) => data.clone(),
        _ => RavagerData::default(),
    }
}

/// The ravager fields of the mob in `cx`, mutable.
fn data_mut<'a>(cx: &'a mut MobCtx<'_>) -> Option<&'a mut RavagerData> {
    match &mut cx.mob_mut().species {
        Species::Ravager(data) => Some(data),
        _ => None,
    }
}

/// `Ravager.isImmobile`: dead or dying (the caller's), attacking, stunned or roaring.
pub fn is_immobile(species: &Species) -> bool {
    matches!(species, Species::Ravager(data)
        if data.attack_tick > 0 || data.stunned_tick > 0 || data.roar_tick > 0)
}

/// `Ravager.aiStep`'s own part (see the module documentation).
pub fn ai_step(cx: &mut MobCtx<'_>) {
    if !cx.is_alive() {
        return;
    }
    let immobile = cx.mob().living.is_dead_or_dying() || is_immobile(&cx.mob().species);
    let attributes = &cx.mob().living.attributes;
    let base = attributes.base(RAVAGER_SPEED_ATTRIBUTE);
    let speed = if immobile {
        0.0
    } else {
        let max = if cx.target().is_some() { 0.35 } else { 0.3 };
        base + 0.1 * (max - base)
    };
    cx.mob_mut()
        .living
        .attributes
        .set_base(RAVAGER_SPEED_ATTRIBUTE, speed);
    if cx.base().horizontal_collision && cx.rules().mob_griefing {
        break_leaves(cx);
        if cx.entity().is_none() {
            return;
        }
    }
    let mut ravager = data(cx);
    let mut roar_now = false;
    if ravager.roar_tick > 0 {
        ravager.roar_tick -= 1;
        roar_now = ravager.roar_tick == 10;
    }
    if ravager.attack_tick > 0 {
        ravager.attack_tick -= 1;
    }
    let mut stun_over = false;
    if ravager.stunned_tick > 0 {
        ravager.stunned_tick -= 1;
        // `stunEffect`: the particle's two offsets (the server sends nothing).
        if cx.e().next_int(6) == 0 {
            let _ = cx.e().next_double();
            let _ = cx.e().next_double();
        }
        stun_over = ravager.stunned_tick == 0;
        if stun_over {
            ravager.roar_tick = 20;
        }
    }
    if let Some(stored) = data_mut(cx) {
        stored.roar_tick = ravager.roar_tick;
        stored.attack_tick = ravager.attack_tick;
        stored.stunned_tick = ravager.stunned_tick;
    }
    if roar_now {
        roar(cx);
    }
    if stun_over && cx.entity().is_some() {
        play(cx, "minecraft:entity.ravager.roar");
    }
}

/// Plays `name` at the ravager (volume 1, pitch 1).
fn play(cx: &mut MobCtx<'_>, name: &str) {
    if let Some(sound) = sound_id(name) {
        cx.sound(sound, 1.0, 1.0);
    }
}

/// The leaves in the box grown by 0.2 broken (with drops), then the jump when none broke.
fn break_leaves(cx: &mut MobCtx<'_>) {
    let id = cx.id;
    let aabb = crate::entity::ai::goal::target::inflate(cx.base().bounding_box(), 0.2, 0.2, 0.2);
    #[allow(
        clippy::cast_possible_truncation,
        reason = "Mth.floor of block coordinates"
    )]
    let (min, max) = (
        BlockPos::new(
            aabb[0].floor() as i32,
            aabb[1].floor() as i32,
            aabb[2].floor() as i32,
        ),
        BlockPos::new(
            aabb[3].floor() as i32,
            aabb[4].floor() as i32,
            aabb[5].floor() as i32,
        ),
    );
    let mut destroyed = false;
    for z in min.z..=max.z {
        for y in min.y..=max.y {
            for x in min.x..=max.x {
                let pos = BlockPos::new(x, y, z);
                let state = cx.world.state(pos);
                if !crate::blocks::families::state::name(state).ends_with("_leaves") {
                    continue;
                }
                let to = crate::world::fluid_block(state);
                if !change_allowed(cx, pos, to) {
                    continue;
                }
                destroyed |= crate::world::destroy_block(
                    cx.world,
                    pos,
                    true,
                    Some(id),
                    crate::world::flags::UPDATE_LIMIT,
                );
            }
        }
    }
    if !destroyed && cx.entity().is_some() && cx.base().on_ground {
        let decision = {
            let context = cx.world.context_ref();
            context
                .hooks
                .ask(|hooks| hooks.entity_jump(context.hook_scope(), &EntityJump { entity: id }))
        };
        if matches!(decision, Decision::Cancel) {
            cx.mob_mut().mob.body.jumping = false;
        } else {
            crate::entity::mob::tick::jump_from_ground(cx.world, id, None);
        }
    }
}

/// Paper's `callEntityChangeBlockEvent(ravager, pos, to)`: whether the change happens.
fn change_allowed(cx: &mut MobCtx<'_>, pos: BlockPos, to: u16) -> bool {
    let event = EntityChangeBlock {
        entity: cx.id,
        pos,
        to,
        cancelled: false,
    };
    let hooks = cx.hooks();
    let scope = cx.world.context_ref().hook_scope();
    match hooks.ask(|hooks| hooks.entity_change_block(scope, &event)) {
        Decision::Allow => true,
        Decision::Cancel => false,
        Decision::Modify(allowed) => allowed,
    }
}

/// `strongKnockback(entity)` from the ravager at `from`: the push away on the ground plane,
/// `4 / max(d², 0.001)` per unit of offset, and 0.2 up.
fn strong_knockback(from: Vec3, to: Vec3) -> Vec3 {
    let (dx, dz) = (to.x - from.x, to.z - from.z);
    let dd = (dx * dx + dz * dz).max(0.001);
    Vec3::new(dx / dd * 4.0, 0.2, dz / dd * 4.0)
}

/// `Entity.push(x, y, z)` of `target`: its motion grows and needs a sync.
fn push(cx: &mut MobCtx<'_>, target: EntityRef, by: Vec3) {
    match target {
        EntityRef::Player(player) => {
            cx.players
                .apply(&mut *cx.world, player, PlayerChange::Push(by));
        }
        EntityRef::Stored(id) => push_stored(cx.world, id, by),
    }
}

/// `Entity.push(x, y, z)` of the stored entity `id`.
fn push_stored(world: &mut dyn BlockWorld, id: i32, by: Vec3) {
    if let Some(entity) = world.context().entities.get_mut(id) {
        let base = &mut entity.base;
        base.motion = Vec3::new(
            base.motion.x + by.x,
            base.motion.y + by.y,
            base.motion.z + by.z,
        );
        base.needs_sync = true;
    }
}

/// The roar (see the module documentation).
pub fn roar(cx: &mut MobCtx<'_>) {
    if !cx.is_alive() {
        return;
    }
    let griefing = cx.rules().mob_griefing;
    let me = EntityRef::Stored(cx.id);
    let from = cx.base().pos;
    let aabb = crate::entity::ai::goal::target::inflate(cx.base().bounding_box(), 4.0, 4.0, 4.0);
    let victims = cx.living_in(&aabb, &mut |facts| {
        let name = crate::entity::types::type_name(facts.type_id);
        facts.entity != me
            && facts.alive
            && name != Some("minecraft:ravager")
            && (griefing || name != Some("minecraft:armor_stand"))
    });
    for victim in victims {
        let illager = matches!(
            crate::entity::types::type_name(victim.type_id),
            Some(
                "minecraft:pillager"
                    | "minecraft:vindicator"
                    | "minecraft:evoker"
                    | "minecraft:illusioner"
            )
        );
        if !illager {
            let mut source = DamageSource::of("minecraft:mob_attack");
            source.direct = Some(me);
            source.causing = Some(me);
            let _ = cx.hurt(victim.entity, &source, 6.0);
            if cx.entity().is_none() {
                return;
            }
        }
        if !victim.is_player {
            let at = cx
                .living(victim.entity)
                .map_or(victim.pos, |facts| facts.pos);
            push(cx, victim.entity, strong_knockback(from, at));
        }
    }
    cx.game_event(GameEvent::ENTITY_ACTION);
    cx.entity_event(69);
}

/// `Ravager.doHurtTarget`'s part before `Mob.doHurtTarget`: 10 attack ticks, entity event 4
/// and the attack sound.
pub fn before_hurt_target(cx: &mut MobCtx<'_>) {
    let Some(data) = data_mut(cx) else {
        return;
    };
    data.attack_tick = 10;
    cx.entity_event(4);
    play(cx, "minecraft:entity.ravager.attack");
}

/// Whether the stored entity `id` is a ravager.
pub fn is_ravager(world: &dyn BlockWorld, id: i32) -> bool {
    matches!(
        world.context_ref().entities.get(id).map(|e| &e.kind),
        Some(crate::entity::EntityKind::Mob(mob)) if matches!(mob.species, Species::Ravager(_))
    )
}

/// `Ravager.blockedByItem(defender)`: the ravager `ravager`'s hit was blocked by the shield of
/// the living entity behind `defender` (see the module documentation).
pub fn blocked_by_item(defender: &mut dyn LivingCtx, ravager: i32) {
    let defender_pos = defender.position();
    let world = defender.world();
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world,
        players: &mut players,
        id: ravager,
    };
    if cx.entity().is_none() || data(&cx).roar_tick != 0 {
        return;
    }
    let ravager_pos = cx.base().pos;
    if cx.e().next_double() < 0.5 {
        if let Some(data) = data_mut(&mut cx) {
            data.stunned_tick = 40;
        }
        play(&mut cx, "minecraft:entity.ravager.stunned");
        cx.entity_event(39);
        // `defender.push(ravager)`: the two push each other apart.
        let (mut dx, mut dz) = (
            ravager_pos.x - defender_pos.x,
            ravager_pos.z - defender_pos.z,
        );
        let mut dd = dx.abs().max(dz.abs());
        if dd >= f64::from(0.01_f32) {
            dd = dd.sqrt();
            dx /= dd;
            dz /= dd;
            let pow = (1.0 / dd).min(1.0);
            dx = dx * pow * f64::from(0.05_f32);
            dz = dz * pow * f64::from(0.05_f32);
            push_stored(cx.world, ravager, Vec3::new(dx, 0.0, dz));
            let motion = defender.motion();
            defender.set_motion(Vec3::new(motion.x - dx, motion.y, motion.z - dz));
        }
    } else {
        let by = strong_knockback(ravager_pos, defender_pos);
        let motion = defender.motion();
        defender.set_motion(Vec3::new(motion.x + by.x, motion.y + by.y, motion.z + by.z));
    }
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
        ambient: sound_id("minecraft:entity.ravager.ambient"),
        hurt: sound_id("minecraft:entity.ravager.hurt"),
        death: sound_id("minecraft:entity.ravager.death"),
        step: sound_id("minecraft:entity.ravager.step"),
    }
}

/// `getBaseExperienceReward`.
pub fn experience_reward(cx: &mut MobCtx<'_>) -> i32 {
    // `xpReward = 20` instead of a monster's 5.
    let reward = super::super::drops::base_experience_reward(cx);
    if reward > 0 { reward + 15 } else { reward }
}

/// `getMaxHeadYRot`.
pub fn max_head_yaw(mob: &Mob) -> f32 {
    let _ = mob;
    45.0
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
