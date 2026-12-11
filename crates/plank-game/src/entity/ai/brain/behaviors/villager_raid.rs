//! RB-owned neutral village raid behavior entry point.
use super::villager::VillagerBehavior;
use crate::entity::ai::AiCx;
use crate::entity::ai::brain::memory::Memories;

/// Until implemented, no behavior starts and no random source is used.
pub fn trigger(
    kind: &mut VillagerBehavior,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
    time: i64,
) -> bool {
    let _ = (kind, cx, memories, time);
    false
}

/// Neutral timed `checkExtraStartConditions`: nothing starts and no duration is drawn.
pub fn check_extra(
    kind: &mut VillagerBehavior,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
) -> bool {
    let _ = (kind, cx, memories);
    false
}

/// Neutral timed `start`: no effect.
pub fn start(
    kind: &mut VillagerBehavior,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
    time: i64,
) {
    let _ = (kind, cx, memories, time);
}

/// Neutral timed `canStillUse`: nothing keeps running.
pub fn can_still_use(
    kind: &mut VillagerBehavior,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
    time: i64,
) -> bool {
    let _ = (kind, cx, memories, time);
    false
}

/// Neutral timed `tick`: no effect.
pub fn tick(
    kind: &mut VillagerBehavior,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
    time: i64,
) {
    let _ = (kind, cx, memories, time);
}

/// Neutral timed `stop`: no effect.
pub fn stop(
    kind: &mut VillagerBehavior,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
    time: i64,
) {
    let _ = (kind, cx, memories, time);
}

/// `VillagerGoalPackages.raidExistsAndActive`: a raid at the body that is active and
/// neither won nor lost. Neutral until RB implements it.
pub fn raid_exists_and_active(_cx: &mut AiCx<'_, '_>, _memories: &mut Memories) -> bool {
    false
}

/// `VillagerGoalPackages.raidExistsAndNotVictory`: the source returns true for a raid at
/// the body that is victorious (its name notwithstanding). Neutral until RB implements it.
pub fn raid_exists_and_not_victory(_cx: &mut AiCx<'_, '_>, _memories: &mut Memories) -> bool {
    false
}
