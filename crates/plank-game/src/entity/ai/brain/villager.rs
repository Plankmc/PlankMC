//! Villager brain reservation. This spec is not installed on an entity until VC and
//! the behavior packages replace the neutral entries.
//!
//! The packages mirror `VillagerGoalPackages` (26.3): every activity in the order
//! `Villager.java` adds it, each source behavior with its priority, the source gates
//! (`RunOne`, `GateBehavior`, `TriggerGate.triggerOneShuffled`, `BehaviorBuilder`
//! `sequence`/`triggerIf`) and the source's requirements. Behaviors are neutral: no
//! reserved entry starts, draws a random value or changes a memory.

use plank_data::entities::MobCategory;

use super::BrainSpec;
use super::activity::{Activity, ActivitySpec};
use super::behavior::{BehaviorNode, GateBehavior, OneShotKind, OrderPolicy, RunningPolicy};
use super::behaviors::avoid::SetWalkTargetAwayFrom;
use super::behaviors::door::InteractWithDoor;
use super::behaviors::idle::DoNothing;
use super::behaviors::interact::{
    EntityFilter, InteractWith, SetEntityLookTarget, SetLookAndInteract,
};
use super::behaviors::items::GoToWantedItem;
use super::behaviors::look::LookAtTargetSink;
use super::behaviors::memory_ops::{MobPredicate, not_sleeping};
use super::behaviors::swim::Swim;
use super::behaviors::villager::VillagerBehavior as V;
use super::behaviors::villager_breed::VillagerMakeLoveState;
use super::behaviors::villager_daily::{
    ClosestHomeAsWalkTarget, JumpOnBed, SetWalkTargetFromBlockMemory, SleepInBed, VillageStroll,
};
use super::behaviors::villager_social::{
    GiveGiftToHeroState, ShowTradesToPlayerState, TradeWithVillagerState,
};
use super::behaviors::walk::{MoveToTargetSink, SetWalkTargetFromLookTarget};
use super::memory::{MemoryId, MemoryStatus};
use super::sensor::SensorKind;
use crate::entity::mob::kinds::piglin_brute_ai::{StrollAroundPoi, StrollToPoi};

/// The source provider's sensor order.
pub const SENSORS: &[SensorKind] = &[
    SensorKind::NearestLivingEntities,
    SensorKind::NearestPlayers,
    SensorKind::NearestItems,
    SensorKind::NearestBed,
    SensorKind::HurtBy,
    SensorKind::VillagerHostiles,
    SensorKind::VillagerBabies,
    SensorKind::SecondaryPois,
    SensorKind::GolemDetected,
];

/// The adult activity timeline, in ticks within the overworld day.
pub const ADULT_SCHEDULE: &[(i32, Activity)] = &[
    (10, Activity::Idle),
    (2000, Activity::Work),
    (9000, Activity::Meet),
    (11000, Activity::Idle),
    (12000, Activity::Rest),
];

/// The baby activity timeline, in ticks within the overworld day.
pub const BABY_SCHEDULE: &[(i32, Activity)] = &[
    (10, Activity::Idle),
    (3000, Activity::Play),
    (6000, Activity::Idle),
    (10000, Activity::Play),
    (12000, Activity::Rest),
];

/// The speed modifier every villager package is built with (`Villager.java`).
const SPEED: f32 = 0.5;

/// Constructs an inert spec, without drawing random numbers or starting behaviors.
/// Its nodes are reservations, not the source's final priorities or gates.
pub fn neutral_spec(baby: bool) -> BrainSpec {
    neutral_spec_with(baby, false)
}

/// The neutral spec of an adult farmer: the source's work package depends on the
/// profession (`WorkAtComposter` and the farmer weights instead of `WorkAtPoi`).
pub fn neutral_farmer_spec() -> BrainSpec {
    neutral_spec_with(false, true)
}

fn neutral_spec_with(baby: bool, farmer: bool) -> BrainSpec {
    let mut activities = Vec::new();
    if baby {
        activities.push(play_package());
    } else {
        activities.push(work_package(farmer));
    }
    activities.push(core_package());
    activities.push(meet_package());
    activities.push(rest_package());
    activities.push(idle_package());
    activities.push(panic_package());
    activities.push(pre_raid_package());
    activities.push(raid_package());
    activities.push(hide_package());
    BrainSpec {
        sensors: SENSORS,
        activities,
        core: Activity::Core,
        default: Activity::Idle,
    }
}

