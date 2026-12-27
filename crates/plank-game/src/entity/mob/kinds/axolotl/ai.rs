//! The axolotl's brain (M11d AX): `AxolotlAi`'s sensors and activities, `PlayDead`,
//! `ValidatePlayDead` and `TryFindWater`.
//!
//! Sensors, in list order (the oracle's `H` line): nearest living entities, nearest adult,
//! hurt by, axolotl attackables, food temptations.
//!
//! Activities:
//! - `CORE` (0..3): look at a target, move to a target, validate the play-dead countdown,
//!   count down the temptation cooldown.
//! - `IDLE`: look at a player sometimes, make love (0.2), a run-one of follow temptation
//!   and follow an adult, attack the nearest attackable unless breeding, try to find water,
//!   then a gate (no walk target) of swim stroll (0.5), land stroll (0.15), walk to the look
//!   target (0.5), and in-water / on-ground triggers.
//! - `FIGHT`: stop attacking an invalid target (the player-kill regeneration callback),
//!   walk to the target, melee attack every 20 ticks, give up while breeding.
//! - `PLAY_DEAD`: play dead (regeneration) and erase the countdown while breeding.
//!
//! After each brain tick the activity is the first valid of `PLAY_DEAD`, `FIGHT` and `IDLE`
//! (`AxolotlAi.updateActivity`), and leaving `FIGHT` sets the hunting cooldown for 2400 ticks.

use plank_types::Vec3;

use crate::entity::EntityRef;
use crate::entity::ai::AiCx;
use crate::entity::ai::brain::activity::{Activity, ActivitySpec};
use crate::entity::ai::brain::behavior::{
    BehaviorKind, BehaviorNode, GateBehavior, OneShotKind, OrderPolicy, RunningPolicy,
};
use crate::entity::ai::brain::behaviors::combat::{
    MeleeAttack, SetWalkTargetFromAttackTargetIfTargetOutOfReach, SpeedOf, StartAttacking,
    StartCondition, StopAttackingIfTargetInvalid, TargetErased, TargetFinder,
};
use crate::entity::ai::brain::behaviors::cooldown::CountDownCooldownTicks;
use crate::entity::ai::brain::behaviors::frog::{trigger_if_in_water, trigger_if_on_ground};
use crate::entity::ai::brain::behaviors::look::{
    LookAtTargetSink, SetEntityLookTargetSometimes, player_type,
};
use crate::entity::ai::brain::behaviors::love::AnimalMakeLove;
use crate::entity::ai::brain::behaviors::memory_ops::{EraseMemoryIf, MobPredicate};
use crate::entity::ai::brain::behaviors::panic::manhattan_box;
use crate::entity::ai::brain::behaviors::stroll::RandomStroll;
use crate::entity::ai::brain::behaviors::temptation::FollowTemptation;
use crate::entity::ai::brain::behaviors::walk::{
    BabyFollowAdult, MoveToTargetSink, SetWalkTargetFromLookTarget,
};
use crate::entity::ai::brain::memory::{
    Access, Memories, MemoryId, MemoryStatus, MemoryValue, PositionTracker, WalkTarget,
};
use crate::entity::ai::brain::sensor::SensorKind;
use crate::entity::ai::brain::sensors::players::is_entity_attackable;
use crate::entity::ai::brain::{Brain, BrainSpec};
use crate::entity::mob::species::Species;
use crate::living::effects::{self, MobEffectInstance};
use crate::loot::random::RandomSource;

/// `AxolotlAi.SPEED_MULTIPLIER_WHEN_MAKING_LOVE`.
pub const SPEED_WHEN_MAKING_LOVE: f32 = 0.2;
/// `AxolotlAi.SPEED_MULTIPLIER_ON_LAND`.
pub const SPEED_ON_LAND: f32 = 0.15;
/// `AxolotlAi.SPEED_MULTIPLIER_WHEN_IDLING_IN_WATER`.
pub const SPEED_IDLING_IN_WATER: f32 = 0.5;
/// `AxolotlAi.SPEED_MULTIPLIER_WHEN_CHASING_IN_WATER`.
pub const SPEED_CHASING_IN_WATER: f32 = 0.6;
/// `AxolotlAi.SPEED_MULTIPLIER_WHEN_FOLLOWING_ADULT_IN_WATER`.
pub const SPEED_FOLLOWING_ADULT_IN_WATER: f32 = 0.6;
/// `AxolotlAi.ADULT_FOLLOW_RANGE` (`UniformInt.of(5, 16)`).
pub const ADULT_FOLLOW_RANGE: (i32, i32) = (5, 16);
/// The hunting cooldown set when the axolotl leaves its fight activity (2400 ticks).
pub const HUNTING_COOLDOWN_TICKS: i64 = 2400;
/// `Axolotl.PLAYER_REGEN_DETECTION_RANGE`.
pub const PLAYER_REGEN_DETECTION_RANGE: f64 = 20.0;
/// `Axolotl.REGEN_BUFF_BASE_DURATION`.
pub const REGEN_BUFF_BASE_DURATION: i32 = 100;
/// `Axolotl.REGEN_BUFF_MAX_DURATION`.
pub const REGEN_BUFF_MAX_DURATION: i32 = 2400;

