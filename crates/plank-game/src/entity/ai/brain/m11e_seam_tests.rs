//! Tests of the M11e brain seam: the sensor registry, the source-faithful routing of the
//! reserved village behaviors, the complete neutral villager spec and its zero-draw
//! contract.

use super::BrainSpec;
use super::activity::Activity;
use super::behavior::{BehaviorKind, BehaviorNode, OneShotKind, OrderPolicy};
use super::behaviors::NO_TIMEOUT;
use super::behaviors::villager::VillagerBehavior;
use super::behaviors::villager_daily::{
    ClosestHomeAsWalkTarget, JumpOnBed, SetWalkTargetFromBlockMemory, SleepInBed, VillageStroll,
};
use super::behaviors::villager_social::{
    GiveGiftToHeroState, ShowTradesToPlayerState, TradeWithVillagerState,
};
use super::memory::{Memories, MemoryId, MemoryStatus};
use super::sensor::SensorKind;
use super::villager::{ADULT_SCHEDULE, BABY_SCHEDULE, SENSORS, neutral_farmer_spec, neutral_spec};

#[test]
fn m11e_seam_sensor_registry() {
    let cases: &[(SensorKind, &str, i32, &[MemoryId])] = &[
        (
            SensorKind::NearestBed,
            "nearest_bed",
            20,
            &[MemoryId::NearestBed],
        ),
        (
            SensorKind::VillagerHostiles,
            "villager_hostiles",
            20,
            &[
                MemoryId::NearestHostile,
                MemoryId::NearestVisibleLivingEntities,
            ],
        ),
        (
            SensorKind::VillagerBabies,
            "villager_babies",
            20,
            &[MemoryId::VisibleVillagerBabies],
        ),
        (
            SensorKind::SecondaryPois,
            "secondary_pois",
            40,
            &[MemoryId::SecondaryJobSite],
        ),
        (
            SensorKind::GolemDetected,
            "golem_detected",
            200,
            &[
                MemoryId::NearestLivingEntities,
                MemoryId::GolemDetectedRecently,
            ],
        ),
    ];
    for &(kind, name, rate, memories) in cases {
        assert_eq!(kind.name(), name);
        assert_eq!(kind.scan_rate(), rate, "{name}");
        assert_eq!(kind.requires(), memories, "{name}");
    }
    assert_eq!(SENSORS.len(), 9);
}

/// A timed source behavior: its duration range and its `entryCondition`.
struct TimedCase {
    kind: VillagerBehavior,
    duration: (i32, i32),
    entry: &'static [(MemoryId, MemoryStatus)],
}

/// A one-shot source behavior and the memories its accessors read.
struct OneShotCase {
    kind: VillagerBehavior,
    required: &'static [MemoryId],
}

