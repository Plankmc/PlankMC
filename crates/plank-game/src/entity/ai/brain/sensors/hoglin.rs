//! `HoglinSpecificSensor` (`hoglin_specific_sensor`, M11c1 HG): scan rate 20, no draws.
//!
//! - `nearest_repellent`: the first `#minecraft:hoglin_repellents` block of
//!   `findBlocksInBoxByManhattanDistance(blockPosition, 8, 4)` (8 horizontally, 4
//!   vertically, vanilla's manhattan order);
//! - among the visible living entities that are adults and piglins or hoglins (the classes:
//!   no brute, no zoglin), in nearest-first order: the first piglin
//!   (`nearest_visible_adult_piglin`), the piglin count (`visible_adult_piglin_count`), the
//!   hoglins (`nearest_visible_adult_hoglins`, cleared when empty) and their count
//!   (`visible_adult_hoglin_count`).
//!
//! The repellent and the hoglins are mirrored into the hoglin's own fields
//! ([`crate::entity::mob::kinds::hoglin::HoglinData`]), which code outside the brain tick
//! reads while the AI is detached (the walk target value, a hurt during its own tick).

use plank_data::tags::registry_tag;
use plank_types::BlockPos;

use crate::entity::ai::AiCx;
use crate::entity::ai::brain::behaviors::panic::manhattan_box;
use crate::entity::ai::brain::memory::{Memories, MemoryId, MemoryValue};
use crate::entity::mob::species::Species;
use crate::entity::types::type_id;

/// `requires()`: the memories the sensor registers.
pub const REQUIRES: &[MemoryId] = &[
    MemoryId::NearestVisibleLivingEntities,
    MemoryId::NearestRepellent,
    MemoryId::NearestVisibleAdultPiglin,
    MemoryId::NearestVisibleAdultHoglins,
    MemoryId::VisibleAdultPiglinCount,
    MemoryId::VisibleAdultHoglinCount,
];

/// `HoglinAi.REPELLENT_DETECTION_RANGE_HORIZONTAL`.
pub const REPELLENT_RANGE_HORIZONTAL: i32 = 8;
/// `HoglinAi.REPELLENT_DETECTION_RANGE_VERTICAL`.
pub const REPELLENT_RANGE_VERTICAL: i32 = 4;

/// `doTick`.
pub fn scan(cx: &mut AiCx<'_, '_>, memories: &mut Memories) {
    let repellent = find_nearest_repellent(cx);
    memories.set_optional(MemoryId::NearestRepellent, repellent.map(MemoryValue::Pos));
    let (piglin, hoglin) = (
        type_id("minecraft:piglin").unwrap_or(-1),
        type_id("minecraft:hoglin").unwrap_or(-1),
    );
    let found = memories.find_all_visible(cx, &mut |facts| {
        !facts.baby && (facts.type_id == piglin || facts.type_id == hoglin)
    });
    let piglins: Vec<_> = found.iter().filter(|f| f.type_id == piglin).collect();
    let hoglins: Vec<_> = found
        .iter()
        .filter(|f| f.type_id == hoglin)
        .map(|f| f.entity)
        .collect();
    memories.set_optional(
        MemoryId::NearestVisibleAdultPiglin,
        piglins.first().map(|f| MemoryValue::Entity(f.entity)),
    );
    let hoglin_count = i32::try_from(hoglins.len()).unwrap_or(i32::MAX);
    memories.set(
        MemoryId::NearestVisibleAdultHoglins,
        MemoryValue::Entities(hoglins.clone()),
    );
    memories.set(
        MemoryId::VisibleAdultPiglinCount,
        MemoryValue::Int(i32::try_from(piglins.len()).unwrap_or(i32::MAX)),
    );
    memories.set(
        MemoryId::VisibleAdultHoglinCount,
        MemoryValue::Int(hoglin_count),
    );
    if let Species::Hoglin(data) = &mut cx.mob.mob_mut().species {
        data.repellent = repellent;
        data.visible_adult_hoglins = hoglins;
    }
}

/// `findNearestRepellent`.
fn find_nearest_repellent(cx: &AiCx<'_, '_>) -> Option<BlockPos> {
    let origin = cx.mob.base().block_pos();
    let world = cx.mob.world.as_dyn();
    manhattan_box(
        origin,
        REPELLENT_RANGE_HORIZONTAL,
        REPELLENT_RANGE_VERTICAL,
        REPELLENT_RANGE_HORIZONTAL,
    )
    .into_iter()
    .find(|&pos| is_repellent(world.state(pos)))
}

/// Whether the block state `state` is in `#minecraft:hoglin_repellents`.
pub fn is_repellent(state: u16) -> bool {
    block_in_tag(state, "minecraft:hoglin_repellents")
}

/// Whether the block of `state` is in the block tag `tag`.
pub fn block_in_tag(state: u16, tag: &str) -> bool {
    let Some(tag) = registry_tag("minecraft:block", tag) else {
        return false;
    };
    plank_data::blocks::block_index(state)
        .and_then(|index| u32::try_from(index).ok())
        .is_some_and(|id| tag.contains(id))
}