fn core_package() -> ActivitySpec {
    ActivitySpec::new(
        Activity::Core,
        vec![
            (0, Swim::node(0.8)),
            (0, InteractWithDoor::node()),
            (0, LookAtTargetSink::node(45, 90)),
            (0, V::VillagerPanicTrigger.node()),
            (0, V::WakeUp.node()),
            (0, V::ReactToBell.node()),
            (0, V::SetRaidStatus.node()),
            (0, V::ValidateNearbyPoi(MemoryId::JobSite).node()),
            (0, V::ValidateNearbyPoi(MemoryId::PotentialJobSite).node()),
            (1, MoveToTargetSink::node(150, 250)),
            (2, V::PoiCompetitorScan.node()),
            (3, V::LookAndFollowTradingPlayerSink.node()),
            (
                5,
                GoToWantedItem::node(Some(MobPredicate(not_sleeping)), SPEED, false, 4),
            ),
            (6, V::acquire_poi(MemoryId::PotentialJobSite).node()),
            (7, V::GoToPotentialJobSite.node()),
            (8, V::YieldJobSite.node()),
            (10, V::acquire_poi(MemoryId::Home).node()),
            (10, V::acquire_poi(MemoryId::MeetingPoint).node()),
            (10, V::AssignProfessionFromJobSite.node()),
            (10, V::ResetProfession.node()),
        ],
    )
}

fn work_package(farmer: bool) -> ActivitySpec {
    let work = if farmer {
        (V::WORK_AT_COMPOSTER.node(), 7)
    } else {
        (V::work_at_poi().node(), 7)
    };
    let harvest = if farmer { 2 } else { 5 };
    let bonemeal = if farmer { 4 } else { 7 };
    ActivitySpec::new(
        Activity::Work,
        vec![
            (5, minimal_look()),
            (
                5,
                BehaviorNode::Gate(GateBehavior::run_one(
                    Vec::new(),
                    vec![
                        work,
                        (StrollAroundPoi::node_at(MemoryId::JobSite, 0.4, 4), 2),
                        (StrollToPoi::node_at(MemoryId::JobSite, 0.4, 1, 10), 5),
                        (V::stroll_to_poi_list().node(), 5),
                        (V::HARVEST_FARMLAND.node(), harvest),
                        (V::USE_BONEMEAL.node(), bonemeal),
                    ],
                )),
            ),
            (
                10,
                V::ShowTradesToPlayer(ShowTradesToPlayerState::NEW).node(),
            ),
            (10, SetLookAndInteract::node("minecraft:player", 4)),
            (
                2,
                V::SetWalkTargetFromBlockMemory(SetWalkTargetFromBlockMemory::job_site()).node(),
            ),
            (3, V::GiveGiftToHero(GiveGiftToHeroState::NEW).node()),
            (99, V::UpdateActivityFromSchedule.node()),
        ],
    )
    .with_requirements(vec![(MemoryId::JobSite, MemoryStatus::ValuePresent)])
}

fn play_package() -> ActivitySpec {
    ActivitySpec::new(
        Activity::Play,
        vec![
            (0, MoveToTargetSink::node(80, 120)),
            (5, full_look()),
            (5, V::PlayTagWithOtherKids.node()),
            (
                5,
                BehaviorNode::Gate(GateBehavior::run_one(
                    vec![(MemoryId::VisibleVillagerBabies, MemoryStatus::ValueAbsent)],
                    vec![
                        (InteractWith::node("minecraft:villager", 8, SPEED, 2), 2),
                        (InteractWith::node("minecraft:cat", 8, SPEED, 2), 1),
                        (
                            V::VillageBoundRandomStroll(VillageStroll::INITIAL).node(),
                            1,
                        ),
                        (SetWalkTargetFromLookTarget::node(SPEED, 2), 1),
                        (V::JumpOnBed(JumpOnBed::INITIAL).node(), 2),
                        (DoNothing::node(20, 40), 2),
                    ],
                )),
            ),
            (99, V::UpdateActivityFromSchedule.node()),
        ],
    )
}

fn rest_package() -> ActivitySpec {
    ActivitySpec::new(
        Activity::Rest,
        vec![
            (
                2,
                V::SetWalkTargetFromBlockMemory(SetWalkTargetFromBlockMemory::home()).node(),
            ),
            (3, V::ValidateNearbyPoi(MemoryId::Home).node()),
            (3, V::SleepInBed(SleepInBed::INITIAL).node()),
            (
                5,
                BehaviorNode::Gate(GateBehavior::run_one(
                    vec![(MemoryId::Home, MemoryStatus::ValueAbsent)],
                    vec![
                        (
                            V::SetClosestHomeAsWalkTarget(ClosestHomeAsWalkTarget::new(0.5)).node(),
                            1,
                        ),
                        (V::InsideBrownianWalk.node(), 4),
                        (V::GoToClosestVillage.node(), 2),
                        (DoNothing::node(20, 40), 2),
                    ],
                )),
            ),
            (5, minimal_look()),
            (99, V::UpdateActivityFromSchedule.node()),
        ],
    )
}