/// The axolotl's sensors, in list order.
pub const SENSORS: &[SensorKind] = &[
    SensorKind::NearestLivingEntities,
    SensorKind::NearestAdult,
    SensorKind::HurtBy,
    SensorKind::AxolotlAttackables,
    SensorKind::FoodTemptations,
];

/// The memories the attackables sensor registers (it reads the hunting cooldown to decide
/// whether a hunt target is attackable).
pub const ATTACKABLES_REQUIRES: &[MemoryId] = &[
    MemoryId::NearestAttackable,
    MemoryId::NearestLivingEntities,
    MemoryId::HasHuntingCooldown,
];

/// `AxolotlAttackablesSensor.TARGET_DETECTION_DISTANCE`.
pub const TARGET_DETECTION_DISTANCE: f64 = 8.0;

/// `AxolotlAi.getActivities`: the axolotl brain of type `type_id`.
#[allow(
    clippy::too_many_lines,
    reason = "one spec literal, one block per activity"
)]
pub fn brain_spec(type_id: i32) -> BrainSpec {
    let core = ActivitySpec::from_priority(
        Activity::Core,
        0,
        vec![
            LookAtTargetSink::node(45, 90),
            MoveToTargetSink::node(150, 250),
            ValidatePlayDead::node(),
            CountDownCooldownTicks::node(MemoryId::TemptationCooldownTicks),
        ],
    );
    let idle = ActivitySpec::new(
        Activity::Idle,
        vec![
            (
                0,
                SetEntityLookTargetSometimes::node(player_type(), 6.0, (30, 60)),
            ),
            (1, AnimalMakeLove::node(type_id, SPEED_WHEN_MAKING_LOVE, 2)),
            (
                2,
                BehaviorNode::Gate(GateBehavior::run_one(
                    Vec::new(),
                    vec![
                        (
                            FollowTemptation::node(FollowTemptation::new(
                                SPEED_IDLING_IN_WATER,
                                2.5,
                            )),
                            1,
                        ),
                        (
                            BabyFollowAdult::node(
                                ADULT_FOLLOW_RANGE,
                                SPEED_FOLLOWING_ADULT_IN_WATER,
                            ),
                            1,
                        ),
                    ],
                )),
            ),
            (
                3,
                StartAttacking::node_if(
                    StartCondition(is_breeding),
                    TargetFinder(nearest_attackable),
                ),
            ),
            (3, TryFindWater::node(6, SPEED_ON_LAND)),
            (
                4,
                BehaviorNode::Gate(GateBehavior::new(
                    vec![(MemoryId::WalkTarget, MemoryStatus::ValueAbsent)],
                    Vec::new(),
                    OrderPolicy::Ordered,
                    RunningPolicy::TryAll,
                    vec![
                        (RandomStroll::swim_node(SPEED_IDLING_IN_WATER), 2),
                        (
                            RandomStroll::node_with(RandomStroll {
                                may_stroll_from_water: false,
                                ..RandomStroll::new(SPEED_ON_LAND)
                            }),
                            2,
                        ),
                        (
                            SetWalkTargetFromLookTarget::node(SPEED_IDLING_IN_WATER, 3),
                            3,
                        ),
                        (trigger_if_in_water(), 5),
                        (trigger_if_on_ground(), 5),
                    ],
                )),
            ),
        ],
    );
    let fight = ActivitySpec::new(
        Activity::Fight,
        vec![
            (
                0,
                StopAttackingIfTargetInvalid::node_with(StopAttackingIfTargetInvalid {
                    on_erased: Some(TargetErased(on_stop_attacking)),
                    ..StopAttackingIfTargetInvalid::default()
                }),
            ),
            (
                1,
                SetWalkTargetFromAttackTargetIfTargetOutOfReach::node_of(SpeedOf(chasing_speed)),
            ),
            (2, MeleeAttack::node(20)),
            (
                3,
                EraseMemoryIf::node(MobPredicate(is_breeding), MemoryId::AttackTarget),
            ),
        ],
    )
    .with_requirements(vec![(MemoryId::AttackTarget, MemoryStatus::ValuePresent)])
    .with_erase_on_stop(vec![MemoryId::AttackTarget]);
    let play_dead = ActivitySpec::new(
        Activity::PlayDead,
        vec![
            (0, PlayDead::node()),
            (
                1,
                EraseMemoryIf::node(MobPredicate(is_breeding), MemoryId::PlayDeadTicks),
            ),
        ],
    )
    .with_requirements(vec![(MemoryId::PlayDeadTicks, MemoryStatus::ValuePresent)])
    .with_erase_on_stop(vec![MemoryId::PlayDeadTicks]);
    BrainSpec {
        sensors: SENSORS,
        activities: vec![core, idle, fight, play_dead],
        core: Activity::Core,
        default: Activity::Idle,
    }
}