const TIMED: &[TimedCase] = &[
    TimedCase {
        kind: VillagerBehavior::VillagerPanicTrigger,
        duration: (60, 60),
        entry: &[],
    },
    TimedCase {
        kind: VillagerBehavior::LookAndFollowTradingPlayerSink,
        duration: (NO_TIMEOUT, NO_TIMEOUT),
        entry: &[
            (MemoryId::WalkTarget, MemoryStatus::Registered),
            (MemoryId::LookTarget, MemoryStatus::Registered),
        ],
    },
    TimedCase {
        kind: VillagerBehavior::GoToPotentialJobSite,
        duration: (1200, 1200),
        entry: &[(MemoryId::PotentialJobSite, MemoryStatus::ValuePresent)],
    },
    TimedCase {
        kind: VillagerBehavior::work_at_poi(),
        duration: (60, 60),
        entry: &[
            (MemoryId::JobSite, MemoryStatus::ValuePresent),
            (MemoryId::LookTarget, MemoryStatus::Registered),
        ],
    },
    TimedCase {
        kind: VillagerBehavior::WORK_AT_COMPOSTER,
        duration: (60, 60),
        entry: &[
            (MemoryId::JobSite, MemoryStatus::ValuePresent),
            (MemoryId::LookTarget, MemoryStatus::Registered),
        ],
    },
    TimedCase {
        kind: VillagerBehavior::HARVEST_FARMLAND,
        duration: (60, 60),
        entry: &[
            (MemoryId::LookTarget, MemoryStatus::ValueAbsent),
            (MemoryId::WalkTarget, MemoryStatus::ValueAbsent),
            (MemoryId::SecondaryJobSite, MemoryStatus::ValuePresent),
        ],
    },
    TimedCase {
        kind: VillagerBehavior::USE_BONEMEAL,
        duration: (60, 60),
        entry: &[
            (MemoryId::LookTarget, MemoryStatus::ValueAbsent),
            (MemoryId::WalkTarget, MemoryStatus::ValueAbsent),
        ],
    },
    TimedCase {
        kind: VillagerBehavior::ShowTradesToPlayer(ShowTradesToPlayerState::NEW),
        duration: (400, 1600),
        entry: &[(MemoryId::InteractionTarget, MemoryStatus::ValuePresent)],
    },
    TimedCase {
        kind: VillagerBehavior::GiveGiftToHero(GiveGiftToHeroState::NEW),
        duration: (100, 100),
        entry: &[
            (MemoryId::WalkTarget, MemoryStatus::Registered),
            (MemoryId::LookTarget, MemoryStatus::Registered),
            (MemoryId::InteractionTarget, MemoryStatus::Registered),
            (MemoryId::NearestVisiblePlayer, MemoryStatus::ValuePresent),
        ],
    },
    TimedCase {
        kind: VillagerBehavior::JumpOnBed(JumpOnBed::INITIAL),
        duration: (NO_TIMEOUT, NO_TIMEOUT),
        entry: &[
            (MemoryId::NearestBed, MemoryStatus::ValuePresent),
            (MemoryId::WalkTarget, MemoryStatus::ValueAbsent),
        ],
    },
    TimedCase {
        kind: VillagerBehavior::SleepInBed(SleepInBed::INITIAL),
        duration: (NO_TIMEOUT, NO_TIMEOUT),
        entry: &[
            (MemoryId::Home, MemoryStatus::ValuePresent),
            (MemoryId::LastWoken, MemoryStatus::Registered),
            (MemoryId::LastSlept, MemoryStatus::Registered),
            (MemoryId::WalkTarget, MemoryStatus::Registered),
            (MemoryId::CantReachWalkTargetSince, MemoryStatus::Registered),
        ],
    },
    TimedCase {
        kind: VillagerBehavior::TradeWithVillager(TradeWithVillagerState::NEW),
        duration: (60, 60),
        entry: &[
            (MemoryId::InteractionTarget, MemoryStatus::ValuePresent),
            (
                MemoryId::NearestVisibleLivingEntities,
                MemoryStatus::ValuePresent,
            ),
        ],
    },
    TimedCase {
        kind: VillagerBehavior::VillagerMakeLove(
            super::behaviors::villager_breed::VillagerMakeLoveState::NEW,
        ),
        duration: (350, 350),
        entry: &[
            (MemoryId::BreedTarget, MemoryStatus::ValuePresent),
            (
                MemoryId::NearestVisibleLivingEntities,
                MemoryStatus::ValuePresent,
            ),
        ],
    },
    TimedCase {
        kind: VillagerBehavior::CelebrateVillagersSurvivedRaid(
            super::behaviors::villager_raid::CelebrateState::NEW,
        ),
        duration: (600, 600),
        entry: &[],
    },
];

