//! `PiglinSpecificSensor` (`piglin_specific_sensor`) and `PiglinBruteSpecificSensor` (`piglin_brute_specific_sensor`) (M11c1 SK seam: a stub that sets nothing; PG implements it).

use crate::entity::ai::AiCx;
use crate::entity::ai::brain::memory::{Memories, MemoryId};

/// The piglin sensor's `requires()`.
pub const REQUIRES: &[MemoryId] = &[
    MemoryId::NearestVisibleLivingEntities,
    MemoryId::NearestLivingEntities,
    MemoryId::NearestVisibleNemesis,
    MemoryId::NearestTargetablePlayerNotWearingGold,
    MemoryId::NearestPlayerHoldingWantedItem,
    MemoryId::NearestVisibleHuntableHoglin,
    MemoryId::NearestVisibleBabyHoglin,
    MemoryId::NearestVisibleAdultPiglins,
    MemoryId::NearbyAdultPiglins,
    MemoryId::VisibleAdultPiglinCount,
    MemoryId::VisibleAdultHoglinCount,
    MemoryId::NearestRepellent,
];

/// The piglin brute sensor's `requires()`.
pub const BRUTE_REQUIRES: &[MemoryId] = &[
    MemoryId::NearestVisibleLivingEntities,
    MemoryId::NearestVisibleNemesis,
    MemoryId::NearbyAdultPiglins,
];

/// The piglin sensor's `doTick`.
pub fn scan(cx: &mut AiCx<'_, '_>, memories: &mut Memories) {
    let _ = (cx, memories);
}

/// The piglin brute sensor's `doTick`.
pub fn scan_brute(cx: &mut AiCx<'_, '_>, memories: &mut Memories) {
    let _ = (cx, memories);
}
