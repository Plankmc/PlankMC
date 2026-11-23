//! The sweep attack (M10 design D37): victims in the target's box inflated by (1, 0.25, 1)
//! within 3 blocks, in the index's query order, damage `1 + sweeping_damage_ratio × base`.
//!
//! W0 stub: no victims. MR (W4) fills it.

use plank_data::shapes::Aabb;

use crate::entity::index::IndexEntry;
use crate::world::BlockWorld;

/// The sweep victims around a target with box `target_box`, for the attacker `attacker`.
pub fn victims(
    world: &dyn BlockWorld,
    attacker: i32,
    target: IndexEntry,
    target_box: &Aabb,
) -> Vec<IndexEntry> {
    let _ = (world, attacker, target, target_box);
    Vec::new()
}
