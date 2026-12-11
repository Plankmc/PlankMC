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
use super::villager_daily::{
    ClosestHomeAsWalkTarget, JumpOnBed, SetWalkTargetFromBlockMemory, SleepInBed, VillageStroll,
};
use super::villager_job;
use crate::entity::ai::AiCx;

/// A reserved village behavior identity (one entry per source behavior class; the source
/// names are the Java class names). The variants carrying per-instance state (the lead's
/// W2 ruling) keep it in their payload.
#[derive(Debug, Clone, PartialEq)]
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
    /// `AcquirePoi` (reads `absent(memory)`), with its scheduler and retry cache.
    AcquirePoi(villager_job::AcquirePoi),
    /// `GoToPotentialJobSite` (timed).
    GoToPotentialJobSite,
    /// `YieldJobSite`.
    YieldJobSite,
    /// `AssignProfessionFromJobSite`.
    AssignProfessionFromJobSite,
    /// `ResetProfession`.
    ResetProfession,
    /// `WorkAtPoi` (timed), with its check clock.
    WorkAtPoi(villager_job::WorkAtPoi),
    /// `WorkAtComposter` (timed), with its instance fields.
    WorkAtComposter(super::villager_farm::WorkAtComposterState),
    /// `StrollToPoiList`, with its next start time.
    StrollToPoiList(villager_job::StrollToPoiList),
    /// `HarvestFarmland` (timed), with its instance fields.
    HarvestFarmland(super::villager_farm::HarvestFarmlandState),
    /// `UseBonemeal` (timed), with its instance fields.
    UseBonemeal(super::villager_farm::UseBonemealState),
    /// `ShowTradesToPlayer` (timed), with its instance fields.
    ShowTradesToPlayer(super::villager_social::ShowTradesToPlayerState),
    /// `SetWalkTargetFromBlockMemory` (reads `present(memory)`), with its parameters.
    SetWalkTargetFromBlockMemory(SetWalkTargetFromBlockMemory),
    /// `GiveGiftToHero` (timed), with its instance fields.
    GiveGiftToHero(super::villager_social::GiveGiftToHeroState),
    /// `UpdateActivityFromSchedule`.
    UpdateActivityFromSchedule,
    /// `PlayTagWithOtherKids`.
    PlayTagWithOtherKids,
    /// `VillageBoundRandomStroll`.
    VillageBoundRandomStroll(VillageStroll),
    /// `JumpOnBed` (timed).
    JumpOnBed(JumpOnBed),
    /// `SetClosestHomeAsWalkTarget`.
    SetClosestHomeAsWalkTarget(ClosestHomeAsWalkTarget),
    /// `InsideBrownianWalk`.
    InsideBrownianWalk,
    /// `GoToClosestVillage`.
    GoToClosestVillage,
    /// `SleepInBed` (timed).
    SleepInBed(SleepInBed),
    /// `SocializeAtBell`.
    SocializeAtBell,
    /// `TradeWithVillager` (timed), with its instance fields.
    TradeWithVillager(super::villager_social::TradeWithVillagerState),
    /// `VillagerMakeLove` (timed; carries its birth time).
    VillagerMakeLove(super::villager_breed::VillagerMakeLoveState),
    /// `VillagerCalmDown`.
    VillagerCalmDown,
    /// `RingBell`.
    RingBell,
    /// `MoveToSkySeeingSpot`.
    MoveToSkySeeingSpot,
    /// `CelebrateVillagersSurvivedRaid` (timed), with the raid it celebrates.
    CelebrateVillagersSurvivedRaid(super::villager_raid::CelebrateState),
    /// `LocateHidingPlace`, with its call site's parameters.
    LocateHidingPlace(super::villager_raid::LocateHidingPlace),
    /// `ResetRaidStatus`.
    ResetRaidStatus,
    /// `SetHiddenState`, with its instance counter.
    SetHiddenState(super::villager_raid::SetHiddenStateState),
}

impl VillagerBehavior {
    /// `AcquirePoi` for `memory`, with a fresh scheduler and retry cache.
    pub const fn acquire_poi(memory: MemoryId) -> Self {
        Self::AcquirePoi(villager_job::AcquirePoi::new(memory))
    }

