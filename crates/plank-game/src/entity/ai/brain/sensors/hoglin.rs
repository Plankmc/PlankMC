//! `HoglinSpecificSensor` (`hoglin_specific_sensor`) (M11c1 SK seam: a stub that sets nothing; HG implements it).

use crate::entity::ai::AiCx;
use crate::entity::ai::brain::memory::{Memories, MemoryId};

/// `requires()`: the memories the sensor registers.
pub const REQUIRES: &[MemoryId] = &[
    MemoryId::NearestVisibleLivingEntities,
    MemoryId::NearestRepellent,
    MemoryId::NearestVisibleAdultPiglin,
    MemoryId::NearestVisibleAdultHoglins,
    MemoryId::VisibleAdultPiglinCount,
    MemoryId::VisibleAdultHoglinCount,
];

/// `doTick`.
pub fn scan(cx: &mut AiCx<'_, '_>, memories: &mut Memories) {
    let _ = (cx, memories);
}
