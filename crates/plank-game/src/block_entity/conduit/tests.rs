//! Conduits over an in-memory world: the frame, the powers and the eye.

use super::*;
use crate::world::memory::MemoryWorld;

#[test]
fn uuid_round_trip() {
    let uuid = 0x0123_4567_89AB_CDEF_0123_4567_89AB_CDEF;
    let tag = uuid_tag(uuid);
    let plank_nbt::Tag::IntArray(words) = tag else {
        panic!("not an int array");
    };
    assert_eq!(uuid_of(&words), Some(uuid));
    assert_eq!(uuid_of(&[1, 2, 3]), None);
}

#[test]
fn frame_needs_water_and_prismarine() {
    let mut world = MemoryWorld::new();
    let pos = BlockPos::new(8, 64, 8);
    world.put(pos, state::default_of("minecraft:conduit").unwrap());
    let mut effect_blocks = Vec::new();
    // Dry: no frame.
    assert!(!update_shape(world.as_dyn(), pos, &mut effect_blocks));
    assert!(effect_blocks.is_empty());
    // Fill the 3×3×3 with water.
    let water = state::default_of("minecraft:water").unwrap();
    for x in pos.x - 1..=pos.x + 1 {
        for y in pos.y - 1..=pos.y + 1 {
            for z in pos.z - 1..=pos.z + 1 {
                if BlockPos::new(x, y, z) != pos {
                    world.put(BlockPos::new(x, y, z), water);
                }
            }
        }
    }
    // Water alone: no prismarine.
    assert!(!update_shape(world.as_dyn(), pos, &mut effect_blocks));
    assert!(effect_blocks.is_empty());
    // The 24 ring blocks complete it.
    let prismarine = state::default_of("minecraft:prismarine").unwrap();
    let mut ring = Vec::new();
    for x in -2_i32..=2 {
        for y in -2_i32..=2 {
            for z in -2_i32..=2 {
                let (ax, ay, az) = (x.abs(), y.abs(), z.abs());
                if (ax > 1 || ay > 1 || az > 1)
                    && (x == 0 && (ay == 2 || az == 2)
                        || y == 0 && (ax == 2 || az == 2)
                        || z == 0 && (ax == 2 || ay == 2))
                {
                    ring.push(BlockPos::new(pos.x + x, pos.y + y, pos.z + z));
                }
            }
        }
    }
    assert_eq!(ring.len(), 42);
    for &at in &ring {
        world.put(at, prismarine);
    }
    assert!(update_shape(world.as_dyn(), pos, &mut effect_blocks));
    assert_eq!(effect_blocks.len(), 42);
    // One missing block still leaves 41, enough to stay active (and hunting needs 42).
    world.put(ring[0], water);
    assert!(update_shape(world.as_dyn(), pos, &mut effect_blocks));
    assert_eq!(effect_blocks.len(), 41);
}

#[test]
fn hunting_conduit_targets_and_hurts_a_wet_monster() {
    use plank_types::Vec3;
    let mut world = MemoryWorld::new();
    let pos = BlockPos::new(8, 64, 8);
    let conduit = state::with(
        state::default_of("minecraft:conduit").unwrap(),
        "waterlogged",
        "true",
    );
    world.set_block_default(pos, conduit, crate::world::flags::UpdateFlags::ALL);
    let water = state::default_of("minecraft:water").unwrap();
    for x in pos.x - 1..=pos.x + 1 {
        for y in pos.y - 1..=pos.y + 1 {
            for z in pos.z - 1..=pos.z + 1 {
                if BlockPos::new(x, y, z) != pos {
                    world.put(BlockPos::new(x, y, z), water);
                }
            }
        }
    }
    let prismarine = state::default_of("minecraft:prismarine").unwrap();
    for x in -2_i32..=2 {
        for y in -2_i32..=2 {
            for z in -2_i32..=2 {
                let (ax, ay, az) = (x.abs(), y.abs(), z.abs());
                if (ax > 1 || ay > 1 || az > 1)
                    && (x == 0 && (ay == 2 || az == 2)
                        || y == 0 && (ax == 2 || az == 2)
                        || z == 0 && (ax == 2 || ay == 2))
                {
                    world.put(BlockPos::new(pos.x + x, pos.y + y, pos.z + z), prismarine);
                }
            }
        }
    }
    let drowned = world.add_mob("minecraft:drowned", Vec3::new(8.5, 64.0, 10.5));
    world
        .context()
        .entities
        .get_mut(drowned)
        .unwrap()
        .base
        .physics
        .in_water = true;
    world.set_game_time(0);
    ticker(&mut world, pos);
    let nbt = world.block_entity(pos).unwrap().nbt.clone();
    let target = nbt.int_array("Target").and_then(uuid_of);
    assert!(target.is_some());
    let sounds: Vec<u32> = world
        .context_ref()
        .events
        .entities
        .events()
        .iter()
        .filter_map(|event| match event {
            crate::entity::events::EntityEvent::Sound { sound, .. } => Some(*sound),
            _ => None,
        })
        .collect();
    let attack = plank_data::registry::static_registry("minecraft:sound_event")
        .unwrap()
        .id_of("minecraft:block.conduit.attack.target")
        .unwrap();
    assert!(sounds.contains(&attack));
}