/// `AxolotlAi.updateActivity`: the first valid of play dead, fight and idle; leaving the
/// fight activity sets the hunting cooldown for 2400 ticks.
pub fn update_activity(brain: &mut Brain) {
    let current = brain.active_non_core();
    if current == Some(Activity::PlayDead) {
        return;
    }
    brain.set_active_activity_to_first_valid(&[
        Activity::PlayDead,
        Activity::Fight,
        Activity::Idle,
    ]);
    if current == Some(Activity::Fight) && brain.active_non_core() != Some(Activity::Fight) {
        brain.memories.set_with_expiry(
            MemoryId::HasHuntingCooldown,
            MemoryValue::Bool(true),
            HUNTING_COOLDOWN_TICKS,
        );
    }
}

/// `Axolotl.customServerAiStep`: the brain tick, then the activity update.
pub fn custom_server_ai_step(cx: &mut AiCx<'_, '_>, brain: Option<&mut Brain>) {
    if let Some(brain) = brain {
        brain.tick(cx);
        update_activity(brain);
    }
}

// =============================================================================================
// Predicates and speeds
// =============================================================================================

/// `BehaviorUtils.isBreeding`.
pub fn is_breeding(_: &mut AiCx<'_, '_>, memories: &mut Memories) -> bool {
    memories.has(MemoryId::BreedTarget)
}

/// `AxolotlAi.findNearestValidAttackTarget`: nothing while breeding, else the nearest
/// attackable.
pub fn nearest_attackable(_: &mut AiCx<'_, '_>, memories: &mut Memories) -> Option<EntityRef> {
    if memories.has(MemoryId::BreedTarget) {
        return None;
    }
    memories.entity(MemoryId::NearestAttackable)
}

/// `getSpeedModifierChasing`: 0.6 in water, 0.15 on land.
pub fn chasing_speed(cx: &mut AiCx<'_, '_>) -> f32 {
    if cx.mob.base().physics.in_water {
        SPEED_CHASING_IN_WATER
    } else {
        SPEED_ON_LAND
    }
}

// =============================================================================================
// Attackables sensor
// =============================================================================================

/// `AxolotlAttackablesSensor`: the nearest visible entity within 8 blocks that is itself in
/// water, that the axolotl may attack, and that is either always hostile or a hunt target
/// while the hunting cooldown is gone.
pub fn scan_attackables(cx: &mut AiCx<'_, '_>, memories: &mut Memories) {
    let pos = cx.mob.base().pos;
    let cooling_down = memories.has(MemoryId::HasHuntingCooldown);
    let attack_target = memories.entity(MemoryId::AttackTarget);
    let prey = memories.find_all_visible(cx, &mut |facts| {
        let (dx, dy, dz) = (
            facts.pos.x - pos.x,
            facts.pos.y - pos.y,
            facts.pos.z - pos.z,
        );
        if dx * dx + dy * dy + dz * dz > TARGET_DETECTION_DISTANCE * TARGET_DETECTION_DISTANCE
            || !facts.in_water
        {
            return false;
        }
        let type_id = u32::try_from(facts.type_id).unwrap_or(u32::MAX);
        let tagged = |tag: &str| {
            plank_data::tags::registry_tag("minecraft:entity_type", tag)
                .is_some_and(|tag| tag.contains(type_id))
        };
        tagged("minecraft:axolotl_always_hostiles")
            || (!cooling_down && tagged("minecraft:axolotl_hunt_targets"))
    });
    let nearest = prey
        .into_iter()
        .find(|facts| is_entity_attackable(cx.mob, cx.sensing, attack_target, facts));
    memories.set_optional(
        MemoryId::NearestAttackable,
        nearest.map(|facts| MemoryValue::Entity(facts.entity)),
    );
}

