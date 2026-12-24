//! SP's infested block tests: the host table, `spawnAfterBreak` and its refusals.

#![allow(clippy::unwrap_used, reason = "test data")]

use plank_data::blocks::default_state;
use plank_items::ItemStack;
use plank_types::BlockPos;

use super::*;
use crate::entity::EntityKind;
use crate::loot::tests::tool;
use crate::world::BlockWorld;
use crate::world::memory::MemoryWorld;

const POS: BlockPos = BlockPos::new(3, 64, 5);

fn state(name: &str) -> u16 {
    default_state(name).unwrap()
}

fn silverfish(world: &MemoryWorld) -> Vec<Vec3> {
    let id = crate::entity::types::type_id("minecraft:silverfish").unwrap();
    world
        .context_ref()
        .entities
        .iter()
        .filter(|e| e.base.type_id == id && matches!(e.kind, EntityKind::Mob(_)))
        .map(|e| e.base.pos)
        .collect()
}

/// Every host maps to its twin and back, and only hosts and twins are recognised.
#[test]
fn hosts_and_twins_map_both_ways() {
    for (host, twin) in PAIRS {
        let (host, twin) = (state(host), state(twin));
        assert!(is_compatible_host(host) && !is_infested(host));
        assert!(is_infested(twin) && !is_compatible_host(twin));
        assert_eq!(infested_by_host(host), Some(twin));
        assert_eq!(host_by_infested(twin), Some(host));
    }
    assert!(!is_compatible_host(state("minecraft:dirt")));
    assert_eq!(infested_by_host(state("minecraft:dirt")), None);
    assert_eq!(host_by_infested(state("minecraft:stone")), None);
}

/// Deepslate's axis is copied to its twin and back.
#[test]
fn deepslate_keeps_its_axis() {
    let block = plank_data::blocks::block_of_state(state("minecraft:deepslate")).unwrap();
    for offset in 0..3 {
        let host = block.first_state + offset;
        let twin = infested_by_host(host).unwrap();
        let twin_block = plank_data::blocks::block_of_state(twin).unwrap();
        assert_eq!(twin_block.name, "minecraft:infested_deepslate");
        assert_eq!(twin - twin_block.first_state, offset);
        assert_eq!(host_by_infested(twin), Some(host));
    }
}

/// A broken infested block lets one silverfish out at the bottom centre of the block.
#[test]
fn breaking_spawns_a_silverfish() {
    let mut world = MemoryWorld::new();
    let infested = state("minecraft:infested_stone");
    spawn_after_break(&mut world, POS, infested, &ItemStack::EMPTY, true);
    assert_eq!(silverfish(&world), vec![Vec3::new(3.5, 64.0, 5.5)]);
    let events = world.context_ref().events.entities.events().to_vec();
    assert!(
        events
            .iter()
            .any(|e| matches!(e, EntityEvent::EntityEvent { event: 20, .. }))
    );
}

/// No silverfish for a plain block, with `block_drops` off, or with Silk Touch.
#[test]
fn refusals_spawn_nothing() {
    let mut world = MemoryWorld::new();
    let infested = state("minecraft:infested_cobblestone");
    spawn_after_break(
        &mut world,
        POS,
        state("minecraft:cobblestone"),
        &ItemStack::EMPTY,
        true,
    );
    spawn_after_break(&mut world, POS, infested, &ItemStack::EMPTY, false);
    let silk = tool("minecraft:diamond_pickaxe", &[("minecraft:silk_touch", 1)]);
    spawn_after_break(&mut world, POS, infested, &silk, true);
    assert!(silverfish(&world).is_empty());
    // Another enchantment does not stop it.
    let fortune = tool("minecraft:diamond_pickaxe", &[("minecraft:fortune", 3)]);
    spawn_after_break(&mut world, POS, infested, &fortune, true);
    assert_eq!(silverfish(&world).len(), 1);
}

/// A destroyed infested block (a mob's `destroyBlock` with drops) lets its silverfish out when
/// the drops are resolved.
#[test]
fn resolved_drops_spawn_the_silverfish() {
    let mut world = MemoryWorld::new();
    let infested = state("minecraft:infested_stone_bricks");
    world.put(POS, infested);
    crate::world::destroy_block(&mut world, POS, true, None, 512);
    let mut random = crate::loot::drops::DropRandom::new(2);
    crate::loot::drops::resolve_drop_resources(&mut world, &mut random, true);
    assert_eq!(silverfish(&world).len(), 1);
    assert!(plank_data::blocks::is_air(world.state(POS)));
}

/// Paper's `snapTo(..., 0, 0)` sets the head yaw with the yaw.
#[test]
fn the_silverfish_faces_yaw_zero_with_its_head() {
    let mut world = MemoryWorld::new();
    spawn_infestation(&mut world, POS);
    let entity = world.context_ref().entities.iter().next().unwrap();
    let EntityKind::Mob(mob) = &entity.kind else {
        panic!("not a mob");
    };
    assert_eq!((entity.base.yaw, mob.mob.body.head_yaw), (0.0, 0.0));
}
