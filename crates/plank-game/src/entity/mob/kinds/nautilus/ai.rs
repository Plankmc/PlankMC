//! The nautilus and zombie nautilus brains (M11d NT): `NautilusAi` and `ZombieNautilusAi`'s
//! sensors and activities.
//!
//! Sensors, in list order (the oracle's `H` line): nearest living entities, nearest adult,
//! nearest players, hurt by, nautilus temptations.
//!
//! Activities:
//! - `CORE`: panic (1.6, living nautilus only), look at the target (45..90), move to the walk
//!   target, count down the temptation, charge and attack target cooldowns.
//! - `IDLE`: make love (0.4), follow a temptation (1.3, 3.5 adult / 2.5 baby; the zombie 0.9),
//!   start attacking the nearest valid target, then a try-all of swim-stroll and walk to the
//!   look target.
//! - `FIGHT` (attack target present, nothing tempting or breeding, no charge cooldown): the
//!   charge attack.
//!
//! After each brain tick the activity is the first valid of `FIGHT` and `IDLE`.

use crate::entity::EntityRef;
use crate::entity::ai::AiCx;
use crate::entity::ai::brain::BrainSpec;
use crate::entity::ai::brain::activity::{Activity, ActivitySpec};
use crate::entity::ai::brain::behavior::{BehaviorNode, GateBehavior, OrderPolicy, RunningPolicy};
use crate::entity::ai::brain::behaviors::charge::ChargeAttack;
use crate::entity::ai::brain::behaviors::combat::{StartAttacking, TargetFinder};
use crate::entity::ai::brain::behaviors::cooldown::CountDownCooldownTicks;
use crate::entity::ai::brain::behaviors::look::LookAtTargetSink;
use crate::entity::ai::brain::behaviors::love::AnimalMakeLove;
use crate::entity::ai::brain::behaviors::panic::{AnimalPanic, PanicCauses};
use crate::entity::ai::brain::behaviors::stroll::RandomStroll;
use crate::entity::ai::brain::behaviors::temptation::FollowTemptation;
use crate::entity::ai::brain::behaviors::walk::{MoveToTargetSink, SetWalkTargetFromLookTarget};
use crate::entity::ai::brain::memory::{Memories, MemoryId, MemoryStatus};
use crate::entity::ai::brain::sensor::SensorKind;
use crate::loot::random::RandomSource;
use crate::util::java_random::JavaRandom;

/// The nautilus's sensors, in list order.
pub const SENSORS: &[SensorKind] = &[
    SensorKind::NearestLivingEntities,
    SensorKind::NearestAdult,
    SensorKind::NearestPlayers,
    SensorKind::HurtBy,
    SensorKind::NautilusTemptations,
];

/// `NautilusAi.getActivities`: the living nautilus brain of type `type_id`.
pub fn brain_spec(type_id: i32) -> BrainSpec {
    let core = ActivitySpec::from_priority(
        Activity::Core,
        0,
        vec![
            AnimalPanic::node(1.6, PanicCauses::All),
            LookAtTargetSink::node(45, 90),
            MoveToTargetSink::node(150, 250),
            CountDownCooldownTicks::node(MemoryId::TemptationCooldownTicks),
            CountDownCooldownTicks::node(MemoryId::ChargeCooldownTicks),
            CountDownCooldownTicks::node(MemoryId::AttackTargetCooldown),
        ],
    );
    BrainSpec {
        sensors: SENSORS,
        activities: vec![
            core,
            idle_activity(type_id, 1.3),
            fight_activity(0.6, "minecraft:entity.nautilus.dash"),
        ],
        core: Activity::Core,
        default: Activity::Idle,
    }
}

/// `ZombieNautilusAi.getActivities`: the hostile brain of type `type_id`.
pub fn zombie_brain_spec(_type_id: i32) -> BrainSpec {
    let core = ActivitySpec::from_priority(
        Activity::Core,
        0,
        vec![
            LookAtTargetSink::node(45, 90),
            MoveToTargetSink::node(150, 250),
            CountDownCooldownTicks::node(MemoryId::TemptationCooldownTicks),
            CountDownCooldownTicks::node(MemoryId::ChargeCooldownTicks),
            CountDownCooldownTicks::node(MemoryId::AttackTargetCooldown),
        ],
    );
    BrainSpec {
        sensors: SENSORS,
        activities: vec![
            core,
            zombie_idle_activity(0.9),
            fight_activity(0.5, "minecraft:entity.zombie_nautilus.dash"),
        ],
        core: Activity::Core,
        default: Activity::Idle,
    }
}