fn meet_package() -> ActivitySpec {
    ActivitySpec::new(
        Activity::Meet,
        vec![
            (
                2,
                BehaviorNode::OneShot(OneShotKind::TriggerOneShuffled(vec![
                    (StrollAroundPoi::kind_at(MemoryId::MeetingPoint, 0.4, 40), 2),
                    (OneShotKind::Villager(V::SocializeAtBell), 2),
                ])),
            ),
            (
                10,
                V::ShowTradesToPlayer(ShowTradesToPlayerState::NEW).node(),
            ),
            (10, SetLookAndInteract::node("minecraft:player", 4)),
            (
                2,
                V::SetWalkTargetFromBlockMemory(SetWalkTargetFromBlockMemory::meeting_point())
                    .node(),
            ),
            (3, V::GiveGiftToHero(GiveGiftToHeroState::NEW).node()),
            (3, V::ValidateNearbyPoi(MemoryId::MeetingPoint).node()),
            (
                3,
                BehaviorNode::Gate(GateBehavior::new(
                    Vec::new(),
                    vec![MemoryId::InteractionTarget],
                    OrderPolicy::Ordered,
                    RunningPolicy::RunOne,
                    vec![(V::TradeWithVillager(TradeWithVillagerState::NEW).node(), 1)],
                )),
            ),
            (5, full_look()),
            (99, V::UpdateActivityFromSchedule.node()),
        ],
    )
    .with_requirements(vec![(MemoryId::MeetingPoint, MemoryStatus::ValuePresent)])
}

fn idle_package() -> ActivitySpec {
    ActivitySpec::new(
        Activity::Idle,
        vec![
            (
                2,
                BehaviorNode::Gate(GateBehavior::run_one(
                    Vec::new(),
                    vec![
                        (InteractWith::node("minecraft:villager", 8, SPEED, 2), 2),
                        // The source's breed-target overload of InteractWith reads
                        // BREED_TARGET and requires a breeding pair.
                        (
                            InteractWith::node_breeding("minecraft:villager", 8, SPEED, 2),
                            1,
                        ),
                        (InteractWith::node("minecraft:cat", 8, SPEED, 2), 1),
                        (
                            V::VillageBoundRandomStroll(VillageStroll::INITIAL).node(),
                            1,
                        ),
                        (SetWalkTargetFromLookTarget::node(SPEED, 2), 1),
                        (V::JumpOnBed(JumpOnBed::INITIAL).node(), 1),
                        (DoNothing::node(30, 60), 1),
                    ],
                )),
            ),
            (3, V::GiveGiftToHero(GiveGiftToHeroState::NEW).node()),
            (3, SetLookAndInteract::node("minecraft:player", 4)),
            (
                3,
                V::ShowTradesToPlayer(ShowTradesToPlayerState::NEW).node(),
            ),
            (
                3,
                BehaviorNode::Gate(GateBehavior::new(
                    Vec::new(),
                    vec![MemoryId::InteractionTarget],
                    OrderPolicy::Ordered,
                    RunningPolicy::RunOne,
                    vec![(V::TradeWithVillager(TradeWithVillagerState::NEW).node(), 1)],
                )),
            ),
            (
                3,
                BehaviorNode::Gate(GateBehavior::new(
                    Vec::new(),
                    vec![MemoryId::BreedTarget],
                    OrderPolicy::Ordered,
                    RunningPolicy::RunOne,
                    vec![(V::VillagerMakeLove(VillagerMakeLoveState::NEW).node(), 1)],
                )),
            ),
            (5, full_look()),
            (99, V::UpdateActivityFromSchedule.node()),
        ],
    )
}

fn panic_package() -> ActivitySpec {
    // `speedModifier * 1.5F`.
    let runaway = SPEED * 1.5;
    ActivitySpec::new(
        Activity::Panic,
        vec![
            (0, V::VillagerCalmDown.node()),
            (
                1,
                SetWalkTargetAwayFrom::node(SetWalkTargetAwayFrom::entity(
                    MemoryId::NearestHostile,
                    runaway,
                    6,
                    false,
                )),
            ),
            (
                1,
                SetWalkTargetAwayFrom::node(SetWalkTargetAwayFrom::entity(
                    MemoryId::HurtByEntity,
                    runaway,
                    6,
                    false,
                )),
            ),
            (3, V::VillageBoundRandomStroll(VillageStroll::PANIC).node()),
            (5, minimal_look()),
        ],
    )
}