// =============================================================================================
// PlayDead
// =============================================================================================

/// `PlayDead` (a behavior with a 200-tick timeout): in water with a play-dead countdown and a
/// hurt-by entity, erases the walk and look targets and gives the axolotl regeneration for
/// 200 ticks; it stops out of water or once the countdown is gone.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PlayDead;

/// `PlayDead`'s timeout.
pub const PLAY_DEAD_TIMEOUT: i32 = 200;
/// The regeneration the play-dead start adds: 200 ticks, amplifier 0.
pub const PLAY_DEAD_REGEN_TICKS: i32 = 200;

#[allow(clippy::unused_self, reason = "the behavior method shape")]
impl PlayDead {
    /// The node.
    pub const fn node() -> BehaviorNode {
        BehaviorNode::leaf(
            BehaviorKind::AxolotlPlayDead(Self),
            PLAY_DEAD_TIMEOUT,
            PLAY_DEAD_TIMEOUT,
        )
    }

    /// The behavior's memory requirements.
    #[allow(
        clippy::trivially_copy_pass_by_ref,
        reason = "the behavior method shape"
    )]
    pub fn entry_condition(&self) -> &'static [(MemoryId, MemoryStatus)] {
        &[
            (MemoryId::PlayDeadTicks, MemoryStatus::ValuePresent),
            (MemoryId::HurtByEntity, MemoryStatus::ValuePresent),
        ]
    }

    /// `checkExtraStartConditions`: in water.
    pub fn check_extra_start_conditions(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        _: &mut Memories,
    ) -> bool {
        cx.mob.base().physics.in_water
    }

    /// `start`: the walk and look targets erased and the regeneration effect.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) {
        memories.erase(MemoryId::WalkTarget);
        memories.erase(MemoryId::LookTarget);
        let Some(id) = plank_data::effects::mob_effect_id("minecraft:regeneration") else {
            return;
        };
        let effect = MobEffectInstance::new(u32::from(id), PLAY_DEAD_REGEN_TICKS, 0);
        let id = cx.mob.id;
        let _ = crate::entity::mob::living::with_living(cx.mob.world, id, |living, ctx| {
            effects::add_effect(living, ctx, effect);
        });
    }

    /// `canStillUse`: in water with the countdown.
    pub fn can_still_use(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
        _: i64,
    ) -> bool {
        cx.mob.base().physics.in_water && memories.has(MemoryId::PlayDeadTicks)
    }

    /// `tick`: nothing.
    pub fn tick(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) {}

    /// `stop`: nothing.
    pub fn stop(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) {}
}

/// `ValidatePlayDead` (a one-shot): counts the play-dead memory down and, at 0, erases it and
/// the hurt-by entity and goes back to the default activity.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ValidatePlayDead;

#[allow(clippy::unused_self, reason = "the behavior method shape")]
impl ValidatePlayDead {
    /// The node.
    pub const fn node() -> BehaviorNode {
        BehaviorNode::OneShot(OneShotKind::AxolotlValidatePlayDead(Self))
    }

    /// The memories its accessors read.
    pub const REQUIRED: &'static [MemoryId] = &[MemoryId::PlayDeadTicks, MemoryId::HurtByEntity];

    /// The trigger: whether it ran.
    pub fn trigger(&mut self, _: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) -> bool {
        if !memories.check(MemoryId::PlayDeadTicks, MemoryStatus::ValuePresent) {
            return false;
        }
        let Some(ticks) = memories.int(MemoryId::PlayDeadTicks) else {
            return false;
        };
        if ticks > 0 {
            memories.set(MemoryId::PlayDeadTicks, MemoryValue::Int(ticks - 1));
        } else {
            memories.erase(MemoryId::PlayDeadTicks);
            memories.erase(MemoryId::HurtByEntity);
            // `useDefaultActivity`: the default is idle, which needs no memory.
            memories.request_activity(Activity::Idle);
        }
        true
    }
}

// =============================================================================================
// TryFindWater
// =============================================================================================

