//! The happy ghast's baby brain (M11d HG): `HappyGhastAi`'s sensors and activities.
//!
//! Sensors, in list order: nearest living entities, hurt by, food temptations, nearest
//! adult, nearest players.
//!
//! Activities:
//! - `CORE` (0): swim 0.8, animal panic 2.0, look at the target (45..90), move to the walk
//!   target (150..250), count down the temptation cooldown.
//! - `IDLE`: follow a temptation (1.25, close enough 3), a baby follows a nearby adult of
//!   any type (3..16, 1.1), then a run-one of a flying random stroll (1.0) and walking to the
//!   look target (1.0, close enough 3) while it has no walk target.
//! - `PANIC`: requirements `IS_PANICKING` present.
//!
//! After each brain tick the activity is the first valid of `PANIC` and `IDLE`
//! ([`update_activity`]). The brain is ticked only while the happy ghast is a baby.

use crate::entity::ai::brain::Brain;
use crate::entity::ai::brain::BrainSpec;
use crate::entity::ai::brain::activity::{Activity, ActivitySpec};
use crate::entity::ai::brain::behavior::{BehaviorNode, GateBehavior};
use crate::entity::ai::brain::behaviors::cooldown::CountDownCooldownTicks;
use crate::entity::ai::brain::behaviors::look::LookAtTargetSink;
use crate::entity::ai::brain::behaviors::panic::{AnimalPanic, PanicCauses};
use crate::entity::ai::brain::behaviors::stroll::RandomStroll;
use crate::entity::ai::brain::behaviors::swim::Swim;
use crate::entity::ai::brain::behaviors::temptation::FollowTemptation;
use crate::entity::ai::brain::behaviors::walk::{
    BabyFollowAdult, MoveToTargetSink, SetWalkTargetFromLookTarget,
};
use crate::entity::ai::brain::memory::{MemoryId, MemoryStatus};
use crate::entity::ai::brain::sensor::SensorKind;

/// The happy ghast's sensors, in list order.
pub const SENSORS: &[SensorKind] = &[
    SensorKind::NearestLivingEntities,
    SensorKind::HurtBy,
    SensorKind::FoodTemptations,
    SensorKind::NearestAdultAnyType,
    SensorKind::NearestPlayers,
];

/// `HappyGhastAi.getActivities`: the baby brain of type `type_id`.
pub fn brain_spec(type_id: i32) -> BrainSpec {
    let _ = type_id;
    let core = ActivitySpec::from_priority(
        Activity::Core,
        0,
        vec![
            Swim::node(0.8),
            AnimalPanic::node(2.0, PanicCauses::All),
            LookAtTargetSink::node(45, 90),
            MoveToTargetSink::node(150, 250),
            CountDownCooldownTicks::node(MemoryId::TemptationCooldownTicks),
        ],
    );
    let idle = ActivitySpec::new(
        Activity::Idle,
        vec![
            (1, FollowTemptation::node(FollowTemptation::new(1.25, 3.0))),
            (2, BabyFollowAdult::node((3, 16), 1.1)),
            (
                4,
                BehaviorNode::Gate(GateBehavior::run_one(
                    vec![(MemoryId::WalkTarget, MemoryStatus::ValueAbsent)],
                    vec![
                        (RandomStroll::fly_node(1.0), 1),
                        (SetWalkTargetFromLookTarget::node(1.0, 3), 1),
                    ],
                )),
            ),
        ],
    );
    let panic = ActivitySpec::new(Activity::Panic, Vec::new())
        .with_requirements(vec![(MemoryId::IsPanicking, MemoryStatus::ValuePresent)]);
    BrainSpec {
        sensors: SENSORS,
        activities: vec![core, idle, panic],
        core: Activity::Core,
        default: Activity::Idle,
    }
}

/// `HappyGhastAi.updateActivity`: the first valid of `PANIC` and `IDLE`.
pub fn update_activity(brain: &mut Brain) {
    brain.set_active_activity_to_first_valid(&[Activity::Panic, Activity::Idle]);
}
