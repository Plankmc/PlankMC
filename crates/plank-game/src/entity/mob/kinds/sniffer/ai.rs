//! The sniffer's brain (M11d SN): `SnifferAi`'s sensors and activities.
//!
//! Sensors, in list order (the oracle's `H` line): nearest living entities, hurt by,
//! nearest players, food temptations.
//!
//! Activities:
//! - `CORE` (0..4): swim (0.8), panic (2.0, resetting the sniffing), move to the walk
//!   target (500..700), count down the temptation cooldown.
//! - `IDLE` (digging memory absent): make love (resetting the sniffing), follow a
//!   temptation (1.25; close enough 2.5 for a baby, else 3.5; resetting the sniffing),
//!   look at the target (45..90), feel happy (40..80), then a shuffle of six weighted
//!   behaviors: walk to the look target (2), scent (1), sniff (1), look at a player (1),
//!   stroll (1), do nothing (2).
//! - `SNIFF` (not panicking, sniffing target and walk target present): searching (600).
//! - `DIG` (not panicking, no walk target, digging present): digging (160..180) and
//!   finishing the dig (40).
//!
//! After each brain tick the activity is the first valid of `DIG`, `SNIFF` and `IDLE`.

use crate::entity::ai::brain::BrainSpec;
use crate::entity::ai::brain::activity::{Activity, ActivitySpec};
use crate::entity::ai::brain::behavior::{BehaviorKind, BehaviorNode, GateBehavior};
use crate::entity::ai::brain::behaviors::cooldown::CountDownCooldownTicks;
use crate::entity::ai::brain::behaviors::interact::EntityFilter;
use crate::entity::ai::brain::behaviors::interact::SetEntityLookTarget;
use crate::entity::ai::brain::behaviors::look::LookAtTargetSink;
use crate::entity::ai::brain::behaviors::love::AnimalMakeLove;
use crate::entity::ai::brain::behaviors::panic::{AnimalPanic, PanicCauses};
use crate::entity::ai::brain::behaviors::sniffer::{
    Digging, FeelingHappy, FinishedDigging, Scenting, Searching, Sniffing,
};
use crate::entity::ai::brain::behaviors::stroll::RandomStroll;
use crate::entity::ai::brain::behaviors::swim::Swim;
use crate::entity::ai::brain::behaviors::temptation::FollowTemptation;
use crate::entity::ai::brain::behaviors::walk::{MoveToTargetSink, SetWalkTargetFromLookTarget};
use crate::entity::ai::brain::sensor::SensorKind;
use crate::util::java_random::JavaRandom;

/// The sniffer's sensors, in list order.
pub const SENSORS: &[SensorKind] = &[
    SensorKind::NearestLivingEntities,
    SensorKind::HurtBy,
    SensorKind::NearestPlayers,
    SensorKind::FoodTemptations,
];

/// The walk speed of the tempting follow.
const TEMPTED_SPEED: f32 = 1.25;
/// The close-enough distance of a tempted adult.
const TEMPTED_CLOSE_ENOUGH: f64 = 3.5;
/// The close-enough distance of a tempted baby.
const TEMPTED_BABY_CLOSE_ENOUGH: f64 = 2.5;
/// The swim speed chance.
const SWIM_CHANCE: f32 = 0.8;
/// The panic speed.
const PANIC_SPEED: f32 = 2.0;