    /// `WorkAtPoi` with no check yet.
    pub const fn work_at_poi() -> Self {
        Self::WorkAtPoi(villager_job::WorkAtPoi::new())
    }

    /// `StrollToPoiList`, never run yet.
    pub const fn stroll_to_poi_list() -> Self {
        Self::StrollToPoiList(villager_job::StrollToPoiList::new())
    }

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
        Self::acquire_poi(MemoryId::PotentialJobSite),
        Self::GoToPotentialJobSite,
        Self::YieldJobSite,
        Self::AssignProfessionFromJobSite,
        Self::ResetProfession,
        Self::work_at_poi(),
        Self::WorkAtComposter(super::villager_farm::WorkAtComposterState::INITIAL),
        Self::stroll_to_poi_list(),
        Self::HarvestFarmland(super::villager_farm::HarvestFarmlandState::INITIAL),
        Self::UseBonemeal(super::villager_farm::UseBonemealState::INITIAL),
        Self::ShowTradesToPlayer(super::villager_social::ShowTradesToPlayerState::NEW),
        Self::SetWalkTargetFromBlockMemory(SetWalkTargetFromBlockMemory::new(
            MemoryId::JobSite,
            0.5,
            9,
            100,
            1200,
        )),
        Self::GiveGiftToHero(super::villager_social::GiveGiftToHeroState::NEW),
        Self::UpdateActivityFromSchedule,
        Self::PlayTagWithOtherKids,
        Self::VillageBoundRandomStroll(VillageStroll::INITIAL),
        Self::JumpOnBed(JumpOnBed::INITIAL),
        Self::SetClosestHomeAsWalkTarget(ClosestHomeAsWalkTarget::new(0.5)),
        Self::InsideBrownianWalk,
        Self::GoToClosestVillage,
        Self::SleepInBed(SleepInBed::INITIAL),
        Self::SocializeAtBell,
        Self::TradeWithVillager(super::villager_social::TradeWithVillagerState::NEW),
        Self::VillagerMakeLove(super::villager_breed::VillagerMakeLoveState::NEW),
        Self::VillagerCalmDown,
        Self::RingBell,
        Self::MoveToSkySeeingSpot,
        Self::CelebrateVillagersSurvivedRaid(super::villager_raid::CelebrateState::NEW),
        Self::LocateHidingPlace(super::villager_raid::LocateHidingPlace::HIDE),
        Self::ResetRaidStatus,
        Self::SetHiddenState(super::villager_raid::SetHiddenStateState::NEW),
    ];

    /// The initial `WorkAtComposter` identity (the brain spec, the tests and `ALL`).
    pub const WORK_AT_COMPOSTER: Self =
        Self::WorkAtComposter(super::villager_farm::WorkAtComposterState::INITIAL);
    /// The initial `HarvestFarmland` identity.
    pub const HARVEST_FARMLAND: Self =
        Self::HarvestFarmland(super::villager_farm::HarvestFarmlandState::INITIAL);
    /// The initial `UseBonemeal` identity.
    pub const USE_BONEMEAL: Self =
        Self::UseBonemeal(super::villager_farm::UseBonemealState::INITIAL);

    /// The source behavior name.
    pub const fn name(&self) -> &'static str {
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
            Self::WorkAtPoi(_) => "WorkAtPoi",
            Self::WorkAtComposter(_) => "WorkAtComposter",
            Self::StrollToPoiList(_) => "StrollToPoiList",
            Self::HarvestFarmland(_) => "HarvestFarmland",
            Self::UseBonemeal(_) => "UseBonemeal",
            Self::ShowTradesToPlayer(_) => "ShowTradesToPlayer",
            Self::SetWalkTargetFromBlockMemory(_) => "SetWalkTargetFromBlockMemory",
            Self::GiveGiftToHero(_) => "GiveGiftToHero",
            Self::UpdateActivityFromSchedule => "UpdateActivityFromSchedule",
            Self::PlayTagWithOtherKids => "PlayTagWithOtherKids",
            Self::VillageBoundRandomStroll(_) => "VillageBoundRandomStroll",
            Self::JumpOnBed(_) => "JumpOnBed",
            Self::SetClosestHomeAsWalkTarget(_) => "SetClosestHomeAsWalkTarget",
            Self::InsideBrownianWalk => "InsideBrownianWalk",
            Self::GoToClosestVillage => "GoToClosestVillage",
            Self::SleepInBed(_) => "SleepInBed",
            Self::SocializeAtBell => "SocializeAtBell",
            Self::TradeWithVillager(_) => "TradeWithVillager",
            Self::VillagerMakeLove(_) => "VillagerMakeLove",
            Self::VillagerCalmDown => "VillagerCalmDown",
            Self::RingBell => "RingBell",
            Self::MoveToSkySeeingSpot => "MoveToSkySeeingSpot",
            Self::CelebrateVillagersSurvivedRaid(_) => "CelebrateVillagersSurvivedRaid",
            Self::LocateHidingPlace(_) => "LocateHidingPlace",
            Self::ResetRaidStatus => "ResetRaidStatus",
            Self::SetHiddenState(_) => "SetHiddenState",
        }
    }

    /// Whether the source behavior is a timed `Behavior` (start/tick/stop with a duration)
    /// rather than a one-shot.
    pub const fn is_timed(&self) -> bool {
        matches!(
            self,
            Self::VillagerPanicTrigger
                | Self::LookAndFollowTradingPlayerSink
                | Self::GoToPotentialJobSite
                | Self::WorkAtPoi(_)
                | Self::WorkAtComposter(_)
                | Self::HarvestFarmland(_)
                | Self::UseBonemeal(_)
                | Self::ShowTradesToPlayer(_)
                | Self::GiveGiftToHero(_)
                | Self::JumpOnBed(_)
                | Self::SleepInBed(_)
                | Self::TradeWithVillager(_)
                | Self::VillagerMakeLove(_)
                | Self::CelebrateVillagersSurvivedRaid(_)
        )
    }

    /// The duration range of a timed behavior (`Behavior(entry[, min[, max]])`, the default
    /// 60). `LookAndFollowTradingPlayerSink` passes `Integer.MAX_VALUE`: the reserved
    /// [`NO_TIMEOUT`] keeps vanilla's single `nextInt(1)` draw without overflowing.
    /// `JumpOnBed` and `SleepInBed` override `timedOut` to false: they also keep the single
    /// `nextInt(1)` draw of the default 60 but never time out.
    pub const fn durations(&self) -> (i32, i32) {
        match self {
            Self::LookAndFollowTradingPlayerSink | Self::JumpOnBed(_) | Self::SleepInBed(_) => {
                (NO_TIMEOUT, NO_TIMEOUT)
            }
            Self::GoToPotentialJobSite => (1200, 1200),
            Self::ShowTradesToPlayer(_) => (400, 1600),
            Self::GiveGiftToHero(_) => (100, 100),
            Self::VillagerMakeLove(_) => (350, 350),
            Self::CelebrateVillagersSurvivedRaid(_) => (600, 600),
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
    pub const fn entry_condition(&self) -> &'static [(MemoryId, MemoryStatus)] {
        match self {
            Self::LookAndFollowTradingPlayerSink => &[
                (MemoryId::WalkTarget, MemoryStatus::Registered),
                (MemoryId::LookTarget, MemoryStatus::Registered),
            ],
            Self::GoToPotentialJobSite => {
                &[(MemoryId::PotentialJobSite, MemoryStatus::ValuePresent)]
            }
            Self::WorkAtPoi(_) | Self::WorkAtComposter(_) => &[
                (MemoryId::JobSite, MemoryStatus::ValuePresent),
                (MemoryId::LookTarget, MemoryStatus::Registered),
            ],
            Self::HarvestFarmland(_) => &[
                (MemoryId::LookTarget, MemoryStatus::ValueAbsent),
                (MemoryId::WalkTarget, MemoryStatus::ValueAbsent),
                (MemoryId::SecondaryJobSite, MemoryStatus::ValuePresent),
            ],
            Self::UseBonemeal(_) => &[
                (MemoryId::LookTarget, MemoryStatus::ValueAbsent),
                (MemoryId::WalkTarget, MemoryStatus::ValueAbsent),
            ],
            Self::ShowTradesToPlayer(_) => {
                &[(MemoryId::InteractionTarget, MemoryStatus::ValuePresent)]
            }
            Self::GiveGiftToHero(_) => &[
                (MemoryId::WalkTarget, MemoryStatus::Registered),
                (MemoryId::LookTarget, MemoryStatus::Registered),
                (MemoryId::InteractionTarget, MemoryStatus::Registered),
                (MemoryId::NearestVisiblePlayer, MemoryStatus::ValuePresent),
            ],
            Self::JumpOnBed(_) => &[
                (MemoryId::NearestBed, MemoryStatus::ValuePresent),
                (MemoryId::WalkTarget, MemoryStatus::ValueAbsent),
            ],
            Self::SleepInBed(_) => &[
                (MemoryId::Home, MemoryStatus::ValuePresent),
                (MemoryId::LastWoken, MemoryStatus::Registered),
                (MemoryId::LastSlept, MemoryStatus::Registered),
                (MemoryId::WalkTarget, MemoryStatus::Registered),
                (MemoryId::CantReachWalkTargetSince, MemoryStatus::Registered),
            ],
            Self::TradeWithVillager(_) => &[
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
    pub fn required_memories(&self, register: &mut dyn FnMut(MemoryId)) {
        for &memory in self.static_required() {
            register(memory);
        }
        match self {
            Self::ValidateNearbyPoi(memory) => register(*memory),
            Self::SetWalkTargetFromBlockMemory(state) => register(state.memory()),
            Self::AcquirePoi(state) => state.register(register),
            _ => {}
        }
    }

    /// The fixed accessor memories of the one-shots whose accessors name no parameter.
    const fn static_required(&self) -> &'static [MemoryId] {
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
            Self::StrollToPoiList(_) => &[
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
            Self::VillageBoundRandomStroll(_)
            | Self::InsideBrownianWalk
            | Self::GoToClosestVillage
            | Self::MoveToSkySeeingSpot => &[MemoryId::WalkTarget],
            Self::SetClosestHomeAsWalkTarget(_) => &[MemoryId::WalkTarget, MemoryId::Home],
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
            Self::LocateHidingPlace(_) => &[
                MemoryId::WalkTarget,
                MemoryId::Home,
                MemoryId::HidingPlace,
                MemoryId::Path,
                MemoryId::LookTarget,
                MemoryId::BreedTarget,
                MemoryId::InteractionTarget,
            ],
            Self::SetHiddenState(_) => &[MemoryId::HidingPlace, MemoryId::HeardBellTime],
            _ => &[],
        }
    }

    /// Dispatches a one-shot to the owning package's implementation. Timed behaviors answer
    /// false (they run through [`Self::check_extra`] and the other leaf methods instead).
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) -> bool {
        match self {
            Self::WakeUp => super::villager_daily::wake_up(cx, memories),
            Self::LookAndFollowTradingPlayerSink
            | Self::JumpOnBed(_)
            | Self::SleepInBed(_)
            | Self::CelebrateVillagersSurvivedRaid(_) => false,
            Self::SetWalkTargetFromBlockMemory(state) => {
                super::villager_daily::set_walk_target_from_block_memory(state, cx, memories)
            }
            Self::UpdateActivityFromSchedule => {
                super::villager_daily::update_activity_from_schedule(memories)
            }
            Self::PlayTagWithOtherKids => {
                super::villager_daily::play_tag_with_other_kids(cx, memories)
            }
            Self::VillageBoundRandomStroll(state) => {
                super::villager_daily::village_bound_random_stroll(
                    cx,
                    memories,
                    state.speed(),
                    state.max_xz(),
                    state.max_y(),
                )
            }
            Self::SetClosestHomeAsWalkTarget(state) => {
                super::villager_daily::set_closest_home_as_walk_target(state, cx, memories)
            }
            Self::InsideBrownianWalk => {
                super::villager_daily::inside_brownian_walk(cx, memories, 0.5)
            }
            Self::GoToClosestVillage => {
                super::villager_daily::go_to_closest_village(cx, memories, 0.5, 4)
            }
            Self::ValidateNearbyPoi(_)
            | Self::PoiCompetitorScan
            | Self::AcquirePoi(_)
            | Self::GoToPotentialJobSite
            | Self::YieldJobSite
            | Self::AssignProfessionFromJobSite
            | Self::ResetProfession
            | Self::WorkAtPoi(_)
            | Self::StrollToPoiList(_) => super::villager_job::trigger(self, cx, memories, time),
            Self::WorkAtComposter(_) | Self::HarvestFarmland(_) | Self::UseBonemeal(_) => {
                super::villager_farm::trigger(self, cx, memories, time)
            }
            Self::ShowTradesToPlayer(_)
            | Self::GiveGiftToHero(_)
            | Self::SocializeAtBell
            | Self::TradeWithVillager(_) => {
                super::villager_social::trigger(self, cx, memories, time)
            }
            Self::VillagerMakeLove(_) => super::villager_breed::trigger(self, cx, memories, time),
            Self::VillagerPanicTrigger
            | Self::ReactToBell
            | Self::SetRaidStatus
            | Self::VillagerCalmDown
            | Self::RingBell
            | Self::MoveToSkySeeingSpot
            | Self::ResetRaidStatus => super::villager_raid::trigger(self, cx, memories, time),
            Self::LocateHidingPlace(state) => {
                super::villager_raid::locate_hiding_place(state, cx, memories)
            }
            Self::SetHiddenState(state) => {
                super::villager_raid::set_hidden_state(state, cx, memories, time)
            }
        }
    }

    /// The timed `checkExtraStartConditions`.
    pub fn check_extra(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories) -> bool {
        match self {
            Self::LookAndFollowTradingPlayerSink => {
                super::villager_daily::look_and_follow_trading_player_check(cx, memories)
            }
            Self::JumpOnBed(state) => super::villager_daily::jump_on_bed_check(state, cx, memories),
            Self::SleepInBed(state) => {
                super::villager_daily::sleep_in_bed_check(state, cx, memories)
            }
            Self::GoToPotentialJobSite | Self::WorkAtPoi(_) => {
                super::villager_job::check_extra(self, cx, memories)
            }
            Self::WorkAtComposter(_) | Self::HarvestFarmland(_) | Self::UseBonemeal(_) => {
                super::villager_farm::check_extra(self, cx, memories)
            }
            Self::ShowTradesToPlayer(_) | Self::GiveGiftToHero(_) | Self::TradeWithVillager(_) => {
                super::villager_social::check_extra(self, cx, memories)
            }
            Self::VillagerMakeLove(_) => super::villager_breed::check_extra(self, cx, memories),
            Self::VillagerPanicTrigger => super::villager_raid::check_extra(self, cx, memories),
            Self::CelebrateVillagersSurvivedRaid(state) => {
                super::villager_raid::celebrate_check_extra(state, cx, memories)
            }
            _ => false,
        }
    }

    /// The timed `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {
        match self {
            Self::LookAndFollowTradingPlayerSink => {
                super::villager_daily::look_and_follow_trading_player_start(cx, memories);
            }
            Self::JumpOnBed(state) => {
                super::villager_daily::jump_on_bed_start(state, cx, memories);
            }
            Self::SleepInBed(state) => {
                super::villager_daily::sleep_in_bed_start(state, cx, memories, time);
            }
            Self::GoToPotentialJobSite | Self::WorkAtPoi(_) => {
                super::villager_job::start(self, cx, memories, time);
            }
            Self::WorkAtComposter(_) | Self::HarvestFarmland(_) | Self::UseBonemeal(_) => {
                super::villager_farm::start(self, cx, memories, time);
            }
            Self::ShowTradesToPlayer(_) | Self::GiveGiftToHero(_) | Self::TradeWithVillager(_) => {
                super::villager_social::start(self, cx, memories, time);
            }
            Self::VillagerMakeLove(_) => super::villager_breed::start(self, cx, memories, time),
            Self::VillagerPanicTrigger => {
                super::villager_raid::start(self, cx, memories, time);
            }
            _ => {}
        }
    }

    /// The timed `canStillUse`.
    pub fn can_still_use(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
        time: i64,
    ) -> bool {
        match self {
            Self::LookAndFollowTradingPlayerSink => {
                super::villager_daily::look_and_follow_trading_player_check(cx, memories)
            }
            Self::JumpOnBed(state) => {
                super::villager_daily::jump_on_bed_can_still_use(state, cx, memories)
            }
            Self::SleepInBed(state) => {
                super::villager_daily::sleep_in_bed_can_still_use(state, cx, memories)
            }
            Self::GoToPotentialJobSite | Self::WorkAtPoi(_) => {
                super::villager_job::can_still_use(self, cx, memories, time)
            }
            Self::WorkAtComposter(_) | Self::HarvestFarmland(_) | Self::UseBonemeal(_) => {
                super::villager_farm::can_still_use(self, cx, memories, time)
            }
            Self::ShowTradesToPlayer(_) | Self::GiveGiftToHero(_) | Self::TradeWithVillager(_) => {
                super::villager_social::can_still_use(self, cx, memories, time)
            }
            Self::VillagerMakeLove(_) => {
                super::villager_breed::can_still_use(self, cx, memories, time)
            }
            Self::VillagerPanicTrigger => {
                super::villager_raid::can_still_use(self, cx, memories, time)
            }
            Self::CelebrateVillagersSurvivedRaid(state) => {
                super::villager_raid::celebrate_can_still_use(state, cx)
            }
            _ => false,
        }
    }

    /// The timed `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {
        match self {
            Self::LookAndFollowTradingPlayerSink => {
                super::villager_daily::look_and_follow_trading_player_tick(cx, memories);
            }
            Self::JumpOnBed(state) => {
                super::villager_daily::jump_on_bed_tick(state, cx, memories);
            }
            Self::SleepInBed(state) => {
                super::villager_daily::sleep_in_bed_tick(state, cx, memories);
            }
            Self::GoToPotentialJobSite | Self::WorkAtPoi(_) => {
                super::villager_job::tick(self, cx, memories, time);
            }
            Self::WorkAtComposter(_) | Self::HarvestFarmland(_) | Self::UseBonemeal(_) => {
                super::villager_farm::tick(self, cx, memories, time);
            }
            Self::ShowTradesToPlayer(_) | Self::GiveGiftToHero(_) | Self::TradeWithVillager(_) => {
                super::villager_social::tick(self, cx, memories, time);
            }
            Self::VillagerMakeLove(_) => super::villager_breed::tick(self, cx, memories, time),
            Self::VillagerPanicTrigger => {
                super::villager_raid::tick(self, cx, memories, time);
            }
            Self::CelebrateVillagersSurvivedRaid(state) => {
                super::villager_raid::celebrate_tick(state, cx);
            }
            _ => {}
        }
    }

    /// The timed `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {
        match self {
            Self::LookAndFollowTradingPlayerSink => {
                super::villager_daily::look_and_follow_trading_player_stop(memories);
            }
            Self::JumpOnBed(state) => {
                super::villager_daily::jump_on_bed_stop(state, cx, memories);
            }
            Self::SleepInBed(state) => {
                super::villager_daily::sleep_in_bed_stop(state, cx, memories, time);
            }
            Self::GoToPotentialJobSite | Self::WorkAtPoi(_) => {
                super::villager_job::stop(self, cx, memories, time);
            }
            Self::WorkAtComposter(_) | Self::HarvestFarmland(_) | Self::UseBonemeal(_) => {
                super::villager_farm::stop(self, cx, memories, time);
            }
            Self::ShowTradesToPlayer(_) | Self::GiveGiftToHero(_) | Self::TradeWithVillager(_) => {
                super::villager_social::stop(self, cx, memories, time);
            }
            Self::VillagerMakeLove(_) => super::villager_breed::stop(self, cx, memories, time),
            Self::CelebrateVillagersSurvivedRaid(state) => {
                super::villager_raid::celebrate_stop(state, memories);
            }
            _ => {}
        }
    }
}