/// `ZombieNautilusAi`'s `IDLE` activity: no love step (it cannot breed).
fn zombie_idle_activity(temptation_speed: f32) -> ActivitySpec {
    ActivitySpec::new(
        Activity::Idle,
        vec![
            (
                1,
                FollowTemptation::node(FollowTemptation {
                    speed: temptation_speed,
                    close_enough: 3.5,
                    baby_close_enough: 2.5,
                    look_in_the_eyes: false,
                    reset_sniffing: false,
                }),
            ),
            (
                2,
                StartAttacking::node(TargetFinder(find_nearest_valid_attack_target)),
            ),
            (
                3,
                BehaviorNode::Gate(GateBehavior::new(
                    vec![(MemoryId::WalkTarget, MemoryStatus::ValueAbsent)],
                    Vec::new(),
                    OrderPolicy::Ordered,
                    RunningPolicy::TryAll,
                    vec![
                        (RandomStroll::swim_node(1.0), 2),
                        (SetWalkTargetFromLookTarget::node(1.0, 3), 3),
                    ],
                )),
            ),
        ],
    )
}

/// The shared `IDLE` activity (the love step only for the living nautilus, which breeds).
fn idle_activity(type_id: i32, temptation_speed: f32) -> ActivitySpec {
    ActivitySpec::new(
        Activity::Idle,
        vec![
            (1, AnimalMakeLove::node(type_id, 0.4, 2)),
            (
                2,
                FollowTemptation::node(FollowTemptation {
                    speed: temptation_speed,
                    close_enough: 3.5,
                    baby_close_enough: 2.5,
                    look_in_the_eyes: false,
                    reset_sniffing: false,
                }),
            ),
            (
                3,
                StartAttacking::node(TargetFinder(find_nearest_valid_attack_target)),
            ),
            (
                4,
                BehaviorNode::Gate(GateBehavior::new(
                    vec![(MemoryId::WalkTarget, MemoryStatus::ValueAbsent)],
                    Vec::new(),
                    OrderPolicy::Ordered,
                    RunningPolicy::TryAll,
                    vec![
                        (RandomStroll::swim_node(1.0), 2),
                        (SetWalkTargetFromLookTarget::node(1.0, 3), 3),
                    ],
                )),
            ),
        ],
    )
}

/// The shared `FIGHT` activity.
fn fight_activity(speed: f32, charge_sound: &'static str) -> ActivitySpec {
    ActivitySpec::new(
        Activity::Fight,
        vec![(
            0,
            ChargeAttack::new(80, speed, 2.0, 12.0, 11.0, charge_sound).node(),
        )],
    )
    .with_requirements(vec![
        (MemoryId::AttackTarget, MemoryStatus::ValuePresent),
        (MemoryId::TemptingPlayer, MemoryStatus::ValueAbsent),
        (MemoryId::BreedTarget, MemoryStatus::ValueAbsent),
        (MemoryId::ChargeCooldownTicks, MemoryStatus::ValueAbsent),
    ])
}

/// `NautilusAi.updateActivity`: the first valid of `FIGHT` and `IDLE`.
pub fn update_activity(brain: &mut crate::entity::ai::brain::Brain) {
    brain.set_active_activity_to_first_valid(&[Activity::Fight, Activity::Idle]);
}

/// `ZombieNautilusAi.updateActivity`: the first valid of `FIGHT` and `IDLE`.
pub fn update_zombie_activity(brain: &mut crate::entity::ai::brain::Brain) {
    update_activity(brain);
}

