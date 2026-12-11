//! Neutral dispatch for village-specific behaviors. Implementations belong to the
//! individually reserved package modules.
//!
//! Routing follows the source (`VillagerGoalPackages` and the classes it names): a behavior
//! that runs over time (vanilla's `Behavior` with a duration drawn from `L` at start) is a
//! timed leaf through [`BehaviorKind::Villager`]; a `OneShot` (including every
//! `BehaviorBuilder` one-shot) stays in [`OneShotKind::Villager`]. Each reservation carries
//! the source's memory requirements, so building a brain registers them even while the
//! implementation is neutral.
//!
//! Parameterized entries carry the memory their call site passes: `ValidateNearbyPoi` reads
//! it with `present`, `AcquirePoi` with `absent`, and `SetWalkTargetFromBlockMemory` with
//! `present`.

use super::super::behavior::{BehaviorKind, BehaviorNode, OneShotKind};
use super::super::memory::{Memories, MemoryId, MemoryStatus};
use super::NO_TIMEOUT;
use crate::entity::ai::AiCx;

/// A reserved village behavior identity (one entry per source behavior class; the source
/// names are the Java class names).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VillagerBehavior {
    /// `VillagerPanicTrigger` (timed).
    VillagerPanicTrigger,
    /// `WakeUp`.
    WakeUp,
    /// `ReactToBell`.
    ReactToBell,
    /// `SetRaidStatus`.
    SetRaidStatus,
    /// `ValidateNearbyPoi` (reads `present(memory)`).
    ValidateNearbyPoi(MemoryId),
    /// `PoiCompetitorScan`.
    PoiCompetitorScan,
    /// `LookAndFollowTradingPlayerSink` (timed).
    LookAndFollowTradingPlayerSink,
    /// `AcquirePoi` (reads `absent(memory)`).
    AcquirePoi(MemoryId),
    /// `GoToPotentialJobSite` (timed).
    GoToPotentialJobSite,
    /// `YieldJobSite`.
    YieldJobSite,
    /// `AssignProfessionFromJobSite`.
    AssignProfessionFromJobSite,
    /// `ResetProfession`.
    ResetProfession,
    /// `WorkAtPoi` (timed).
    WorkAtPoi,
    /// `WorkAtComposter` (timed).
    WorkAtComposter,
    /// `StrollToPoiList`.
    StrollToPoiList,
    /// `HarvestFarmland` (timed).
    HarvestFarmland,
    /// `UseBonemeal` (timed).
    UseBonemeal,
    /// `ShowTradesToPlayer` (timed).
    ShowTradesToPlayer,
    /// `SetWalkTargetFromBlockMemory` (reads `present(memory)`).
    SetWalkTargetFromBlockMemory(MemoryId),
    /// `GiveGiftToHero` (timed).
    GiveGiftToHero,
    /// `UpdateActivityFromSchedule`.
    UpdateActivityFromSchedule,
    /// `PlayTagWithOtherKids`.
    PlayTagWithOtherKids,
    /// `VillageBoundRandomStroll`.
    VillageBoundRandomStroll,
    /// `JumpOnBed` (timed).
    JumpOnBed,
    /// `SetClosestHomeAsWalkTarget`.
    SetClosestHomeAsWalkTarget,
    /// `InsideBrownianWalk`.
    InsideBrownianWalk,
    /// `GoToClosestVillage`.
    GoToClosestVillage,
    /// `SleepInBed` (timed).
    SleepInBed,
    /// `SocializeAtBell`.
    SocializeAtBell,
    /// `TradeWithVillager` (timed).
    TradeWithVillager,
    /// `VillagerMakeLove` (timed; carries its birth time).
    VillagerMakeLove(super::villager_breed::VillagerMakeLoveState),
    /// `VillagerCalmDown`.
    VillagerCalmDown,
    /// `RingBell`.
    RingBell,
    /// `MoveToSkySeeingSpot`.
    MoveToSkySeeingSpot,
    /// `CelebrateVillagersSurvivedRaid` (timed).
    CelebrateVillagersSurvivedRaid,
    /// `LocateHidingPlace`.
    LocateHidingPlace,
    /// `ResetRaidStatus`.
    ResetRaidStatus,
    /// `SetHiddenState`.
    SetHiddenState,
}

