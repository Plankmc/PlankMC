//! `minecraft:salmon` (FI): a schooling fish (schools of up to 5) with a size.
//!
//! **Size** (`Salmon.Variant`, saved as `type`, synched as `DATA_TYPE`): small, medium (the
//! default) or large, scaling the box by 0.5, 1 or 1.5. `finalizeSpawn` draws it first, from
//! the entity random `E` (`nextInt(95)` over the weights small 30, medium 50, large 15), then
//! runs the schooling fish's finalize. A bucket keeps it as `salmon/size`.

use super::super::Mob;
use super::super::sounds::{MobSoundSet, sound_id};
use super::super::species::SalmonSize;
use crate::entity::ai::MobAi;
use crate::util::java_random::JavaRandom;

/// `registerGoals` of the salmon: the schooling fish's.
pub fn register_goals(ai: &mut MobAi) {
    super::fish::register_goals(ai, true);
}

/// The weighted size draw of `finalizeSpawn` from `E`.
pub fn draw_size(e: &mut JavaRandom) -> SalmonSize {
    let roll = e.next_int(95);
    if roll < 30 {
        SalmonSize::Small
    } else if roll < 80 {
        SalmonSize::Medium
    } else {
        SalmonSize::Large
    }
}

/// The salmon's sounds (no step sound).
pub fn sounds(_mob: &Mob, _type_id: i32) -> MobSoundSet {
    MobSoundSet {
        ambient: sound_id("minecraft:entity.salmon.ambient"),
        hurt: sound_id("minecraft:entity.salmon.hurt"),
        death: sound_id("minecraft:entity.salmon.death"),
        step: None,
    }
}
