//! `PiglinSpecificSensor` (`piglin_specific_sensor`) and `PiglinBruteSpecificSensor`
//! (`piglin_brute_specific_sensor`) (M11c1 PG): scan rate 20, no draws.
//!
//! **The piglin's**: `nearest_repellent` is the first `#minecraft:piglin_repellents` block of
//! `findBlocksInBoxByManhattanDistance(blockPosition, 8, 4)` (a soul campfire only when lit).
//! Then the visible living entities, nearest first: a hoglin is the first baby hoglin, or an
//! adult (counted; the first that may be hunted is `nearest_visible_huntable_hoglin`); a brute
//! and an adult piglin join `nearest_visible_adult_piglins` (their count is
//! `visible_adult_piglin_count`); a player is the first targetable player not wearing a
//! `#piglin_safe_armor` piece the piglin can attack and the first non-spectator player holding a
//! `#piglin_loved` item; the first wither skeleton or wither is the nemesis; after it, or for
//! any other entity, the first zombified piglin or zoglin is `nearest_visible_zombified`.
//! `nearby_adult_piglins` are the adult piglins and brutes among the nearest living entities.
//!
//! **The brute's**: the nearest visible wither skeleton or wither, and the nearby adult
//! piglins.

use plank_items::ItemId;
use plank_types::BlockPos;

use super::hoglin::block_in_tag;
use crate::entity::ai::brain::behaviors::panic::manhattan_box;
use crate::entity::ai::brain::memory::{Memories, MemoryId, MemoryValue};
use crate::entity::ai::{AiCx, LivingFacts};
use crate::entity::mob::MobCtx;
use crate::entity::types::type_id;
use crate::entity::{EntityKind, EntityRef};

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

/// `PiglinAi.REPELLENT_DETECTION_RANGE_HORIZONTAL`.
pub const REPELLENT_RANGE_HORIZONTAL: i32 = 8;
/// `PiglinAi.REPELLENT_DETECTION_RANGE_VERTICAL`.
pub const REPELLENT_RANGE_VERTICAL: i32 = 4;

fn name_of(facts: &LivingFacts) -> &'static str {
    crate::entity::types::type_name(facts.type_id).unwrap_or("")
}

/// The piglin sensor's `doTick`.
pub fn scan(cx: &mut AiCx<'_, '_>, memories: &mut Memories) {
    let repellent = find_nearest_repellent(cx.mob);
    memories.set_optional(MemoryId::NearestRepellent, repellent.map(MemoryValue::Pos));
    let visible = memories.find_all_visible(cx, &mut |_| true);
    let mut nemesis = None;
    let mut huntable = None;
    let mut baby_hoglin = None;
    let mut baby_piglin = None;
    let mut zombified = None;
    let mut not_wearing_gold = None;
    let mut holding_loved = None;
    let mut hoglins = 0;
    let mut adult_piglins = Vec::new();
    for facts in &visible {
        match name_of(facts) {
            "minecraft:hoglin" => {
                if facts.baby && baby_hoglin.is_none() {
                    baby_hoglin = Some(facts.entity);
                } else if !facts.baby {
                    hoglins += 1;
                    if huntable.is_none() && hoglin_can_be_hunted(cx.mob, facts.entity) {
                        huntable = Some(facts.entity);
                    }
                }
            }
            "minecraft:piglin_brute" => adult_piglins.push(facts.entity),
            "minecraft:piglin" => {
                if facts.baby && baby_piglin.is_none() {
                    baby_piglin = Some(facts.entity);
                } else if !facts.baby {
                    adult_piglins.push(facts.entity);
                }
            }
            "minecraft:player" => {
                if not_wearing_gold.is_none()
                    && !player_wears_safe_armor(cx.mob, facts.entity)
                    && crate::entity::mob::kinds::can_attack(cx.mob, facts)
                {
                    not_wearing_gold = Some(facts.entity);
                }
                if holding_loved.is_none() && !facts.spectator && holds_loved_item(facts) {
                    holding_loved = Some(facts.entity);
                }
            }
            name => {
                let wither = matches!(name, "minecraft:wither_skeleton" | "minecraft:wither");
                if nemesis.is_some() || !wither {
                    if zombified.is_none() && is_zombified(name) {
                        zombified = Some(facts.entity);
                    }
                } else {
                    nemesis = Some(facts.entity);
                }
            }
        }
    }
    let _ = baby_piglin;
    let nearby = nearby_adult_piglins(cx.mob, memories);
    let entity = |e: Option<EntityRef>| e.map(MemoryValue::Entity);
    memories.set_optional(MemoryId::NearestVisibleNemesis, entity(nemesis));
    memories.set_optional(MemoryId::NearestVisibleHuntableHoglin, entity(huntable));
    memories.set_optional(MemoryId::NearestVisibleBabyHoglin, entity(baby_hoglin));
    memories.set_optional(MemoryId::NearestVisibleZombified, entity(zombified));
    memories.set_optional(
        MemoryId::NearestTargetablePlayerNotWearingGold,
        entity(not_wearing_gold),
    );
    memories.set_optional(
        MemoryId::NearestPlayerHoldingWantedItem,
        entity(holding_loved),
    );
    memories.set(MemoryId::NearbyAdultPiglins, MemoryValue::Entities(nearby));
    let count = i32::try_from(adult_piglins.len()).unwrap_or(i32::MAX);
    memories.set(
        MemoryId::NearestVisibleAdultPiglins,
        MemoryValue::Entities(adult_piglins),
    );
    memories.set(MemoryId::VisibleAdultPiglinCount, MemoryValue::Int(count));
    memories.set(MemoryId::VisibleAdultHoglinCount, MemoryValue::Int(hoglins));
}