#[test]
fn effects_reach_wet_players_in_range() {
    use plank_types::Vec3;
    let mut world = MemoryWorld::new();
    let pos = BlockPos::new(8, 64, 8);
    world.put(pos, state::default_of("minecraft:conduit").unwrap());
    let water = state::default_of("minecraft:water").unwrap();
    world.put(BlockPos::new(8, 64, 9), water);
    world.add_player(crate::world::PlayerFacts::standing(
        1,
        Vec3::new(8.5, 64.0, 9.5),
    ));
    world.add_player(crate::world::PlayerFacts::standing(
        2,
        Vec3::new(8.5, 64.0, 40.5),
    ));
    // A frame of 24 blocks gives range 48 (24 / 7 × 16).
    let frame: Vec<BlockPos> = (0..24).map(|i| BlockPos::new(i, 64, 8)).collect();
    apply_effects(&mut world, pos, &frame);
    let events = world.context_ref().events.entities.events();
    let targets: Vec<i32> = events
        .iter()
        .filter_map(|event| match event {
            crate::entity::events::EntityEvent::PlayerEffect { target, effect } => {
                assert_eq!(effect.duration, EFFECT_DURATION);
                assert_eq!(effect.amplifier, 0);
                assert!(effect.ambient && effect.visible);
                Some(*target)
            }
            _ => None,
        })
        .collect();
    assert_eq!(targets, [1]);
}

/// The conduit asks with `Player`'s default predicate, which excludes spectators
/// (`EntitySelector.NO_SPECTATORS`, both versions).
#[test]
fn spectators_get_no_conduit_power() {
    use plank_types::{GameMode, Vec3};
    let mut world = MemoryWorld::new();
    let pos = BlockPos::new(8, 64, 8);
    world.put(pos, state::default_of("minecraft:conduit").unwrap());
    let water = state::default_of("minecraft:water").unwrap();
    world.put(BlockPos::new(8, 64, 9), water);
    world.add_player(crate::world::PlayerFacts::standing(
        1,
        Vec3::new(8.5, 64.0, 9.5),
    ));
    let mut spectator = crate::world::PlayerFacts::standing(3, Vec3::new(8.5, 64.0, 9.5));
    spectator.game_mode = GameMode::Spectator;
    spectator.spectator = true;
    world.add_player(spectator);
    let frame: Vec<BlockPos> = (0..24).map(|i| BlockPos::new(i, 64, 8)).collect();
    apply_effects(&mut world, pos, &frame);
    let targets: Vec<i32> = world
        .context_ref()
        .events
        .entities
        .events()
        .iter()
        .filter_map(|event| match event {
            crate::entity::events::EntityEvent::PlayerEffect { target, .. } => Some(*target),
            _ => None,
        })
        .collect();
    assert_eq!(targets, [1]);
}

/// The wetness is the fluid interaction box's (`Entity.isInWater`), not the feet and eye
/// cells': a player whose side overlaps a pool at its edge gets Conduit Power.
#[test]
fn a_player_overlapping_water_with_the_side_of_their_body_gets_the_power() {
    use plank_types::Vec3;
    let mut world = MemoryWorld::new();
    let pos = BlockPos::new(8, 64, 8);
    world.put(pos, state::default_of("minecraft:conduit").unwrap());
    let water = state::default_of("minecraft:water").unwrap();
    world.put(BlockPos::new(8, 64, 9), water);
    // The feet (z 10) and the eyes (z 10) are dry; the 0.6-wide box reaches z 9.9.
    world.add_player(crate::world::PlayerFacts::standing(
        1,
        Vec3::new(8.5, 64.0, 10.2),
    ));
    let frame: Vec<BlockPos> = (0..24).map(|i| BlockPos::new(i, 64, 8)).collect();
    apply_effects(&mut world, pos, &frame);
    let targets: Vec<i32> = world
        .context_ref()
        .events
        .entities
        .events()
        .iter()
        .filter_map(|event| match event {
            crate::entity::events::EntityEvent::PlayerEffect { target, .. } => Some(*target),
            _ => None,
        })
        .collect();
    assert_eq!(targets, [1]);
}

