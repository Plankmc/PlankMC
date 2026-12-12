//! The goat's brain (M11d GT): `GoatAi`'s sensors, memories and activities.
//!
//! Sensors, in list order: nearest living entities, nearest players, nearest items, nearest
//! adult, hurt by, food temptations.
//!
//! Activities:
//! - `core` (priority 0): swim, animal panic, look at the target, move to it, and count down
//!   the temptation, long jump and ram cooldowns.
//! - `idle` (ram cooldown and long jump cooldown present): look at a player sometimes, make
//!   love, follow a temptation, a baby follows an adult, then a run-one of stroll, walk to
//!   the look target and doing nothing.
//! - `long_jump` (no tempting player, breed target, walk target or long jump cooldown): the
//!   mid jump and the random-position jump.
//! - `ram` (no tempting player, breed target or ram cooldown): the ram, then the ram
//!   preparation.
//!
//! After each brain tick the activity is the first valid of `RAM`, `LONG_JUMP` and `IDLE`
//! (`updateActivity`).

use crate::entity::ai::brain::BrainSpec;
use crate::entity::ai::brain::activity::{Activity, ActivitySpec};
use crate::entity::ai::brain::behavior::{BehaviorKind, BehaviorNode};
use crate::entity::ai::brain::behaviors::cooldown::CountDownCooldownTicks;
use crate::entity::ai::brain::behaviors::goat::{PrepareRamNearestTarget, RamTarget};
use crate::entity::ai::brain::behaviors::idle::DoNothing;
use crate::entity::ai::brain::behaviors::look::{
    LookAtTargetSink, SetEntityLookTargetSometimes, player_type,
};
use crate::entity::ai::brain::behaviors::love::AnimalMakeLove;
use crate::entity::ai::brain::behaviors::panic::{AnimalPanic, PanicCauses};
use crate::entity::ai::brain::behaviors::stroll::RandomStroll;
use crate::entity::ai::brain::behaviors::swim::Swim;
use crate::entity::ai::brain::behaviors::temptation::FollowTemptation;
use crate::entity::ai::brain::behaviors::walk::{
    BabyFollowAdult, MoveToTargetSink, SetWalkTargetFromLookTarget,
};
use crate::entity::ai::brain::memory::MemoryId;
use crate::entity::ai::brain::sensor::SensorKind;
use crate::util::java_random::JavaRandom;

/// The goat's sensors, in list order.
pub const SENSORS: &[SensorKind] = &[
    SensorKind::NearestLivingEntities,
    SensorKind::NearestPlayers,
    SensorKind::NearestItems,
    SensorKind::NearestAdult,
    SensorKind::HurtBy,
    SensorKind::FoodTemptations,
];