impl VillagerBehavior {
    /// All reserved identities, in declaration order, with the canonical memory of the
    /// parameterized ones.
    pub const ALL: &'static [Self] = &[
        Self::VillagerPanicTrigger,
        Self::WakeUp,
        Self::ReactToBell,
        Self::SetRaidStatus,
        Self::ValidateNearbyPoi(MemoryId::JobSite),
        Self::PoiCompetitorScan,
        Self::LookAndFollowTradingPlayerSink,
        Self::AcquirePoi(MemoryId::PotentialJobSite),
        Self::GoToPotentialJobSite,
        Self::YieldJobSite,
        Self::AssignProfessionFromJobSite,
        Self::ResetProfession,
        Self::WorkAtPoi,
        Self::WorkAtComposter,
        Self::StrollToPoiList,
        Self::HarvestFarmland,
        Self::UseBonemeal,
        Self::ShowTradesToPlayer,
        Self::SetWalkTargetFromBlockMemory(MemoryId::JobSite),
        Self::GiveGiftToHero,
        Self::UpdateActivityFromSchedule,
        Self::PlayTagWithOtherKids,
        Self::VillageBoundRandomStroll,
        Self::JumpOnBed,
        Self::SetClosestHomeAsWalkTarget,
        Self::InsideBrownianWalk,
        Self::GoToClosestVillage,
        Self::SleepInBed,
        Self::SocializeAtBell,
        Self::TradeWithVillager,
        Self::VillagerMakeLove(super::villager_breed::VillagerMakeLoveState::NEW),
        Self::VillagerCalmDown,
        Self::RingBell,
        Self::MoveToSkySeeingSpot,
        Self::CelebrateVillagersSurvivedRaid,
        Self::LocateHidingPlace,
        Self::ResetRaidStatus,
        Self::SetHiddenState,
    ];

    /// The source behavior name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::VillagerPanicTrigger => "VillagerPanicTrigger",
            Self::WakeUp => "WakeUp",
            Self::ReactToBell => "ReactToBell",
            Self::SetRaidStatus => "SetRaidStatus",
            Self::ValidateNearbyPoi(_) => "ValidateNearbyPoi",
            Self::PoiCompetitorScan => "PoiCompetitorScan",
            Self::LookAndFollowTradingPlayerSink => "LookAndFollowTradingPlayerSink",
            Self::AcquirePoi(_) => "AcquirePoi",
            Self::GoToPotentialJobSite => "GoToPotentialJobSite",
            Self::YieldJobSite => "YieldJobSite",
            Self::AssignProfessionFromJobSite => "AssignProfessionFromJobSite",
            Self::ResetProfession => "ResetProfession",
            Self::WorkAtPoi => "WorkAtPoi",
            Self::WorkAtComposter => "WorkAtComposter",
            Self::StrollToPoiList => "StrollToPoiList",
            Self::HarvestFarmland => "HarvestFarmland",
            Self::UseBonemeal => "UseBonemeal",
            Self::ShowTradesToPlayer => "ShowTradesToPlayer",
            Self::SetWalkTargetFromBlockMemory(_) => "SetWalkTargetFromBlockMemory",
            Self::GiveGiftToHero => "GiveGiftToHero",
            Self::UpdateActivityFromSchedule => "UpdateActivityFromSchedule",
            Self::PlayTagWithOtherKids => "PlayTagWithOtherKids",
            Self::VillageBoundRandomStroll => "VillageBoundRandomStroll",
            Self::JumpOnBed => "JumpOnBed",
            Self::SetClosestHomeAsWalkTarget => "SetClosestHomeAsWalkTarget",
            Self::InsideBrownianWalk => "InsideBrownianWalk",
            Self::GoToClosestVillage => "GoToClosestVillage",
            Self::SleepInBed => "SleepInBed",
            Self::SocializeAtBell => "SocializeAtBell",
            Self::TradeWithVillager => "TradeWithVillager",
            Self::VillagerMakeLove(_) => "VillagerMakeLove",
            Self::VillagerCalmDown => "VillagerCalmDown",
            Self::RingBell => "RingBell",
            Self::MoveToSkySeeingSpot => "MoveToSkySeeingSpot",
            Self::CelebrateVillagersSurvivedRaid => "CelebrateVillagersSurvivedRaid",
            Self::LocateHidingPlace => "LocateHidingPlace",
            Self::ResetRaidStatus => "ResetRaidStatus",
            Self::SetHiddenState => "SetHiddenState",
        }
    }

    /// Whether the source behavior is a timed `Behavior` (start/tick/stop with a duration)
    /// rather than a one-shot.
    pub const fn is_timed(self) -> bool {
        matches!(
            self,
            Self::VillagerPanicTrigger
                | Self::LookAndFollowTradingPlayerSink
                | Self::GoToPotentialJobSite
                | Self::WorkAtPoi
                | Self::WorkAtComposter
                | Self::HarvestFarmland
                | Self::UseBonemeal
                | Self::ShowTradesToPlayer
                | Self::GiveGiftToHero
                | Self::JumpOnBed
                | Self::SleepInBed
                | Self::TradeWithVillager
                | Self::VillagerMakeLove(_)
                | Self::CelebrateVillagersSurvivedRaid
        )
    }

    /// The duration range of a timed behavior (`Behavior(entry[, min[, max]])`, the default
    /// 60). `LookAndFollowTradingPlayerSink` passes `Integer.MAX_VALUE`: the reserved
    /// [`NO_TIMEOUT`] keeps vanilla's single `nextInt(1)` draw without overflowing.
    pub const fn durations(self) -> (i32, i32) {
        match self {
            Self::LookAndFollowTradingPlayerSink => (NO_TIMEOUT, NO_TIMEOUT),
            Self::GoToPotentialJobSite => (1200, 1200),
            Self::ShowTradesToPlayer => (400, 1600),
            Self::GiveGiftToHero => (100, 100),
            Self::VillagerMakeLove(_) => (350, 350),
            Self::CelebrateVillagersSurvivedRaid => (600, 600),
            _ => (60, 60),
        }
    }

    /// The node: a timed leaf for a timed behavior, a one-shot otherwise.
    pub fn node(self) -> BehaviorNode {
        if self.is_timed() {
            let (min, max) = self.durations();
            BehaviorNode::leaf(BehaviorKind::Villager(self), min, max)
        } else {
            BehaviorNode::OneShot(OneShotKind::Villager(self))
        }
    }

    /// A timed behavior's `entryCondition` (`getRequiredMemories` for a `Behavior`). Empty
    /// for a one-shot, which registers its accessors through [`Self::required_memories`].
    pub const fn entry_condition(self) -> &'static [(MemoryId, MemoryStatus)] {
        match self {
            Self::LookAndFollowTradingPlayerSink => &[
                (MemoryId::WalkTarget, MemoryStatus::Registered),
                (MemoryId::LookTarget, MemoryStatus::Registered),
            ],
            Self::GoToPotentialJobSite => {
                &[(MemoryId::PotentialJobSite, MemoryStatus::ValuePresent)]
            }
            Self::WorkAtPoi | Self::WorkAtComposter => &[
                (MemoryId::JobSite, MemoryStatus::ValuePresent),
                (MemoryId::LookTarget, MemoryStatus::Registered),
            ],
            Self::HarvestFarmland => &[
                (MemoryId::LookTarget, MemoryStatus::ValueAbsent),
                (MemoryId::WalkTarget, MemoryStatus::ValueAbsent),
                (MemoryId::SecondaryJobSite, MemoryStatus::ValuePresent),
            ],
            Self::UseBonemeal => &[
                (MemoryId::LookTarget, MemoryStatus::ValueAbsent),
                (MemoryId::WalkTarget, MemoryStatus::ValueAbsent),
            ],
            Self::ShowTradesToPlayer => {
                &[(MemoryId::InteractionTarget, MemoryStatus::ValuePresent)]
            }
            Self::GiveGiftToHero => &[
                (MemoryId::WalkTarget, MemoryStatus::Registered),
                (MemoryId::LookTarget, MemoryStatus::Registered),
                (MemoryId::InteractionTarget, MemoryStatus::Registered),
                (MemoryId::NearestVisiblePlayer, MemoryStatus::ValuePresent),
            ],
            Self::JumpOnBed => &[
                (MemoryId::NearestBed, MemoryStatus::ValuePresent),
                (MemoryId::WalkTarget, MemoryStatus::ValueAbsent),
            ],
            Self::SleepInBed => &[
                (MemoryId::Home, MemoryStatus::ValuePresent),
                (MemoryId::LastWoken, MemoryStatus::Registered),
                (MemoryId::LastSlept, MemoryStatus::Registered),
                (MemoryId::WalkTarget, MemoryStatus::Registered),
                (MemoryId::CantReachWalkTargetSince, MemoryStatus::Registered),
            ],
            Self::TradeWithVillager => &[
                (MemoryId::InteractionTarget, MemoryStatus::ValuePresent),
                (
                    MemoryId::NearestVisibleLivingEntities,
                    MemoryStatus::ValuePresent,
                ),
            ],
            Self::VillagerMakeLove(_) => &[
                (MemoryId::BreedTarget, MemoryStatus::ValuePresent),
                (
                    MemoryId::NearestVisibleLivingEntities,
                    MemoryStatus::ValuePresent,
                ),
            ],
            _ => &[],
        }
    }

    /// Registers the memories a one-shot's accessors read (`getRequiredMemories`). Timed
    /// behaviors register their entry conditions through the leaf dispatch.
    pub fn required_memories(self, register: &mut dyn FnMut(MemoryId)) {
        for &memory in self.static_required() {
            register(memory);
        }
        match self {
            Self::ValidateNearbyPoi(memory)
            | Self::AcquirePoi(memory)
            | Self::SetWalkTargetFromBlockMemory(memory) => register(memory),
            _ => {}
        }
    }

    /// The fixed accessor memories of the one-shots whose accessors name no parameter.
    const fn static_required(self) -> &'static [MemoryId] {
        match self {
            Self::ReactToBell => &[MemoryId::HeardBellTime],
            Self::PoiCompetitorScan => &[MemoryId::JobSite, MemoryId::NearestLivingEntities],
            Self::YieldJobSite => &[
                MemoryId::PotentialJobSite,
                MemoryId::JobSite,
                MemoryId::NearestLivingEntities,
                MemoryId::WalkTarget,
                MemoryId::LookTarget,
            ],
            Self::AssignProfessionFromJobSite => &[MemoryId::PotentialJobSite, MemoryId::JobSite],
            Self::ResetProfession => &[MemoryId::JobSite],
            Self::SetWalkTargetFromBlockMemory(_) => {
                &[MemoryId::CantReachWalkTargetSince, MemoryId::WalkTarget]
            }
            Self::StrollToPoiList => &[
                MemoryId::WalkTarget,
                MemoryId::SecondaryJobSite,
                MemoryId::JobSite,
            ],
            Self::PlayTagWithOtherKids => &[
                MemoryId::VisibleVillagerBabies,
                MemoryId::WalkTarget,
                MemoryId::LookTarget,
                MemoryId::InteractionTarget,
            ],
            Self::VillageBoundRandomStroll
            | Self::InsideBrownianWalk
            | Self::GoToClosestVillage
            | Self::MoveToSkySeeingSpot => &[MemoryId::WalkTarget],
            Self::SetClosestHomeAsWalkTarget => &[MemoryId::WalkTarget, MemoryId::Home],
            Self::SocializeAtBell => &[
                MemoryId::WalkTarget,
                MemoryId::LookTarget,
                MemoryId::MeetingPoint,
                MemoryId::NearestVisibleLivingEntities,
                MemoryId::InteractionTarget,
            ],
            Self::VillagerCalmDown => &[
                MemoryId::HurtBy,
                MemoryId::HurtByEntity,
                MemoryId::NearestHostile,
            ],
            Self::RingBell => &[MemoryId::MeetingPoint],
            Self::LocateHidingPlace => &[
                MemoryId::WalkTarget,
                MemoryId::Home,
                MemoryId::HidingPlace,
                MemoryId::Path,
                MemoryId::LookTarget,
                MemoryId::BreedTarget,
                MemoryId::InteractionTarget,
            ],
            Self::SetHiddenState => &[MemoryId::HidingPlace, MemoryId::HeardBellTime],
            _ => &[],
        }
    }

    /// Dispatches a one-shot to the owning package's neutral implementation. Timed
    /// behaviors answer false (they run through [`Self::check_extra`] and the other leaf
    /// methods instead).
    pub fn trigger(self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) -> bool {
        match self {
            Self::WakeUp
            | Self::LookAndFollowTradingPlayerSink
            | Self::SetWalkTargetFromBlockMemory(_)
            | Self::UpdateActivityFromSchedule
            | Self::PlayTagWithOtherKids
            | Self::VillageBoundRandomStroll
            | Self::JumpOnBed
            | Self::SetClosestHomeAsWalkTarget
            | Self::InsideBrownianWalk
            | Self::GoToClosestVillage
            | Self::SleepInBed => super::villager_daily::trigger(self, cx, memories, time),
            Self::ValidateNearbyPoi(_)
            | Self::PoiCompetitorScan
            | Self::AcquirePoi(_)
            | Self::GoToPotentialJobSite
            | Self::YieldJobSite
            | Self::AssignProfessionFromJobSite
            | Self::ResetProfession
            | Self::WorkAtPoi
            | Self::StrollToPoiList => super::villager_job::trigger(self, cx, memories, time),
            Self::WorkAtComposter | Self::HarvestFarmland | Self::UseBonemeal => {
                super::villager_farm::trigger(self, cx, memories, time)
            }
            Self::ShowTradesToPlayer
            | Self::GiveGiftToHero
            | Self::SocializeAtBell
            | Self::TradeWithVillager => super::villager_social::trigger(self, cx, memories, time),
            Self::VillagerMakeLove(_) => super::villager_breed::trigger(self, cx, memories, time),
            Self::VillagerPanicTrigger
            | Self::ReactToBell
            | Self::SetRaidStatus
            | Self::VillagerCalmDown
            | Self::RingBell
            | Self::MoveToSkySeeingSpot
            | Self::CelebrateVillagersSurvivedRaid
            | Self::LocateHidingPlace
            | Self::ResetRaidStatus
            | Self::SetHiddenState => super::villager_raid::trigger(self, cx, memories, time),
        }
    }

    /// The timed `checkExtraStartConditions`: neutral until the owning package implements it.
    pub fn check_extra(mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories) -> bool {
        match self {
            Self::LookAndFollowTradingPlayerSink | Self::JumpOnBed | Self::SleepInBed => {
                super::villager_daily::check_extra(self, cx, memories)
            }
            Self::GoToPotentialJobSite | Self::WorkAtPoi => {
                super::villager_job::check_extra(self, cx, memories)
            }
            Self::WorkAtComposter | Self::HarvestFarmland | Self::UseBonemeal => {
                super::villager_farm::check_extra(self, cx, memories)
            }
            Self::ShowTradesToPlayer | Self::GiveGiftToHero | Self::TradeWithVillager => {
                super::villager_social::check_extra(self, cx, memories)
            }
            Self::VillagerMakeLove(ref mut state) => {
                super::villager_breed::check_extra(state, cx, memories)
            }
            Self::VillagerPanicTrigger | Self::CelebrateVillagersSurvivedRaid => {
                super::villager_raid::check_extra(self, cx, memories)
            }
            _ => false,
        }
    }

    /// The timed `start`: neutral until the owning package implements it.
    pub fn start(mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {
        match self {
            Self::LookAndFollowTradingPlayerSink | Self::JumpOnBed | Self::SleepInBed => {
                super::villager_daily::start(self, cx, memories, time);
            }
            Self::GoToPotentialJobSite | Self::WorkAtPoi => {
                super::villager_job::start(self, cx, memories, time);
            }
            Self::WorkAtComposter | Self::HarvestFarmland | Self::UseBonemeal => {
                super::villager_farm::start(self, cx, memories, time);
            }
            Self::ShowTradesToPlayer | Self::GiveGiftToHero | Self::TradeWithVillager => {
                super::villager_social::start(self, cx, memories, time);
            }
            Self::VillagerMakeLove(ref mut state) => {
                super::villager_breed::start(state, cx, memories, time);
            }
            Self::VillagerPanicTrigger | Self::CelebrateVillagersSurvivedRaid => {
                super::villager_raid::start(self, cx, memories, time);
            }
            _ => {}
        }
    }

    /// The timed `canStillUse`: neutral until the owning package implements it.
    pub fn can_still_use(
        mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
        time: i64,
    ) -> bool {
        match self {
            Self::LookAndFollowTradingPlayerSink | Self::JumpOnBed | Self::SleepInBed => {
                super::villager_daily::can_still_use(self, cx, memories, time)
            }
            Self::GoToPotentialJobSite | Self::WorkAtPoi => {
                super::villager_job::can_still_use(self, cx, memories, time)
            }
            Self::WorkAtComposter | Self::HarvestFarmland | Self::UseBonemeal => {
                super::villager_farm::can_still_use(self, cx, memories, time)
            }
            Self::ShowTradesToPlayer | Self::GiveGiftToHero | Self::TradeWithVillager => {
                super::villager_social::can_still_use(self, cx, memories, time)
            }
            Self::VillagerMakeLove(ref mut state) => {
                super::villager_breed::can_still_use(state, cx, memories, time)
            }
            Self::VillagerPanicTrigger | Self::CelebrateVillagersSurvivedRaid => {
                super::villager_raid::can_still_use(self, cx, memories, time)
            }
            _ => false,
        }
    }

    /// The timed `tick`: neutral until the owning package implements it.
    pub fn tick(mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {
        match self {
            Self::LookAndFollowTradingPlayerSink | Self::JumpOnBed | Self::SleepInBed => {
                super::villager_daily::tick(self, cx, memories, time);
            }
            Self::GoToPotentialJobSite | Self::WorkAtPoi => {
                super::villager_job::tick(self, cx, memories, time);
            }
            Self::WorkAtComposter | Self::HarvestFarmland | Self::UseBonemeal => {
                super::villager_farm::tick(self, cx, memories, time);
            }
            Self::ShowTradesToPlayer | Self::GiveGiftToHero | Self::TradeWithVillager => {
                super::villager_social::tick(self, cx, memories, time);
            }
            Self::VillagerMakeLove(ref mut state) => {
                super::villager_breed::tick(state, cx, memories, time);
            }
            Self::VillagerPanicTrigger | Self::CelebrateVillagersSurvivedRaid => {
                super::villager_raid::tick(self, cx, memories, time);
            }
            _ => {}
        }
    }

    /// The timed `stop`: neutral until the owning package implements it.
    pub fn stop(mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {
        match self {
            Self::LookAndFollowTradingPlayerSink | Self::JumpOnBed | Self::SleepInBed => {
                super::villager_daily::stop(self, cx, memories, time);
            }
            Self::GoToPotentialJobSite | Self::WorkAtPoi => {
                super::villager_job::stop(self, cx, memories, time);
            }
            Self::WorkAtComposter | Self::HarvestFarmland | Self::UseBonemeal => {
                super::villager_farm::stop(self, cx, memories, time);
            }
            Self::ShowTradesToPlayer | Self::GiveGiftToHero | Self::TradeWithVillager => {
                super::villager_social::stop(self, cx, memories, time);
            }
            Self::VillagerMakeLove(ref mut state) => {
                super::villager_breed::stop(state, cx, memories, time);
            }
            Self::VillagerPanicTrigger | Self::CelebrateVillagersSurvivedRaid => {
                super::villager_raid::stop(self, cx, memories, time);
            }
            _ => {}
        }
    }

    // The running dispatch: the brain holds the behavior behind `&mut`, so a state-carrying
    // variant updates in place instead of on a copy (M11e wave-2 ruling).

    /// [`Self::check_extra`] on the stored behavior.
    pub fn running_check_extra(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories) -> bool {
        if let Self::VillagerMakeLove(state) = self {
            return super::villager_breed::check_extra(state, cx, memories);
        }
        let kind = *self;
        kind.check_extra(cx, memories)
    }

    /// [`Self::start`] on the stored behavior.
    pub fn running_start(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {
        if let Self::VillagerMakeLove(state) = self {
            super::villager_breed::start(state, cx, memories, time);
            return;
        }
        let kind = *self;
        kind.start(cx, memories, time);
    }

    /// [`Self::can_still_use`] on the stored behavior.
    pub fn running_can_still_use(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
        time: i64,
    ) -> bool {
        if let Self::VillagerMakeLove(state) = self {
            return super::villager_breed::can_still_use(state, cx, memories, time);
        }
        let kind = *self;
        kind.can_still_use(cx, memories, time)
    }

    /// [`Self::tick`] on the stored behavior.
    pub fn running_tick(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {
        if let Self::VillagerMakeLove(state) = self {
            super::villager_breed::tick(state, cx, memories, time);
            return;
        }
        let kind = *self;
        kind.tick(cx, memories, time);
    }

    /// [`Self::stop`] on the stored behavior.
    pub fn running_stop(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {
        if let Self::VillagerMakeLove(state) = self {
            super::villager_breed::stop(state, cx, memories, time);
            return;
        }
        let kind = *self;
        kind.stop(cx, memories, time);
    }
}
