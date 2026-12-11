//! The copper golem's brain (M11d CG): `CopperGolemAi`'s sensors and activities, with the
//! item transport between containers.
//!
//! Sensors, in list order (the oracle's `H` line): nearest living entities, hurt by.
//!
//! Activities:
//! - `CORE` (0..5): panic (1.5), look at the target (45..90), move to the walk target
//!   (150..250), interact with doors, count down the gaze and transport items cooldowns.
//! - `IDLE` (0..2): transport items between containers (1.0; see
//!   [`TransportItemsBetweenContainers`]), look at a player sometimes (6, 40..80), then,
//!   with no walk target and a transport cooldown, a run-one of stroll (1.0, 2, 2) and do
//!   nothing (30..60).
//!
//! After each brain tick the activity is the first valid of `IDLE`.

use crate::entity::ai::brain::BrainSpec;
use crate::entity::ai::brain::activity::{Activity, ActivitySpec};
use crate::entity::ai::brain::behavior::{BehaviorNode, GateBehavior};
use crate::entity::ai::brain::behaviors::cooldown::CountDownCooldownTicks;
use crate::entity::ai::brain::behaviors::copper_golem::TransportItemsBetweenContainers;
use crate::entity::ai::brain::behaviors::door::InteractWithDoor;
use crate::entity::ai::brain::behaviors::look::{
    LookAtTargetSink, SetEntityLookTargetSometimes, player_type,
};
use crate::entity::ai::brain::behaviors::panic::{AnimalPanic, PanicCauses};
use crate::entity::ai::brain::behaviors::stroll::RandomStroll;
use crate::entity::ai::brain::behaviors::walk::MoveToTargetSink;
use crate::entity::ai::brain::memory::{MemoryId, MemoryStatus};
use crate::entity::ai::brain::sensor::SensorKind;
use crate::util::java_random::JavaRandom;

/// The copper golem's sensors, in list order.
pub const SENSORS: &[SensorKind] = &[SensorKind::NearestLivingEntities, SensorKind::HurtBy];

/// `CopperGolemAi.getActivities`: the copper golem brain of type `type_id`.
pub fn brain_spec(type_id: i32) -> BrainSpec {
    let _ = type_id;
    let core = ActivitySpec::from_priority(
        Activity::Core,
        0,
        vec![
            AnimalPanic::node(1.5, PanicCauses::All),
            LookAtTargetSink::node(45, 90),
            MoveToTargetSink::node(150, 250),
            InteractWithDoor::node(),
            CountDownCooldownTicks::node(MemoryId::GazeCooldownTicks),
            CountDownCooldownTicks::node(MemoryId::TransportItemsCooldownTicks),
        ],
    );
    let idle = ActivitySpec::new(
        Activity::Idle,
        vec![
            (0, TransportItemsBetweenContainers::node()),
            (
                1,
                SetEntityLookTargetSometimes::node(player_type(), 6.0, (40, 80)),
            ),
            (
                2,
                BehaviorNode::Gate(GateBehavior::run_one(
                    vec![
                        (MemoryId::WalkTarget, MemoryStatus::ValueAbsent),
                        (
                            MemoryId::TransportItemsCooldownTicks,
                            MemoryStatus::ValuePresent,
                        ),
                    ],
                    vec![
                        (RandomStroll::node(1.0), 1),
                        (BehaviorNode::do_nothing(30, 60), 1),
                    ],
                )),
            ),
        ],
    );
    BrainSpec {
        sensors: SENSORS,
        activities: vec![core, idle],
        core: Activity::Core,
        default: Activity::Idle,
    }
}

/// `CopperGolemAi.updateActivity`: the first valid of `IDLE`.
pub fn update_activity(brain: &mut crate::entity::ai::brain::Brain) {
    brain.set_active_activity_to_first_valid(&[Activity::Idle]);
}

/// The brain of a copper golem of type `type_id`, built without drawing: the constructor
/// draws the sensor delays from the entity random next.
pub fn register_goals(ai: &mut crate::entity::ai::MobAi, type_id: i32) {
    ai.brain = Some(Box::new(crate::entity::ai::brain::Brain::new(
        &brain_spec(type_id),
        &mut JavaRandom::new(0),
    )));
}
