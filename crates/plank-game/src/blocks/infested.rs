//! Infested blocks (M11c1 SP, `InfestedBlock` and `InfestedRotatedPillarBlock`): the seven
//! stone-like hosts and their infested twins.
//!
//! The twin of a host has the same properties (deepslate's axis is copied), half its hardness
//! and an explosion resistance of 0.75 (the block data). Breaking one with drops on and without
//! an enchantment of `#prevents_infested_spawns` (Silk Touch), or blowing it up, spawns a
//! silverfish at the block's bottom centre (reason `SILVERFISH_BLOCK`, no `finalizeSpawn`) with
//! the poof animation ([`spawn_after_break`]); a silverfish merging into a block or waking its
//! friends goes through [`infested_by_host`] and [`host_by_infested`].

use crate::entity::EntityKind;
use plank_data::blocks::block_of_state;
use plank_items::{ComponentType, ItemStack};
use plank_types::{BlockPos, Vec3};

use crate::entity::events::EntityEvent;
use crate::entity::mob::spawn;
use crate::hooks::SpawnReason;
use crate::world::BlockWorld;

/// `(host, infested)` block names.
const PAIRS: &[(&str, &str)] = &[
    ("minecraft:stone", "minecraft:infested_stone"),
    ("minecraft:cobblestone", "minecraft:infested_cobblestone"),
    ("minecraft:stone_bricks", "minecraft:infested_stone_bricks"),
    (
        "minecraft:mossy_stone_bricks",
        "minecraft:infested_mossy_stone_bricks",
    ),
    (
        "minecraft:cracked_stone_bricks",
        "minecraft:infested_cracked_stone_bricks",
    ),
    (
        "minecraft:chiseled_stone_bricks",
        "minecraft:infested_chiseled_stone_bricks",
    ),
    ("minecraft:deepslate", "minecraft:infested_deepslate"),
];

/// The entity event of `Mob.spawnAnim` (the poof).
const SPAWN_ANIM_EVENT: i8 = 20;

/// `state` moved to the block named `other`, keeping its property offset.
fn counterpart(state: u16, from: &str, to: &str) -> Option<u16> {
    let block = block_of_state(state)?;
    if block.name != from {
        return None;
    }
    let target = plank_data::blocks::default_state(to)?;
    let target_first = block_of_state(target)?.first_state;
    Some(target_first + (state - block.first_state))
}

/// `InfestedBlock.isCompatibleHostBlock`.
pub fn is_compatible_host(state: u16) -> bool {
    block_of_state(state).is_some_and(|block| PAIRS.iter().any(|(host, _)| *host == block.name))
}

/// Whether `state` is an infested block (`instanceof InfestedBlock`).
pub fn is_infested(state: u16) -> bool {
    block_of_state(state).is_some_and(|block| PAIRS.iter().any(|(_, twin)| *twin == block.name))
}

/// `InfestedBlock.infestedStateByHost`: the infested state of a host state (its properties
/// copied).
pub fn infested_by_host(host: u16) -> Option<u16> {
    PAIRS
        .iter()
        .find_map(|(from, to)| counterpart(host, from, to))
}

/// `InfestedBlock.hostStateByInfested`: the host state of an infested state.
pub fn host_by_infested(infested: u16) -> Option<u16> {
    PAIRS
        .iter()
        .find_map(|(host, twin)| counterpart(infested, twin, host))
}

/// Whether `tool` has an enchantment of `#prevents_infested_spawns`.
fn prevents_spawns(tool: &ItemStack) -> bool {
    let tag = plank_data::tags::registry_tag(
        "minecraft:enchantment",
        "minecraft:prevents_infested_spawns",
    );
    match tool.get(ComponentType::ENCHANTMENTS) {
        Some(plank_items::ComponentValue::Enchantments(enchantments)) => enchantments
            .levels
            .keys()
            .any(|enchantment| tag.is_some_and(|tag| tag.contains(enchantment.id()))),
        _ => false,
    }
}

/// `InfestedBlock.spawnAfterBreak`: with the `block_drops` rule on and no Silk Touch-like
/// enchantment on `tool`, a broken infested block (`state`) at `pos` lets a silverfish out.
pub fn spawn_after_break(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    state: u16,
    tool: &ItemStack,
    block_drops_rule: bool,
) {
    if is_infested(state) && block_drops_rule && !prevents_spawns(tool) {
        spawn_infestation(world, pos);
    }
}

/// `InfestedBlock.spawnInfestation`: a silverfish (reason `SILVERFISH_BLOCK`) at the bottom
/// centre of `pos`, yaw and pitch 0, with the poof.
pub fn spawn_infestation(world: &mut dyn BlockWorld, pos: BlockPos) {
    let Some(silverfish) = crate::entity::types::type_id("minecraft:silverfish") else {
        return;
    };
    let at = Vec3::new(
        f64::from(pos.x) + 0.5,
        f64::from(pos.y),
        f64::from(pos.z) + 0.5,
    );
    let mut mob = spawn::create(world, silverfish, at);
    // `snapTo(..., 0, 0)`; Paper's also sets the head yaw.
    mob.base.yaw = 0.0;
    mob.base.old_yaw = 0.0;
    if let EntityKind::Mob(record) = &mut mob.kind {
        record.mob.body.head_yaw = 0.0;
    }
    if let Some(id) = spawn::add_mob(world, mob, SpawnReason::SilverfishBlock) {
        world
            .context()
            .events
            .entities
            .push(EntityEvent::EntityEvent {
                id,
                event: SPAWN_ANIM_EVENT,
            });
    }
}

#[cfg(test)]
mod tests;