/// `SnifferAi.getActivities`: the sniffer brain of type `type_id`.
#[allow(
    clippy::too_many_lines,
    reason = "one spec literal, one block per activity"
)]
pub fn brain_spec(type_id: i32) -> BrainSpec {
    let core = ActivitySpec::from_priority(
        Activity::Core,
        0,
        vec![
            Swim::node(SWIM_CHANCE),
            AnimalPanic::node_with(
                AnimalPanic::new(PANIC_SPEED, PanicCauses::All).with_reset_sniffing(),
            ),
            MoveToTargetSink::node(500, 700),
            CountDownCooldownTicks::node(
                crate::entity::ai::brain::memory::MemoryId::TemptationCooldownTicks,
            ),
        ],
    );
    let idle = ActivitySpec::new(
        Activity::Idle,
        vec![
            (
                0,
                BehaviorNode::leaf(
                    BehaviorKind::AnimalMakeLove(
                        AnimalMakeLove::new(type_id, 1.0, 2).with_reset_sniffing(),
                    ),
                    crate::entity::ai::brain::behaviors::love::LOVE_DURATION,
                    crate::entity::ai::brain::behaviors::love::LOVE_DURATION,
                ),
            ),
            (
                1,
                FollowTemptation::node(FollowTemptation {
                    speed: TEMPTED_SPEED,
                    close_enough: TEMPTED_CLOSE_ENOUGH,
                    baby_close_enough: TEMPTED_BABY_CLOSE_ENOUGH,
                    look_in_the_eyes: false,
                    reset_sniffing: true,
                }),
            ),
            (2, LookAtTargetSink::node(45, 90)),
            (3, FeelingHappy::node()),
            (
                4,
                BehaviorNode::Gate(GateBehavior::run_one(
                    Vec::new(),
                    vec![
                        (SetWalkTargetFromLookTarget::node(1.0, 3), 2),
                        (Scenting::node(), 1),
                        (Sniffing::node(), 1),
                        (
                            SetEntityLookTarget::node(EntityFilter::Type("minecraft:player"), 6.0),
                            1,
                        ),
                        (RandomStroll::node(1.0), 1),
                        (BehaviorNode::do_nothing(5, 20), 2),
                    ],
                )),
            ),
        ],
    )
    .with_requirements(vec![(
        crate::entity::ai::brain::memory::MemoryId::SnifferDigging,
        crate::entity::ai::brain::memory::MemoryStatus::ValueAbsent,
    )]);
    let sniff =
        ActivitySpec::new(Activity::Sniff, vec![(0, Searching::node())]).with_requirements(vec![
            (
                crate::entity::ai::brain::memory::MemoryId::IsPanicking,
                crate::entity::ai::brain::memory::MemoryStatus::ValueAbsent,
            ),
            (
                crate::entity::ai::brain::memory::MemoryId::SnifferSniffingTarget,
                crate::entity::ai::brain::memory::MemoryStatus::ValuePresent,
            ),
            (
                crate::entity::ai::brain::memory::MemoryId::WalkTarget,
                crate::entity::ai::brain::memory::MemoryStatus::ValuePresent,
            ),
        ]);
    let dig = ActivitySpec::new(
        Activity::Dig,
        vec![(0, Digging::node()), (0, FinishedDigging::node())],
    )
    .with_requirements(vec![
        (
            crate::entity::ai::brain::memory::MemoryId::IsPanicking,
            crate::entity::ai::brain::memory::MemoryStatus::ValueAbsent,
        ),
        (
            crate::entity::ai::brain::memory::MemoryId::WalkTarget,
            crate::entity::ai::brain::memory::MemoryStatus::ValueAbsent,
        ),
        (
            crate::entity::ai::brain::memory::MemoryId::SnifferDigging,
            crate::entity::ai::brain::memory::MemoryStatus::ValuePresent,
        ),
    ]);
    BrainSpec {
        sensors: SENSORS,
        activities: vec![core, idle, sniff, dig],
        core: Activity::Core,
        default: Activity::Idle,
    }
}

/// `SnifferAi.updateActivity`: the first valid of `DIG`, `SNIFF` and `IDLE`.
pub fn update_activity(brain: &mut crate::entity::ai::brain::Brain) {
    brain.set_active_activity_to_first_valid(&[Activity::Dig, Activity::Sniff, Activity::Idle]);
}

/// The brain of a sniffer of type `type_id`, built without drawing: the constructor draws
/// the sensor delays from the entity random next.
pub fn register_goals(ai: &mut crate::entity::ai::MobAi, type_id: i32) {
    // `Sniffer`'s constructor: it can float, and water, powder snow and cautious damage
    // are avoided (the oracle's `N` line).
    use crate::entity::ai::Navigator;
    use crate::entity::ai::path::types::PathType;
    ai.navigation.set_can_float(true);
    ai.navigation.set_malus(PathType::Water, -1.0);
    ai.navigation.set_malus(PathType::OnTopOfPowderSnow, -1.0);
    ai.navigation.set_malus(PathType::DamageCautious, -1.0);
    ai.brain = Some(Box::new(crate::entity::ai::brain::Brain::new(
        &brain_spec(type_id),
        &mut JavaRandom::new(0),
    )));
}