/// `NautilusAi.findNearestValidAttackTarget`: an angry-at target in water, or half the time
/// a nearby hostile, with the attack target cooldown between tries.
pub fn find_nearest_valid_attack_target(
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
) -> Option<EntityRef> {
    let tame = cx
        .mob
        .mob()
        .species
        .nautilus_base()
        .is_some_and(crate::entity::mob::kinds::abstract_nautilus::NautilusBase::is_tame);
    if memories.has(MemoryId::BreedTarget)
        || !cx.mob.base().physics.in_water
        || cx.mob.mob().is_baby()
        || tame
    {
        return None;
    }
    let angry_at = match memories.get(MemoryId::AngryAt) {
        Some(crate::entity::ai::brain::memory::MemoryValue::Uuid(uuid)) => {
            entity_of_uuid(cx, *uuid)
        }
        _ => None,
    };
    if let Some(entity) = angry_at
        && cx
            .mob
            .living(entity)
            .is_some_and(|facts| facts.alive && in_water_at(cx, facts.pos))
    {
        return Some(entity);
    }
    if memories.has(MemoryId::AttackTargetCooldown) {
        return None;
    }
    let cooldown = cx.mob.l().next_int_bounded(
        crate::entity::mob::kinds::abstract_nautilus::TIME_BETWEEN_NON_PLAYER_ATTACKS.1
            - crate::entity::mob::kinds::abstract_nautilus::TIME_BETWEEN_NON_PLAYER_ATTACKS.0
            + 1,
    )
        + crate::entity::mob::kinds::abstract_nautilus::TIME_BETWEEN_NON_PLAYER_ATTACKS.0;
    memories.set(
        MemoryId::AttackTargetCooldown,
        crate::entity::ai::brain::memory::MemoryValue::Int(cooldown),
    );
    if cx.mob.l().next_float() < 0.5 {
        return None;
    }
    let Some(crate::entity::ai::brain::memory::MemoryValue::Visible(visible)) =
        memories.get(MemoryId::NearestVisibleLivingEntities)
    else {
        return None;
    };
    let candidates = visible.entities.clone();
    candidates.into_iter().find(|entity| {
        cx.mob.living(*entity).is_some_and(|facts| {
            facts.alive
                && in_water_at(cx, facts.pos)
                && type_tagged(facts.type_id, "minecraft:nautilus_hostiles")
        })
    })
}

/// Whether the entity type `type_id` is in the `minecraft:entity_type` tag `tag`.
fn type_tagged(type_id: i32, tag: &str) -> bool {
    let Ok(id) = u32::try_from(type_id) else {
        return false;
    };
    plank_data::tags::registry_tag("minecraft:entity_type", tag).is_some_and(|tag| tag.contains(id))
}

/// Whether the block at `pos` (the entity's feet) is water (`Entity.isInWater` without the
/// fluid-height details).
fn in_water_at(cx: &AiCx<'_, '_>, pos: plank_types::Vec3) -> bool {
    #[allow(clippy::cast_possible_truncation, reason = "block coordinates")]
    let block = plank_types::BlockPos::new(
        pos.x.floor() as i32,
        pos.y.floor() as i32,
        pos.z.floor() as i32,
    );
    crate::fluids::state::fluid_state(cx.mob.world.state(block)).is_water()
}

/// The loaded entity with `uuid`: a player of the level first, then a stored entity.
fn entity_of_uuid(cx: &AiCx<'_, '_>, uuid: u128) -> Option<EntityRef> {
    if let Some(player) = cx
        .mob
        .world
        .players()
        .iter()
        .find(|player| player.uuid == uuid)
    {
        return Some(EntityRef::Player(player.entity_id));
    }
    cx.mob
        .world
        .context_ref()
        .entities
        .id_of_uuid(uuid)
        .map(EntityRef::Stored)
}

/// The living nautilus brain of `type_id`, built without the real entity random (the
/// constructor redraws the sensor delays).
pub fn register_goals(ai: &mut crate::entity::ai::MobAi, type_id: i32) {
    ai.brain = Some(Box::new(crate::entity::ai::brain::Brain::new(
        &brain_spec(type_id),
        &mut JavaRandom::new(0),
    )));
}

/// The zombie nautilus brain of `type_id`.
pub fn register_zombie_goals(ai: &mut crate::entity::ai::MobAi, type_id: i32) {
    ai.brain = Some(Box::new(crate::entity::ai::brain::Brain::new(
        &zombie_brain_spec(type_id),
        &mut JavaRandom::new(0),
    )));
}