const ONE_SHOT: &[OneShotCase] = &[
    OneShotCase {
        kind: VillagerBehavior::WakeUp,
        required: &[],
    },
    OneShotCase {
        kind: VillagerBehavior::ReactToBell,
        required: &[MemoryId::HeardBellTime],
    },
    OneShotCase {
        kind: VillagerBehavior::SetRaidStatus,
        required: &[],
    },
    OneShotCase {
        kind: VillagerBehavior::ValidateNearbyPoi(MemoryId::JobSite),
        required: &[MemoryId::JobSite],
    },
    OneShotCase {
        kind: VillagerBehavior::PoiCompetitorScan,
        required: &[MemoryId::JobSite, MemoryId::NearestLivingEntities],
    },
    OneShotCase {
        kind: VillagerBehavior::acquire_poi(MemoryId::PotentialJobSite),
        required: &[MemoryId::JobSite, MemoryId::PotentialJobSite],
    },
    OneShotCase {
        kind: VillagerBehavior::YieldJobSite,
        required: &[
            MemoryId::PotentialJobSite,
            MemoryId::JobSite,
            MemoryId::NearestLivingEntities,
            MemoryId::WalkTarget,
            MemoryId::LookTarget,
        ],
    },
    OneShotCase {
        kind: VillagerBehavior::AssignProfessionFromJobSite,
        required: &[MemoryId::PotentialJobSite, MemoryId::JobSite],
    },
    OneShotCase {
        kind: VillagerBehavior::ResetProfession,
        required: &[MemoryId::JobSite],
    },
    OneShotCase {
        kind: VillagerBehavior::stroll_to_poi_list(),
        required: &[
            MemoryId::WalkTarget,
            MemoryId::SecondaryJobSite,
            MemoryId::JobSite,
        ],
    },
    OneShotCase {
        kind: VillagerBehavior::SetWalkTargetFromBlockMemory(
            SetWalkTargetFromBlockMemory::job_site(),
        ),
        required: &[
            MemoryId::CantReachWalkTargetSince,
            MemoryId::WalkTarget,
            MemoryId::JobSite,
        ],
    },
    OneShotCase {
        kind: VillagerBehavior::UpdateActivityFromSchedule,
        required: &[],
    },
    OneShotCase {
        kind: VillagerBehavior::PlayTagWithOtherKids,
        required: &[
            MemoryId::VisibleVillagerBabies,
            MemoryId::WalkTarget,
            MemoryId::LookTarget,
            MemoryId::InteractionTarget,
        ],
    },
    OneShotCase {
        kind: VillagerBehavior::VillageBoundRandomStroll(VillageStroll::INITIAL),
        required: &[MemoryId::WalkTarget],
    },
    OneShotCase {
        kind: VillagerBehavior::SetClosestHomeAsWalkTarget(ClosestHomeAsWalkTarget::new(0.5)),
        required: &[MemoryId::WalkTarget, MemoryId::Home],
    },
    OneShotCase {
        kind: VillagerBehavior::InsideBrownianWalk,
        required: &[MemoryId::WalkTarget],
    },
    OneShotCase {
        kind: VillagerBehavior::GoToClosestVillage,
        required: &[MemoryId::WalkTarget],
    },
    OneShotCase {
        kind: VillagerBehavior::SocializeAtBell,
        required: &[
            MemoryId::WalkTarget,
            MemoryId::LookTarget,
            MemoryId::MeetingPoint,
            MemoryId::NearestVisibleLivingEntities,
            MemoryId::InteractionTarget,
        ],
    },
    OneShotCase {
        kind: VillagerBehavior::VillagerCalmDown,
        required: &[
            MemoryId::HurtBy,
            MemoryId::HurtByEntity,
            MemoryId::NearestHostile,
        ],
    },
    OneShotCase {
        kind: VillagerBehavior::RingBell,
        required: &[MemoryId::MeetingPoint],
    },
    OneShotCase {
        kind: VillagerBehavior::MoveToSkySeeingSpot,
        required: &[MemoryId::WalkTarget],
    },
    OneShotCase {
        kind: VillagerBehavior::LocateHidingPlace(
            super::behaviors::villager_raid::LocateHidingPlace::HIDE,
        ),
        required: &[
            MemoryId::WalkTarget,
            MemoryId::Home,
            MemoryId::HidingPlace,
            MemoryId::Path,
            MemoryId::LookTarget,
            MemoryId::BreedTarget,
            MemoryId::InteractionTarget,
        ],
    },
    OneShotCase {
        kind: VillagerBehavior::ResetRaidStatus,
        required: &[],
    },
    OneShotCase {
        kind: VillagerBehavior::SetHiddenState(
            super::behaviors::villager_raid::SetHiddenStateState::NEW,
        ),
        required: &[MemoryId::HidingPlace, MemoryId::HeardBellTime],
    },
];