/// `GoatAi.getActivities`: the goat brain of type `type_id`.
#[allow(
    clippy::too_many_lines,
    reason = "one spec literal, one block per activity"
)]
pub fn brain_spec(type_id: i32) -> BrainSpec {
    let core = ActivitySpec::from_priority(
        Activity::Core,
        0,
        vec![
            Swim::node(0.8),
            AnimalPanic::node(2.0, PanicCauses::All),
            LookAtTargetSink::node(45, 90),
            MoveToTargetSink::node(150, 250),
            CountDownCooldownTicks::node(MemoryId::TemptationCooldownTicks),
            CountDownCooldownTicks::node(MemoryId::LongJumpCooldownTicks),
            CountDownCooldownTicks::node(MemoryId::RamCooldownTicks),
        ],
    );
    let idle = ActivitySpec::new(
        Activity::Idle,
        vec![
            (
                0,
                SetEntityLookTargetSometimes::node(player_type(), 6.0, (30, 60)),
            ),
            (0, AnimalMakeLove::node(type_id, 1.0, 2)),
            (1, FollowTemptation::node(FollowTemptation::new(1.25, 2.5))),
            (2, BabyFollowAdult::node((5, 16), 1.25)),
            (
                3,
                BehaviorNode::Gate(crate::entity::ai::brain::behavior::GateBehavior::run_one(
                    Vec::new(),
                    vec![
                        (RandomStroll::node(1.0), 2),
                        (SetWalkTargetFromLookTarget::node(1.0, 3), 2),
                        (DoNothing::node(30, 60), 1),
                    ],
                )),
            ),
        ],
    )
    .with_requirements(vec![
        (
            MemoryId::RamCooldownTicks,
            crate::entity::ai::brain::memory::MemoryStatus::ValuePresent,
        ),
        (
            MemoryId::LongJumpCooldownTicks,
            crate::entity::ai::brain::memory::MemoryStatus::ValuePresent,
        ),
    ]);
    let long_jump = ActivitySpec::new(
        Activity::LongJump,
        vec![
            (
                0,
                crate::entity::ai::brain::behaviors::frog::LongJumpMidJump::node_with_sound(
                    (600, 1200),
                    "minecraft:entity.goat.step",
                ),
            ),
            (1, long_jump_node()),
        ],
    )
    .with_requirements(vec![
        (
            MemoryId::TemptingPlayer,
            crate::entity::ai::brain::memory::MemoryStatus::ValueAbsent,
        ),
        (
            MemoryId::BreedTarget,
            crate::entity::ai::brain::memory::MemoryStatus::ValueAbsent,
        ),
        (
            MemoryId::WalkTarget,
            crate::entity::ai::brain::memory::MemoryStatus::ValueAbsent,
        ),
        (
            MemoryId::LongJumpCooldownTicks,
            crate::entity::ai::brain::memory::MemoryStatus::ValueAbsent,
        ),
    ]);
    let ram = ActivitySpec::new(
        Activity::Ram,
        vec![(0, RamTarget::node()), (1, PrepareRamNearestTarget::node())],
    )
    .with_requirements(vec![
        (
            MemoryId::TemptingPlayer,
            crate::entity::ai::brain::memory::MemoryStatus::ValueAbsent,
        ),
        (
            MemoryId::BreedTarget,
            crate::entity::ai::brain::memory::MemoryStatus::ValueAbsent,
        ),
        (
            MemoryId::RamCooldownTicks,
            crate::entity::ai::brain::memory::MemoryStatus::ValueAbsent,
        ),
    ]);
    BrainSpec {
        sensors: SENSORS,
        activities: vec![core, idle, long_jump, ram],
        core: Activity::Core,
        default: Activity::Idle,
    }
}

/// The goat's `LongJumpToRandomPos`: the shared preferred-block behavior with no preferred
/// blocks (its chance 0 never reads the tag) and the goat's parameters. The landing spot
/// predicate is the frog's (a known difference).
fn long_jump_node() -> BehaviorNode {
    use crate::entity::ai::brain::behaviors::frog::LongJumpToPreferredBlock;
    BehaviorNode::leaf(
        BehaviorKind::LongJumpToPreferredBlock(LongJumpToPreferredBlock {
            time_between_long_jumps: (600, 1200),
            max_long_jump_height: 5,
            max_long_jump_width: 5,
            max_jump_velocity_multiplier: 3.571_428_8,
            jump_sound: "minecraft:entity.goat.long_jump",
            preferred_block_tag: "minecraft:frog_prefer_jump_to",
            preferred_blocks_chance: 0.0,
            jump_candidates: Vec::new(),
            initial_position: None,
            chosen_jump: None,
            find_jump_tries: 0,
            prepare_jump_start: 0,
            not_preferred_jump_candidates: Vec::new(),
            currently_wanting_preferred_ones: false,
        }),
        200,
        200,
    )
}

/// `GoatAi.updateActivity`: the first valid of `RAM`, `LONG_JUMP` and `IDLE`.
pub fn update_activity(brain: &mut crate::entity::ai::brain::Brain) {
    brain.set_active_activity_to_first_valid(&[Activity::Ram, Activity::LongJump, Activity::Idle]);
}

/// The brain of a goat of type `type_id`, built without drawing: the constructor draws the
/// sensor delays from the entity random next.
pub fn register_goals(ai: &mut crate::entity::ai::MobAi, type_id: i32) {
    ai.brain = Some(Box::new(crate::entity::ai::brain::Brain::new(
        &brain_spec(type_id),
        &mut JavaRandom::new(0),
    )));
}
