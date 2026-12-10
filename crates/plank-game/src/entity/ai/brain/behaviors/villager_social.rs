//! WG-owned neutral village social behavior entry point.
use super::villager::VillagerBehavior;
use crate::entity::ai::AiCx;
use crate::entity::ai::brain::memory::Memories;

/// Until implemented, no behavior starts and no random source is used.
pub fn trigger(
    kind: VillagerBehavior,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
    time: i64,
) -> bool {
    let _ = (kind, cx, memories, time);
    false
}

/// Neutral timed `checkExtraStartConditions`: nothing starts and no duration is drawn.
pub fn check_extra(kind: VillagerBehavior, cx: &mut AiCx<'_, '_>, memories: &mut Memories) -> bool {
    let _ = (kind, cx, memories);
    false
}

/// Neutral timed `start`: no effect.
pub fn start(kind: VillagerBehavior, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {
    let _ = (kind, cx, memories, time);
}

/// Neutral timed `canStillUse`: nothing keeps running.
pub fn can_still_use(
    kind: VillagerBehavior,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
    time: i64,
) -> bool {
    let _ = (kind, cx, memories, time);
    false
}

/// Neutral timed `tick`: no effect.
pub fn tick(kind: VillagerBehavior, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {
    let _ = (kind, cx, memories, time);
}

/// Neutral timed `stop`: no effect.
pub fn stop(kind: VillagerBehavior, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {
    let _ = (kind, cx, memories, time);
}