#[test]
fn m11e_seam_villager_behavior_routing_matches_source() {
    for case in TIMED {
        let kind = case.kind.clone();
        let name = kind.name();
        assert!(kind.is_timed(), "{name}");
        let BehaviorNode::Leaf(leaf) = kind.clone().node() else {
            panic!("{name} is not a timed leaf");
        };
        assert_eq!(leaf.min_duration, case.duration.0, "{name}");
        assert_eq!(leaf.max_duration, case.duration.1, "{name}");
        assert_eq!(leaf.behavior, BehaviorKind::Villager(kind), "{name}");
        assert_eq!(leaf.behavior.java_name(), name);
        assert_eq!(case.kind.durations(), case.duration);
    }
    for case in ONE_SHOT {
        let kind = case.kind.clone();
        let name = kind.name();
        assert!(!kind.is_timed(), "{name}");
        let BehaviorNode::OneShot(OneShotKind::Villager(dispatched)) = kind.clone().node() else {
            panic!("{name} is not a one-shot");
        };
        assert_eq!(dispatched, kind, "{name}");
        assert_eq!(OneShotKind::Villager(kind).java_name(), name);
    }
    assert_eq!(TIMED.len() + ONE_SHOT.len(), 38);
    assert_eq!(VillagerBehavior::ALL.len(), 38);
    let mut all = TIMED
        .iter()
        .map(|case| case.kind.clone())
        .chain(ONE_SHOT.iter().map(|case| case.kind.clone()))
        .collect::<Vec<_>>();
    all.sort_by_key(VillagerBehavior::name);
    let mut reserved = VillagerBehavior::ALL.to_vec();
    reserved.sort_by_key(VillagerBehavior::name);
    assert_eq!(all, reserved);
    let mut names = std::collections::HashSet::new();
    for kind in &all {
        assert!(names.insert(kind.name()));
    }
}

#[test]
fn m11e_seam_villager_behavior_memories_match_source() {
    for case in TIMED {
        let kind = case.kind.clone();
        let name = kind.name();
        assert_eq!(kind.entry_condition(), case.entry, "{name}");
        let mut registered = Vec::new();
        kind.node()
            .required_memories(&mut |memory| registered.push(memory));
        let expected: Vec<MemoryId> = case.entry.iter().map(|&(memory, _)| memory).collect();
        assert_eq!(registered, expected, "{name}");
    }
    for case in ONE_SHOT {
        let kind = case.kind.clone();
        let name = kind.name();
        let mut registered = Vec::new();
        kind.node()
            .required_memories(&mut |memory| registered.push(memory));
        assert_eq!(registered, case.required, "{name}");
    }
}

fn activity(spec: &BrainSpec, wanted: Activity) -> &super::activity::ActivitySpec {
    spec.activities
        .iter()
        .find(|activity| activity.activity == wanted)
        .unwrap_or_else(|| panic!("no {} activity", wanted.name()))
}

fn collect_names(node: &BehaviorNode, out: &mut Vec<&'static str>) {
    match node {
        BehaviorNode::Leaf(leaf) => out.push(leaf.behavior.java_name()),
        BehaviorNode::OneShot(one_shot) => collect_one_shot_names(one_shot, out),
        BehaviorNode::Gate(gate) => {
            for (child, _) in &gate.children {
                collect_names(child, out);
            }
        }
        _ => {}
    }
}

fn collect_one_shot_names(one_shot: &OneShotKind, out: &mut Vec<&'static str>) {
    match one_shot {
        OneShotKind::TriggerIf(_, inner) => collect_one_shot_names(inner, out),
        OneShotKind::TriggerOneShuffled(children) => {
            for (child, _) in children {
                collect_one_shot_names(child, out);
            }
        }
        other => out.push(other.java_name()),
    }
}

fn spec_names(spec: &BrainSpec) -> std::collections::BTreeSet<&'static str> {
    let mut names = Vec::new();
    for activity in &spec.activities {
        for (_, node) in &activity.behaviors {
            collect_names(node, &mut names);
        }
    }
    names.into_iter().collect()
}

