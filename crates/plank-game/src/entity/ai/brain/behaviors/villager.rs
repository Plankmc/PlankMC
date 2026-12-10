//! Neutral dispatch for village-specific behaviors. Implementations belong to the
//! individually reserved package modules.

use super::super::behavior::{BehaviorNode, OneShotKind};
use super::super::memory::Memories;
use crate::entity::ai::AiCx;

macro_rules! village_behaviors {
    ($($name:ident => $module:ident),+ $(,)?) => {
        /// Village behavior identities not already provided by shared behavior kinds.
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum VillagerBehavior {
            $(
                #[doc = concat!("Reserved `", stringify!($name), "`.")]
                $name,
            )+
        }

        impl VillagerBehavior {
            /// All reserved identities, in declaration order.
            pub const ALL: &'static [Self] = &[$(Self::$name),+];

            /// The source behavior name.
            pub const fn name(self) -> &'static str {
                match self { $(Self::$name => stringify!($name)),+ }
            }

            /// A neutral node, callable without consuming random values.
            pub const fn node(self) -> BehaviorNode {
                BehaviorNode::OneShot(OneShotKind::Villager(self))
            }

            /// Dispatches to the owning package's neutral implementation.
            pub fn trigger(self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) -> bool {
                match self { $(Self::$name => super::$module::trigger(self, cx, memories, time)),+ }
            }
        }
    };
}

village_behaviors! {
    VillagerPanicTrigger => villager_raid,
    WakeUp => villager_daily,
    ReactToBell => villager_raid,
    SetRaidStatus => villager_raid,
    ValidateNearbyPoi => villager_job,
    PoiCompetitorScan => villager_job,
    LookAndFollowTradingPlayerSink => villager_daily,
    AcquirePoi => villager_job,
    GoToPotentialJobSite => villager_job,
    YieldJobSite => villager_job,
    AssignProfessionFromJobSite => villager_job,
    ResetProfession => villager_job,
    WorkAtPoi => villager_job,
    WorkAtComposter => villager_farm,
    StrollToPoiList => villager_job,
    HarvestFarmland => villager_farm,
    UseBonemeal => villager_farm,
    ShowTradesToPlayer => villager_social,
    SetWalkTargetFromBlockMemory => villager_daily,
    GiveGiftToHero => villager_social,
    UpdateActivityFromSchedule => villager_daily,
    PlayTagWithOtherKids => villager_daily,
    VillageBoundRandomStroll => villager_daily,
    JumpOnBed => villager_daily,
    SetClosestHomeAsWalkTarget => villager_daily,
    InsideBrownianWalk => villager_daily,
    GoToClosestVillage => villager_daily,
    SleepInBed => villager_daily,
    SocializeAtBell => villager_social,
    TradeWithVillager => villager_social,
    VillagerMakeLove => villager_breed,
    VillagerCalmDown => villager_raid,
    RingBell => villager_raid,
    MoveToSkySeeingSpot => villager_raid,
    CelebrateVillagersSurvivedRaid => villager_raid,
    LocateHidingPlace => villager_raid,
    ResetRaidStatus => villager_raid,
    SetHiddenState => villager_raid,
}