/// `TryFindWater(range, speed)`: a mob not in water, with no attack or walk target, searches
/// the water within `range` (manhattan) and walks to it; a private cooldown between searches
/// (40 ticks, or 22 when one was skipped).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TryFindWater {
    /// The search range in every direction.
    pub range: i32,
    /// The walk speed.
    pub speed: f32,
    /// `nextOkStartTime`.
    pub next_ok_start_time: i64,
}

const TRY_FIND_WATER: &[Access] = &[
    Access::Absent(MemoryId::AttackTarget),
    Access::Absent(MemoryId::WalkTarget),
    Access::Registered(MemoryId::LookTarget),
];

impl TryFindWater {
    /// The node.
    pub const fn node(range: i32, speed: f32) -> BehaviorNode {
        BehaviorNode::OneShot(OneShotKind::AxolotlTryFindWater(Self {
            range,
            speed,
            next_ok_start_time: 0,
        }))
    }

    /// The memories its accessors read.
    pub const REQUIRED: &'static [MemoryId] = &[
        MemoryId::AttackTarget,
        MemoryId::WalkTarget,
        MemoryId::LookTarget,
    ];

    /// The trigger: whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) -> bool {
        if !memories.accessors(TRY_FIND_WATER) {
            return false;
        }
        let body = cx.mob.base().block_pos();
        if !crate::fluids::state::fluid_state(cx.mob.world.state(body)).is_empty() {
            return false;
        }
        if time < self.next_ok_start_time {
            self.next_ok_start_time = time + 20 + 2;
            return true;
        }
        let world = &*cx.mob.world;
        let mut found: Option<plank_types::BlockPos> = None;
        let mut other: Option<plank_types::BlockPos> = None;
        let here = cx.mob.base().pos;
        for pos in manhattan_box(body, self.range, self.range, self.range) {
            if pos.x == body.x && pos.z == body.z {
                continue;
            }
            let above = plank_types::BlockPos::new(pos.x, pos.y + 1, pos.z);
            let state = world.state(pos);
            if crate::blocks::families::state::name(state) != "minecraft:water" {
                continue;
            }
            if plank_data::blocks::is_air(world.state(above)) {
                found = Some(pos);
                break;
            }
            if other.is_none() {
                let center = Vec3::new(
                    f64::from(pos.x) + 0.5,
                    f64::from(pos.y) + 0.5,
                    f64::from(pos.z) + 0.5,
                );
                let (dx, dy, dz) = (center.x - here.x, center.y - here.y, center.z - here.z);
                if dx * dx + dy * dy + dz * dz >= 1.5 * 1.5 {
                    other = Some(pos);
                }
            }
        }
        if let Some(target) = found.or(other) {
            memories.set(
                MemoryId::LookTarget,
                MemoryValue::Look(PositionTracker::Block(target)),
            );
            memories.set(
                MemoryId::WalkTarget,
                MemoryValue::WalkTarget(WalkTarget {
                    target: PositionTracker::Block(target),
                    speed: self.speed,
                    close_enough: 0,
                }),
            );
        }
        self.next_ok_start_time = time + 40;
        true
    }
}

// =============================================================================================
// Regeneration for the player who fought the killed target
// =============================================================================================