/// Every behavior name the adult, non-farmer packages reach.
const ADULT_NAMES: &[&str] = &[
    "AcquirePoi",
    "AssignProfessionFromJobSite",
    "CelebrateVillagersSurvivedRaid",
    "DoNothing",
    "GiveGiftToHero",
    "GoToClosestVillage",
    "GoToPotentialJobSite",
    "GoToWantedItem",
    "HarvestFarmland",
    "InsideBrownianWalk",
    "InteractWith",
    "InteractWithDoor",
    "JumpOnBed",
    "LocateHidingPlace",
    "LookAndFollowTradingPlayerSink",
    "LookAtTargetSink",
    "MoveToSkySeeingSpot",
    "MoveToTargetSink",
    "PoiCompetitorScan",
    "ReactToBell",
    "ResetProfession",
    "ResetRaidStatus",
    "RingBell",
    "SetClosestHomeAsWalkTarget",
    "SetEntityLookTarget",
    "SetHiddenState",
    "SetLookAndInteract",
    "SetRaidStatus",
    "SetWalkTargetAwayFrom",
    "SetWalkTargetFromBlockMemory",
    "SetWalkTargetFromLookTarget",
    "ShowTradesToPlayer",
    "SleepInBed",
    "SocializeAtBell",
    "StrollAroundPoi",
    "StrollToPoi",
    "StrollToPoiList",
    "Swim",
    "TradeWithVillager",
    "UpdateActivityFromSchedule",
    "UseBonemeal",
    "ValidateNearbyPoi",
    "VillageBoundRandomStroll",
    "VillagerCalmDown",
    "VillagerMakeLove",
    "VillagerPanicTrigger",
    "WakeUp",
    "WorkAtPoi",
    "YieldJobSite",
];

#[test]
fn m11e_seam_villager_spec_matches_source_packages() {
    let adult = neutral_spec(false);
    let baby = neutral_spec(true);
    let farmer = neutral_farmer_spec();

    assert_eq!(adult.sensors, SENSORS);
    assert_eq!(adult.core, Activity::Core);
    assert_eq!(adult.default, Activity::Idle);

    let order = |spec: &BrainSpec| {
        spec.activities
            .iter()
            .map(|activity| activity.activity)
            .collect::<Vec<_>>()
    };
    // Villager.java adds the child package first, then CORE, MEET, REST, IDLE, PANIC,
    // PRE_RAID, RAID and HIDE.
    assert_eq!(
        order(&adult),
        vec![
            Activity::Work,
            Activity::Core,
            Activity::Meet,
            Activity::Rest,
            Activity::Idle,
            Activity::Panic,
            Activity::PreRaid,
            Activity::Raid,
            Activity::Hide,
        ]
    );
    assert_eq!(
        order(&baby),
        vec![
            Activity::Play,
            Activity::Core,
            Activity::Meet,
            Activity::Rest,
            Activity::Idle,
            Activity::Panic,
            Activity::PreRaid,
            Activity::Raid,
            Activity::Hide,
        ]
    );

    assert_eq!(
        activity(&adult, Activity::Work).requirements,
        vec![(MemoryId::JobSite, MemoryStatus::ValuePresent)]
    );
    assert_eq!(
        activity(&adult, Activity::Meet).requirements,
        vec![(MemoryId::MeetingPoint, MemoryStatus::ValuePresent)]
    );
    assert!(activity(&adult, Activity::Core).requirements.is_empty());

    let names = spec_names(&adult);
    for expected in ADULT_NAMES {
        assert!(names.contains(expected), "missing {expected}");
    }
    assert_eq!(names.len(), ADULT_NAMES.len());

    let farmer_names = spec_names(&farmer);
    assert!(farmer_names.contains("WorkAtComposter"));
    assert!(!farmer_names.contains("WorkAtPoi"));
    let baby_names = spec_names(&baby);
    assert!(baby_names.contains("PlayTagWithOtherKids"));
    for work_only in [
        "WorkAtPoi",
        "HarvestFarmland",
        "UseBonemeal",
        "StrollToPoi",
        "StrollToPoiList",
    ] {
        assert!(!baby_names.contains(work_only), "baby has {work_only}");
    }

    assert_eq!(ADULT_SCHEDULE[1], (2000, Activity::Work));
    assert_eq!(BABY_SCHEDULE[1], (3000, Activity::Play));
}