/// The frame blocks are recorded in x, y, z order, and a dry inner cube empties the list.
#[test]
fn frame_blocks_are_recorded_in_x_y_z_order() {
    let mut world = MemoryWorld::new();
    let pos = BlockPos::new(8, 64, 8);
    let water = state::default_of("minecraft:water").unwrap();
    let prismarine = state::default_of("minecraft:prismarine").unwrap();
    for x in -2_i32..=2 {
        for y in -2_i32..=2 {
            for z in -2_i32..=2 {
                let at = BlockPos::new(pos.x + x, pos.y + y, pos.z + z);
                let inner = x.abs() <= 1 && y.abs() <= 1 && z.abs() <= 1;
                world.put(at, if inner { water } else { prismarine });
            }
        }
    }
    let mut effect_blocks = vec![pos];
    assert!(update_shape(world.as_dyn(), pos, &mut effect_blocks));
    assert_eq!(effect_blocks.len(), 42);
    let keys: Vec<(i32, i32, i32)> = effect_blocks.iter().map(|b| (b.x, b.y, b.z)).collect();
    assert!(keys.is_sorted_by(|a, b| a < b), "{keys:?}");

    world.put(BlockPos::new(pos.x + 1, pos.y + 1, pos.z + 1), prismarine);
    assert!(!update_shape(world.as_dyn(), pos, &mut effect_blocks));
    assert!(effect_blocks.is_empty());
}

/// An inactive eye drops its target without looking at it; a stored target stays only while it
/// is alive and strictly inside the kill range, and is not replaced in the same call.
#[test]
fn the_destroy_target_is_kept_only_while_hunting_alive_and_close() {
    use plank_types::Vec3;
    let mut world = MemoryWorld::new();
    let pos = BlockPos::new(8, 64, 8);
    let drowned = world.add_mob("minecraft:drowned", Vec3::new(15.5, 64.0, 8.5));
    let base = &mut world.context().entities.get_mut(drowned).unwrap().base;
    base.physics.in_water = true;
    let uuid = base.uuid;

    assert_eq!(
        update_destroy_target(&mut world, pos, Some(uuid), true),
        Some(uuid)
    );
    assert_eq!(
        update_destroy_target(&mut world, pos, Some(uuid), false),
        None
    );
    assert_eq!(
        update_destroy_target(&mut world, pos, Some(uuid.wrapping_add(1)), true),
        None
    );
    // Seven blocks on one axis is inside; eight is not, though a search would find it there.
    let farther = BlockPos::new(7, 64, 8);
    assert_eq!(
        update_destroy_target(&mut world, farther, None, true),
        Some(uuid)
    );
    assert_eq!(
        update_destroy_target(&mut world, farther, Some(uuid), true),
        None
    );
    let base = &mut world.context().entities.get_mut(drowned).unwrap().base;
    base.removal = Some(crate::entity::RemovalReason::Killed);
    assert_eq!(
        update_destroy_target(&mut world, pos, Some(uuid), true),
        None
    );
}

/// `input instanceof Enemy`: not the other mobs of the monster category.
#[test]
fn a_conduit_hunts_enemies_not_the_monster_category() {
    use plank_types::Vec3;
    for (name, hunted) in [
        ("zombie_horse", false),
        ("zombie_nautilus", false),
        ("sulfur_cube", false),
        ("camel_husk", false),
        ("slime", true),
    ] {
        let mut world = MemoryWorld::new();
        let id = world.add_mob(&format!("minecraft:{name}"), Vec3::new(8.5, 64.0, 10.5));
        let entity = world.context().entities.get_mut(id).unwrap();
        entity.base.physics.in_water = true;
        let found = target_candidates(world.as_dyn(), BlockPos::new(8, 64, 8));
        assert_eq!(!found.is_empty(), hunted, "{name}");
    }
}
