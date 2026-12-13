//! `NearestItemSensor` (`nearest_items`, M11c1 PG): scan rate 20, no draws.
//!
//! The item entities in the mob's box inflated by 32 horizontally and 16 vertically, nearest
//! first (a stable sort by squared distance), that the mob wants to pick up
//! ([`wants_to_pick_up`]), are closer than 32 blocks and are in its line of sight (the item's
//! eye height is 0.2125): the first is `nearest_visible_wanted_item`.

use plank_items::ItemStack;
use plank_types::Vec3;

use crate::entity::ai::AiCx;
use crate::entity::ai::brain::behaviors::distance_sqr;
use crate::entity::ai::brain::memory::{Memories, MemoryId, MemoryValue};
use crate::entity::index::IndexEntry;
use crate::entity::mob::MobCtx;
use crate::entity::mob::species::Species;
use crate::entity::{EntityKind, EntityRef};

/// `requires()`: the memories the sensor registers.
pub const REQUIRES: &[MemoryId] = &[MemoryId::NearestVisibleWantedItem];

/// `NearestItemSensor.XZ_RANGE`.
const XZ_RANGE: f64 = 32.0;
/// `NearestItemSensor.Y_RANGE`.
const Y_RANGE: f64 = 16.0;
/// `ItemEntity`'s eye height (`0.25 × 0.85`).
const ITEM_EYE_HEIGHT: f64 = 0.2125;

/// `doTick`.
pub fn scan(cx: &mut AiCx<'_, '_>, memories: &mut Memories) {
    let found = nearest_wanted_item(cx.mob, memories);
    memories.set_optional(
        MemoryId::NearestVisibleWantedItem,
        found.map(|id| MemoryValue::Entity(EntityRef::Stored(id))),
    );
}

/// The item entities around the mob in `cx`, nearest first: `(id, position, stack)`.
pub fn items_around(cx: &MobCtx<'_>, xz: f64, y: f64) -> Vec<(i32, Vec3, ItemStack)> {
    let body = cx.base();
    let pos = body.pos;
    let mut aabb = body.bounding_box();
    aabb[0] -= xz;
    aabb[1] -= y;
    aabb[2] -= xz;
    aabb[3] += xz;
    aabb[4] += y;
    aabb[5] += xz;
    let store = &cx.world.context_ref().entities;
    let mut items: Vec<(i32, Vec3, ItemStack)> = store
        .query(&aabb, |_| true)
        .into_iter()
        .filter_map(|entry| match entry {
            IndexEntry::Entity(id) => Some(id),
            IndexEntry::Player(_) => None,
        })
        .filter_map(|id| {
            let entity = store.get(id)?;
            match &entity.kind {
                EntityKind::Item(item) if entity.base.is_alive() => {
                    Some((id, entity.base.pos, item.stack().clone()))
                }
                _ => None,
            }
        })
        .collect();
    items.sort_by(|a, b| distance_sqr(pos, a.1).total_cmp(&distance_sqr(pos, b.1)));
    items
}

fn nearest_wanted_item(cx: &mut MobCtx<'_>, memories: &Memories) -> Option<i32> {
    let pos = cx.base().pos;
    let eye = cx.eye_pos();
    for (id, at, stack) in items_around(cx, XZ_RANGE, Y_RANGE) {
        if !wants_to_pick_up(cx, memories, &stack) {
            continue;
        }
        if distance_sqr(pos, at) >= XZ_RANGE * XZ_RANGE {
            continue;
        }
        let from = Vec3::new(pos.x, eye.y, pos.z);
        let to = Vec3::new(at.x, at.y + ITEM_EYE_HEIGHT, at.z);
        if crate::entity::ai::sensing::line_of_sight(&*cx.world, from, to) {
            return Some(id);
        }
    }
    None
}

/// `Mob.wantsToPickUp(level, stack)` of the brain mobs that use this sensor: the piglin's
/// ([`crate::entity::mob::kinds::piglin::wants_to_pick_up`]), the brute's golden axe, the
/// villager's inventory rules, else `canHoldItem` (true).
pub fn wants_to_pick_up(cx: &MobCtx<'_>, memories: &Memories, stack: &ItemStack) -> bool {
    match &cx.mob().species {
        Species::Piglin(_) => {
            crate::entity::mob::kinds::piglin::wants_to_pick_up(cx, memories, stack)
        }
        Species::PiglinBrute(_) => stack.item().name() == "minecraft:golden_axe",
        Species::Villager(_) => {
            crate::entity::ai::brain::behaviors::villager_farm::wants_to_pick_up(cx, stack)
        }
        // M11d AL: the allay wants items matching its held item while the inventory has room.
        Species::Allay(_) => crate::entity::mob::kinds::allay::wants_to_pick_up(cx, stack),
        _ => true,
    }
}