#[test]
fn m11e_seam_villager_spec_has_source_gates() {
    let adult = neutral_spec(false);
    let work = activity(&adult, Activity::Work);
    let work_gate = work
        .behaviors
        .iter()
        .find_map(|(priority, node)| match node {
            BehaviorNode::Gate(gate)
                if *priority == 5
                    && gate.order == OrderPolicy::Shuffled
                    && gate.children.len() == 6 =>
            {
                Some(gate)
            }
            _ => None,
        })
        .expect("the work RunOne gate");
    assert_eq!(
        work_gate
            .children
            .iter()
            .map(|(_, weight)| *weight)
            .collect::<Vec<_>>(),
        vec![7, 2, 5, 5, 5, 7]
    );
    let farmer_spec = neutral_farmer_spec();
    let farmer_gate = activity(&farmer_spec, Activity::Work)
        .behaviors
        .iter()
        .find_map(|(priority, node)| match node {
            BehaviorNode::Gate(gate)
                if *priority == 5
                    && gate.order == OrderPolicy::Shuffled
                    && gate.children.len() == 6 =>
            {
                Some(gate)
            }
            _ => None,
        })
        .expect("the farmer work RunOne gate");
    assert_eq!(
        farmer_gate
            .children
            .iter()
            .map(|(_, weight)| *weight)
            .collect::<Vec<_>>(),
        vec![7, 2, 5, 5, 2, 4]
    );

    let meet = activity(&adult, Activity::Meet);
    assert!(meet.behaviors.iter().any(|(_, node)| matches!(
        node,
        BehaviorNode::OneShot(OneShotKind::TriggerOneShuffled(children)) if children.len() == 2
    )));
    let trade_gate = meet
        .behaviors
        .iter()
        .find_map(|(_, node)| match node {
            BehaviorNode::Gate(gate) if gate.order == OrderPolicy::Ordered => Some(gate),
            _ => None,
        })
        .expect("the meet trade GateBehavior");
    assert_eq!(trade_gate.exit_erased, vec![MemoryId::InteractionTarget]);

    let idle = activity(&adult, Activity::Idle);
    let ordered_exits = idle
        .behaviors
        .iter()
        .filter_map(|(_, node)| match node {
            BehaviorNode::Gate(gate) if gate.order == OrderPolicy::Ordered => {
                Some(&gate.exit_erased)
            }
            _ => None,
        })
        .flatten()
        .collect::<Vec<_>>();
    assert!(ordered_exits.contains(&&MemoryId::InteractionTarget));
    assert!(ordered_exits.contains(&&MemoryId::BreedTarget));

    let raid = activity(&adult, Activity::Raid);
    assert_eq!(
        raid.behaviors
            .iter()
            .filter(|(_, node)| matches!(node, BehaviorNode::OneShot(OneShotKind::TriggerIf(..))))
            .count(),
        2
    );
}