/// The piglin brute sensor's `doTick`.
pub fn scan_brute(cx: &mut AiCx<'_, '_>, memories: &mut Memories) {
    let nemesis = memories
        .find_visible(cx, &mut |facts| {
            matches!(
                name_of(facts),
                "minecraft:wither_skeleton" | "minecraft:wither"
            )
        })
        .map(|facts| MemoryValue::Entity(facts.entity));
    let nearby = nearby_adult_piglins(cx.mob, memories);
    memories.set_optional(MemoryId::NearestVisibleNemesis, nemesis);
    memories.set(MemoryId::NearbyAdultPiglins, MemoryValue::Entities(nearby));
}

/// `PiglinAi.findNearbyAdultPiglins(brain)`: the adult piglins and brutes among the nearest
/// living entities.
pub fn nearby_adult_piglins(cx: &MobCtx<'_>, memories: &Memories) -> Vec<EntityRef> {
    let (piglin, brute) = (
        type_id("minecraft:piglin").unwrap_or(-1),
        type_id("minecraft:piglin_brute").unwrap_or(-1),
    );
    memories
        .entities(MemoryId::NearestLivingEntities)
        .iter()
        .copied()
        .filter(|&entity| {
            cx.living(entity)
                .is_some_and(|f| !f.baby && (f.type_id == piglin || f.type_id == brute))
        })
        .collect()
}

/// `PiglinAi.isZombified`: a zombified piglin or a zoglin (by type name).
pub fn is_zombified(name: &str) -> bool {
    matches!(name, "minecraft:zombified_piglin" | "minecraft:zoglin")
}

/// Whether the stored hoglin `entity` may be hunted (`Hoglin.canBeHunted`).
fn hoglin_can_be_hunted(cx: &MobCtx<'_>, entity: EntityRef) -> bool {
    let EntityRef::Stored(id) = entity else {
        return false;
    };
    match cx.world.context_ref().entities.get(id).map(|e| &e.kind) {
        Some(EntityKind::Mob(mob)) => crate::entity::mob::kinds::hoglin::can_be_hunted(mob),
        _ => false,
    }
}

/// Whether `item` is in the item tag `tag`.
pub fn item_in_tag(item: ItemId, tag: &str) -> bool {
    plank_data::tags::registry_tag("minecraft:item", tag)
        .is_some_and(|t| t.contains(u32::from(item.raw())))
}

/// `PiglinAi.isPlayerHoldingLovedItem`: a player holding a `#piglin_loved` item in a hand.
pub fn holds_loved_item(facts: &LivingFacts) -> bool {
    facts.is_player
        && facts
            .hands
            .iter()
            .any(|&item| item_in_tag(item, "minecraft:piglin_loved"))
}

/// `PiglinAi.isWearingSafeArmor` of the player `entity`: a `#piglin_safe_armor` piece in an
/// armour slot. A mob or an unknown player wears none.
pub fn player_wears_safe_armor(cx: &MobCtx<'_>, entity: EntityRef) -> bool {
    let EntityRef::Player(id) = entity else {
        return false;
    };
    cx.world
        .players()
        .iter()
        .find(|p| p.entity_id == id)
        .is_some_and(|p| {
            p.armor
                .iter()
                .any(|&item| item_in_tag(item, "minecraft:piglin_safe_armor"))
        })
}

/// `findNearestRepellent`.
fn find_nearest_repellent(cx: &MobCtx<'_>) -> Option<BlockPos> {
    let origin = cx.base().block_pos();
    let world = cx.world.as_dyn();
    manhattan_box(
        origin,
        REPELLENT_RANGE_HORIZONTAL,
        REPELLENT_RANGE_VERTICAL,
        REPELLENT_RANGE_HORIZONTAL,
    )
    .into_iter()
    .find(|&pos| is_repellent(world.state(pos)))
}

/// `isValidRepellent`: a `#piglin_repellents` block, a soul campfire only when lit.
pub fn is_repellent(state: u16) -> bool {
    if !block_in_tag(state, "minecraft:piglin_repellents") {
        return false;
    }
    if crate::blocks::families::state::name(state) == "minecraft:soul_campfire" {
        return crate::blocks::families::state::get(state, "lit") == Some("true");
    }
    true
}