fn pre_raid_package() -> ActivitySpec {
    ActivitySpec::new(
        Activity::PreRaid,
        vec![
            (0, V::RingBell.node()),
            (
                0,
                BehaviorNode::OneShot(OneShotKind::TriggerOneShuffled(vec![
                    (
                        OneShotKind::Villager(V::SetWalkTargetFromBlockMemory(
                            SetWalkTargetFromBlockMemory::pre_raid_meeting_point(),
                        )),
                        6,
                    ),
                    (
                        OneShotKind::Villager(V::VillageBoundRandomStroll(VillageStroll::PRE_RAID)),
                        2,
                    ),
                ])),
            ),
            (5, minimal_look()),
            (99, V::ResetRaidStatus.node()),
        ],
    )
}

fn raid_package() -> ActivitySpec {
    ActivitySpec::new(
        Activity::Raid,
        vec![
            (
                0,
                BehaviorNode::OneShot(OneShotKind::TriggerIf(
                    MobPredicate(super::behaviors::villager_raid::raid_exists_and_not_victory),
                    Box::new(OneShotKind::TriggerOneShuffled(vec![
                        (OneShotKind::Villager(V::MoveToSkySeeingSpot), 5),
                        (
                            OneShotKind::Villager(V::VillageBoundRandomStroll(VillageStroll::RAID)),
                            2,
                        ),
                    ])),
                )),
            ),
            (
                0,
                V::CelebrateVillagersSurvivedRaid(
                    super::behaviors::villager_raid::CelebrateState::NEW,
                )
                .node(),
            ),
            (
                2,
                BehaviorNode::OneShot(OneShotKind::TriggerIf(
                    MobPredicate(super::behaviors::villager_raid::raid_exists_and_active),
                    Box::new(OneShotKind::Villager(V::LocateHidingPlace(
                        super::behaviors::villager_raid::LocateHidingPlace::RAID,
                    ))),
                )),
            ),
            (5, minimal_look()),
            (99, V::ResetRaidStatus.node()),
        ],
    )
}

fn hide_package() -> ActivitySpec {
    ActivitySpec::new(
        Activity::Hide,
        vec![
            (
                0,
                V::SetHiddenState(super::behaviors::villager_raid::SetHiddenStateState::NEW).node(),
            ),
            (
                1,
                V::LocateHidingPlace(super::behaviors::villager_raid::LocateHidingPlace::HIDE)
                    .node(),
            ),
            (5, minimal_look()),
        ],
    )
}

/// `VillagerGoalPackages.getMinimalLookBehavior`: a shuffled gate over the two
/// look-target one-shots and a do-nothing.
fn minimal_look() -> BehaviorNode {
    BehaviorNode::Gate(GateBehavior::run_one(
        Vec::new(),
        vec![
            (
                SetEntityLookTarget::node(EntityFilter::Type("minecraft:villager"), 8.0),
                2,
            ),
            (
                SetEntityLookTarget::node(EntityFilter::Type("minecraft:player"), 8.0),
                2,
            ),
            (DoNothing::node(30, 60), 8),
        ],
    ))
}

/// `VillagerGoalPackages.getFullLookBehavior`: the minimal set plus every other
/// entity category the source looks at, with its weights.
fn full_look() -> BehaviorNode {
    BehaviorNode::Gate(GateBehavior::run_one(
        Vec::new(),
        vec![
            (
                SetEntityLookTarget::node(EntityFilter::Type("minecraft:cat"), 8.0),
                8,
            ),
            (
                SetEntityLookTarget::node(EntityFilter::Type("minecraft:villager"), 8.0),
                2,
            ),
            (
                SetEntityLookTarget::node(EntityFilter::Type("minecraft:player"), 8.0),
                2,
            ),
            (
                SetEntityLookTarget::node(EntityFilter::Category(MobCategory::Creature), 8.0),
                1,
            ),
            (
                SetEntityLookTarget::node(EntityFilter::Category(MobCategory::WaterCreature), 8.0),
                1,
            ),
            (
                SetEntityLookTarget::node(EntityFilter::Category(MobCategory::Axolotls), 8.0),
                1,
            ),
            (
                SetEntityLookTarget::node(
                    EntityFilter::Category(MobCategory::UndergroundWaterCreature),
                    8.0,
                ),
                1,
            ),
            (
                SetEntityLookTarget::node(EntityFilter::Category(MobCategory::WaterAmbient), 8.0),
                1,
            ),
            (
                SetEntityLookTarget::node(EntityFilter::Category(MobCategory::Monster), 8.0),
                1,
            ),
            (DoNothing::node(30, 60), 2),
        ],
    ))
}