#[test]
fn m11e_seam_villager_spec_registers_required_memories_without_extra_draws() {
    use crate::util::java_random::JavaRandom;

    let spec = neutral_spec(false);
    let mut e = JavaRandom::new(1234);
    let mut reference = JavaRandom::new(1234);
    let brain = super::Brain::new(&spec, &mut e);
    for &kind in SENSORS {
        reference.next_int(kind.scan_rate());
    }
    assert_eq!(e.next_int(10000), reference.next_int(10000));

    for memory in [
        MemoryId::Home,
        MemoryId::JobSite,
        MemoryId::PotentialJobSite,
        MemoryId::MeetingPoint,
        MemoryId::SecondaryJobSite,
        MemoryId::NearestLivingEntities,
        MemoryId::NearestVisibleLivingEntities,
        MemoryId::VisibleVillagerBabies,
        MemoryId::NearestPlayers,
        MemoryId::NearestVisiblePlayer,
        MemoryId::WalkTarget,
        MemoryId::LookTarget,
        MemoryId::InteractionTarget,
        MemoryId::BreedTarget,
        MemoryId::Path,
        MemoryId::DoorsToClose,
        MemoryId::NearestBed,
        MemoryId::HurtBy,
        MemoryId::HurtByEntity,
        MemoryId::NearestHostile,
        MemoryId::HidingPlace,
        MemoryId::HeardBellTime,
        MemoryId::CantReachWalkTargetSince,
        MemoryId::GolemDetectedRecently,
        MemoryId::LastSlept,
        MemoryId::LastWoken,
        MemoryId::NearestVisibleWantedItem,
    ] {
        assert!(brain.memories.is_registered(memory), "{}", memory.name());
    }
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one table-driven check over the seam's neutral dispatch"
)]
fn m11e_seam_villager_behaviors_do_not_draw_or_mutate_memories() {
    use crate::entity::ai::control::{JumpControl, LookControl, MoveControl};
    use crate::entity::ai::sensing::Sensing;
    use crate::entity::ai::{AiCx, RecordingNavigator};
    use crate::entity::mob::MobCtx;
    use crate::entity::players::NoPlayers;
    use crate::loot::random::RandomSource;
    use crate::world::memory::MemoryWorld;
    use plank_types::Vec3;

    // Every one-shot of the still-neutral packages stays inert through its dispatch. BA's
    // filled daily behaviors (which can act in this bare level) are covered by BA's own
    // tests: the schedule update, the village stroll and the closest-village walk.
    fn filled_by_ba(kind: &VillagerBehavior) -> bool {
        matches!(
            kind,
            VillagerBehavior::UpdateActivityFromSchedule
                | VillagerBehavior::VillageBoundRandomStroll(_)
                | VillagerBehavior::GoToClosestVillage
        )
    }

    // RB's raid reactions act in this bare level (or draw the level random): they are
    // covered by RB's own tests.
    fn filled_by_rb(kind: &VillagerBehavior) -> bool {
        matches!(
            kind,
            VillagerBehavior::VillagerPanicTrigger
                | VillagerBehavior::VillagerCalmDown
                | VillagerBehavior::ReactToBell
                | VillagerBehavior::SetRaidStatus
                | VillagerBehavior::ResetRaidStatus
                | VillagerBehavior::RingBell
                | VillagerBehavior::MoveToSkySeeingSpot
                | VillagerBehavior::LocateHidingPlace(_)
                | VillagerBehavior::SetHiddenState(_)
                | VillagerBehavior::CelebrateVillagersSurvivedRaid(_)
        )
    }

    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:villager", Vec3::new(0.5, 64.0, 0.5));
    let mut players = NoPlayers;
    let mut mob = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    let mut nav = RecordingNavigator::default();
    let mut moves = MoveControl::default();
    let mut look = LookControl::default();
    let mut jump = JumpControl::default();
    let mut sensing = Sensing::default();
    let mut cx = AiCx {
        mob: &mut mob,
        nav: &mut nav,
        moves: &mut moves,
        look: &mut look,
        jump: &mut jump,
        sensing: &mut sensing,
    };

    let mut memories = Memories::default();
    for case in ONE_SHOT {
        if filled_by_ba(&case.kind) || filled_by_rb(&case.kind) {
            continue;
        }
        let mut kind = case.kind.clone();
        let original = memories.clone();
        assert!(!kind.trigger(&mut cx, &mut memories, 0), "{}", kind.name());
        assert_eq!(memories, original, "{}", kind.name());
    }

    // Every timed leaf refuses to start, with every required memory registered or not,
    // and neither draws a duration nor changes a memory.
    for case in TIMED {
        if filled_by_rb(&case.kind) {
            continue;
        }
        for register_required in [false, true] {
            let mut memories = Memories::default();
            if register_required {
                for &(memory, _) in case.entry {
                    memories.register(memory);
                }
            }
            let original = memories.clone();
            let mut e = cx.mob.e().clone();
            let mut g = cx.mob.g().clone();
            let mut l = cx.mob.l().clone();
            let mut node = case.kind.clone().node();
            assert!(
                !node.try_start(&mut cx, &mut memories, 0),
                "{}",
                case.kind.name()
            );
            assert_eq!(memories, original, "{}", case.kind.name());
            assert_eq!(
                cx.mob.e().next_int(10000),
                e.next_int(10000),
                "{}",
                case.kind.name()
            );
            assert_eq!(
                cx.mob.g().next_int(10000),
                g.next_int(10000),
                "{}",
                case.kind.name()
            );
            assert_eq!(
                cx.mob.l().next_int_bounded(10000),
                l.next_int_bounded(10000),
                "{}",
                case.kind.name()
            );
            node.tick_or_stop(&mut cx, &mut memories, 0);
            assert_eq!(memories, original, "{}", case.kind.name());
        }
    }
}
