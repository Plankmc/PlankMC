//! Villager brain reservation. This spec is not installed on an entity until VC and
//! the behavior packages replace the neutral entries.

use super::BrainSpec;
use super::activity::{Activity, ActivitySpec};
use super::behaviors::villager::VillagerBehavior as V;
use super::memory::{MemoryId, MemoryStatus};
use super::sensor::SensorKind;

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

/// Constructs an inert spec, without drawing random numbers or starting behaviors.
/// Its nodes are reservations, not the source's final priorities or gates.
pub fn neutral_spec(baby: bool) -> BrainSpec {
    let mut activities = vec![
        ActivitySpec::new(
            Activity::Core,
            vec![
                (0, V::VillagerPanicTrigger.node()),
                (0, V::WakeUp.node()),
                (0, V::ReactToBell.node()),
                (0, V::SetRaidStatus.node()),
                (0, V::ValidateNearbyPoi.node()),
                (2, V::PoiCompetitorScan.node()),
                (3, V::LookAndFollowTradingPlayerSink.node()),
                (6, V::AcquirePoi.node()),
                (7, V::GoToPotentialJobSite.node()),
                (8, V::YieldJobSite.node()),
                (10, V::AssignProfessionFromJobSite.node()),
                (10, V::ResetProfession.node()),
            ],
        ),
        ActivitySpec::new(
            Activity::Rest,
            vec![
                (2, V::SetWalkTargetFromBlockMemory.node()),
                (3, V::SleepInBed.node()),
                (5, V::SetClosestHomeAsWalkTarget.node()),
                (5, V::InsideBrownianWalk.node()),
                (5, V::GoToClosestVillage.node()),
            ],
        ),
        ActivitySpec::new(
            Activity::Meet,
            vec![
                (2, V::SocializeAtBell.node()),
                (3, V::TradeWithVillager.node()),
            ],
        )
        .with_requirements(vec![(MemoryId::MeetingPoint, MemoryStatus::ValuePresent)]),
        ActivitySpec::new(
            Activity::Idle,
            vec![
                (2, V::VillageBoundRandomStroll.node()),
                (3, V::GiveGiftToHero.node()),
                (3, V::ShowTradesToPlayer.node()),
                (3, V::VillagerMakeLove.node()),
                (99, V::UpdateActivityFromSchedule.node()),
            ],
        ),
        ActivitySpec::new(Activity::Panic, vec![(0, V::VillagerCalmDown.node())]),
        ActivitySpec::new(
            Activity::PreRaid,
            vec![(0, V::RingBell.node()), (99, V::ResetRaidStatus.node())],
        ),
        ActivitySpec::new(
            Activity::Raid,
            vec![
                (0, V::MoveToSkySeeingSpot.node()),
                (0, V::CelebrateVillagersSurvivedRaid.node()),
                (2, V::LocateHidingPlace.node()),
                (99, V::ResetRaidStatus.node()),
            ],
        ),
        ActivitySpec::new(
            Activity::Hide,
            vec![
                (0, V::SetHiddenState.node()),
                (1, V::LocateHidingPlace.node()),
            ],
        ),
    ];
    if baby {
        activities.push(ActivitySpec::new(
            Activity::Play,
            vec![
                (5, V::PlayTagWithOtherKids.node()),
                (5, V::JumpOnBed.node()),
            ],
        ));
    } else {
        activities.push(
            ActivitySpec::new(
                Activity::Work,
                vec![
                    (5, V::WorkAtPoi.node()),
                    (5, V::WorkAtComposter.node()),
                    (5, V::StrollToPoiList.node()),
                    (5, V::HarvestFarmland.node()),
                    (5, V::UseBonemeal.node()),
                ],
            )
            .with_requirements(vec![(MemoryId::JobSite, MemoryStatus::ValuePresent)]),
        );
    }
    BrainSpec {
        sensors: SENSORS,
        activities,
        core: Activity::Core,
        default: Activity::Idle,
    }
}