/// `Axolotl.onStopAttacking`: when the target died to a player's damage and that player is
/// inside the axolotl's box grown by 20 blocks, `applySupportingEffects` gives regeneration
/// (base 100 ticks up to 2400, the current duration added, unless one of 2400 or more is
/// running) and removes Mining Fatigue.
pub fn on_stop_attacking(cx: &mut AiCx<'_, '_>, _: &mut Memories, target: EntityRef) {
    let Some(facts) = cx.mob.living(target) else {
        return;
    };
    if facts.alive {
        return;
    }
    let EntityRef::Stored(id) = target else {
        return;
    };
    let Some(entity) = cx.mob.world.context_ref().entities.get(id) else {
        return;
    };
    let crate::entity::EntityKind::Mob(mob) = &entity.kind else {
        return;
    };
    let Some((source, _)) = mob.living.last_damage.clone() else {
        return;
    };
    let Some(EntityRef::Player(player)) = source.causing else {
        return;
    };
    let Some(player_facts) = cx.mob.players.living(player) else {
        return;
    };
    // `level.getEntitiesOfClass(Player.class, body.getBoundingBox().inflate(20.0))`.
    let search = crate::entity::ai::goal::target::inflate(
        cx.mob.base().bounding_box(),
        PLAYER_REGEN_DETECTION_RANGE,
        PLAYER_REGEN_DETECTION_RANGE,
        PLAYER_REGEN_DETECTION_RANGE,
    );
    let player_box = player_facts.bounding_box;
    if !(search[0] < player_box[3]
        && search[3] > player_box[0]
        && search[1] < player_box[4]
        && search[4] > player_box[1]
        && search[2] < player_box[5]
        && search[5] > player_box[2])
    {
        return;
    }
    let owner = EntityRef::Stored(cx.mob.id);
    // `applySupportingEffects`: regeneration unless one of 2400 ticks or more runs.
    if let Some(id) = plank_data::effects::mob_effect_id("minecraft:regeneration") {
        let running = player_facts
            .effect_levels
            .iter()
            .find(|(effect, _, _)| *effect == u32::from(id));
        let current = running.map_or(0, |(_, _, duration)| *duration);
        // `regenEffect == null || regenEffect.endsWithin(2399)`: `duration <= ticks`.
        if running.is_none() || current < REGEN_BUFF_MAX_DURATION {
            let duration = REGEN_BUFF_MAX_DURATION.min(REGEN_BUFF_BASE_DURATION + current);
            let effect = MobEffectInstance::new(u32::from(id), duration, 0);
            let (world, players) = (&mut *cx.mob.world, &mut *cx.mob.players);
            players.apply(
                world,
                player,
                crate::entity::players::PlayerChange::AddEffect {
                    effect,
                    source: Some(owner),
                },
            );
        }
    }
    // The Mining Fatigue is removed even when the regeneration needed no extension.
    if let Some(fatigue) = plank_data::effects::mob_effect_id("minecraft:mining_fatigue") {
        let (world, players) = (&mut *cx.mob.world, &mut *cx.mob.players);
        players.apply(
            world,
            player,
            crate::entity::players::PlayerChange::RemoveEffect {
                effect: u32::from(fatigue),
            },
        );
    }
}

// =============================================================================================
// Play-dead memory on a hurt
// =============================================================================================

/// `Axolotl.hurtServer`'s play-dead part, before the living hurt: in water, from an entity,
/// not already playing dead, and one of the three rolls (a third of the time, or a draw below
/// the damage, or below half health) sets the countdown to 200.
pub fn try_play_dead(
    world: &mut dyn crate::world::BlockWorld,
    id: i32,
    source: &crate::living::damage::DamageSource,
    amount: f32,
) {
    let Some(entity) = world.context().entities.get(id) else {
        return;
    };
    let crate::entity::EntityKind::Mob(mob) = &entity.kind else {
        return;
    };
    let in_water = entity.base.physics.in_water;
    let no_ai = mob.mob.no_ai;
    let playing_dead = matches!(&mob.species, Species::Axolotl(data) if data.playing_dead);
    let health = mob.living.health;
    let max_health = mob.living.max_health();
    let from_entity = source.causing.is_some() || source.direct.is_some();
    if no_ai || !in_water || playing_dead || !from_entity || amount >= health {
        return;
    }
    // `random.nextInt(3) == 0 && (random.nextInt(3) < damage || health / max < 0.5)`: the
    // second draw and the health test are only evaluated after the first draw passed.
    let random = &mut world.context().random;
    if random.next_int_bounded(3) != 0 {
        return;
    }
    #[allow(
        clippy::cast_precision_loss,
        reason = "a draw of 0..2 compared to a float damage"
    )]
    let draw = random.next_int_bounded(3) as f32;
    if !(draw < amount || health / max_health < 0.5) {
        return;
    }
    if let Some(entity) = world.context().entities.get_mut(id)
        && let crate::entity::EntityKind::Mob(mob) = &mut entity.kind
        && let Some(brain) = mob.ai.as_deref_mut().and_then(|ai| ai.brain.as_deref_mut())
    {
        brain.memories.set(
            MemoryId::PlayDeadTicks,
            MemoryValue::Int(super::TOTAL_PLAYDEAD_TIME),
        );
    }
}

/// `Axolotl.aiStep`'s playing-dead flag: the synched flag is the countdown's presence with a
/// positive value.
pub fn sync_playing_dead(cx: &mut crate::entity::mob::MobCtx<'_>) {
    let playing = cx
        .mob()
        .ai
        .as_deref()
        .and_then(|ai| ai.brain.as_deref())
        .and_then(|brain| brain.memories.int(MemoryId::PlayDeadTicks))
        .is_some_and(|ticks| ticks > 0);
    super::set_playing_dead(cx, playing);
}
