//! BR-owned neutral village breeding behavior entry point.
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
