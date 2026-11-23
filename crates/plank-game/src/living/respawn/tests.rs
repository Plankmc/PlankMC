//! The respawn data codec and the respawn position search (M10 design D32, S9).

#![allow(
    clippy::unwrap_used,
    clippy::float_cmp,
    reason = "exact values in tests"
)]

use plank_data::blocks::{block, default_state};

use super::*;
use crate::world::memory::MemoryWorld;

fn sw(name: &str, properties: &[(&str, &str)]) -> u16 {
    block(&format!("minecraft:{name}"))
        .unwrap()
        .state_with(properties)
        .unwrap()
}

fn stone() -> u16 {
    default_state("minecraft:stone").unwrap()
}

/// A stone floor at y = −61 around the origin (x and z −16..16).
fn floored() -> MemoryWorld {
    let mut world = MemoryWorld::new();
    for x in -16..16 {
        for z in -16..16 {
            world.put(BlockPos::new(x, -61, z), stone());
        }
    }
    world
}

fn data(pos: BlockPos, yaw: f32, forced: bool) -> RespawnData {
    let mut data = RespawnData::default();
    data.set_config(Some(RespawnConfig {
        pos,
        yaw,
        pitch: 0.0,
        forced,
    }));
    data
}

#[test]
fn respawn_data_round_trip() {
    let mut data = data(BlockPos::new(10, -60, 10), 90.0, true);
    data.set_last_death(BlockPos::new(1, -60, 2));
    let mut nbt = Compound::new();
    data.write_nbt(&mut nbt);
    let respawn = nbt.compound("respawn").unwrap();
    assert_eq!(respawn.string("dimension"), Some(OVERWORLD));
    assert_eq!(respawn.int_array("pos"), Some(&[10, -60, 10][..]));
    assert_eq!(respawn.float("yaw"), Some(90.0));
    assert_eq!(respawn.boolean("forced"), Some(true));
    let death = nbt.compound("LastDeathLocation").unwrap();
    assert_eq!(death.int_array("pos"), Some(&[1, -60, 2][..]));
    assert_eq!(RespawnData::from_nbt(&nbt), data);
    // `forced` is written only when set; another dimension is kept and not used.
    let mut nether = Compound::new();
    nether.insert(
        "respawn",
        Tag::Compound(
            Compound::new()
                .with("dimension", "minecraft:the_nether")
                .with("pos", Tag::IntArray(vec![1, 2, 3])),
        ),
    );
    let loaded = RespawnData::from_nbt(&nether);
    assert!(loaded.config.is_some());
    assert_eq!(loaded.overworld_config(), None);
    let mut out = Compound::new();
    loaded.write_nbt(&mut out);
    let respawn = out.compound("respawn").unwrap();
    assert_eq!(respawn.string("dimension"), Some("minecraft:the_nether"));
    assert_eq!(respawn.boolean("forced"), None);
    // The same block again does not count as a change (no `set_spawn` message).
    let mut same = data.clone();
    assert!(!same.set_config(data.config));
    assert!(same.set_config(Some(RespawnConfig {
        pos: BlockPos::new(0, 0, 0),
        ..data.config.unwrap()
    })));
}

#[test]
fn forced_spawnpoint_free_check() {
    let mut world = floored();
    // A plain forced point: +(0.5, 0.1, 0.5) and the stored angles (S9).
    let target = respawn_target(&mut world, &data(BlockPos::new(10, -60, 10), 90.0, true));
    assert_eq!(
        target,
        RespawnTarget::Block {
            pos: Vec3::new(10.5, -59.9, 10.5),
            yaw: 90.0,
            pitch: 0.0,
            anchor: false,
        }
    );
    // The block or the one above it must let a player respawn inside.
    world.put(BlockPos::new(10, -59, 10), stone());
    let forced = data(BlockPos::new(10, -60, 10), 90.0, true);
    assert_eq!(respawn_target(&mut world, &forced), RespawnTarget::Missing);
    world.put(BlockPos::new(10, -59, 10), sw("oak_sign", &[]));
    assert!(matches!(
        respawn_target(&mut world, &forced),
        RespawnTarget::Block { .. }
    ));
    // No configuration: the world spawn.
    assert_eq!(
        respawn_target(&mut world, &RespawnData::default()),
        RespawnTarget::WorldSpawn
    );
}

#[test]
fn bed_spawn_stand_up_facing_the_bed() {
    let mut world = floored();
    // S9: a bed with its foot at (6, −60, 6) facing south; the point at the foot.
    world.put(
        BlockPos::new(6, -60, 6),
        sw("red_bed", &[("facing", "south"), ("part", "foot")]),
    );
    world.put(
        BlockPos::new(6, -60, 7),
        sw("red_bed", &[("facing", "south"), ("part", "head")]),
    );
    for forced in [true, false] {
        let target = respawn_target(&mut world, &data(BlockPos::new(6, -60, 6), 0.0, forced));
        assert_eq!(
            target,
            RespawnTarget::Block {
                pos: Vec3::new(5.5, -60.0, 6.5),
                yaw: -90.0,
                pitch: 0.0,
                anchor: false,
            }
        );
    }
    // The bed gone: a forced point falls back to the plain point (no `game_event` 0), a bed
    // set by use is missing.
    world.put(BlockPos::new(6, -60, 6), 0);
    world.put(BlockPos::new(6, -60, 7), 0);
    assert_eq!(
        respawn_target(&mut world, &data(BlockPos::new(6, -60, 6), 0.0, true)),
        RespawnTarget::Block {
            pos: Vec3::new(6.5, -59.9, 6.5),
            yaw: 0.0,
            pitch: 0.0,
            anchor: false,
        }
    );
    assert_eq!(
        respawn_target(&mut world, &data(BlockPos::new(6, -60, 6), 0.0, false)),
        RespawnTarget::Missing
    );
}

#[test]
fn anchor_charge_consumed_deplete_sound() {
    let mut world = floored();
    let pos = BlockPos::new(3, -60, 3);
    world.put(pos, sw("respawn_anchor", &[("charges", "2")]));
    // The overworld: never a respawn block, even forced; no charge used (S9).
    for forced in [true, false] {
        assert_eq!(
            respawn_target(&mut world, &data(pos, 0.0, forced)),
            RespawnTarget::Missing
        );
    }
    assert_eq!(get_int(world.state(pos), "charges"), Some(2));
    // Where anchors work, a set point uses one charge and reports the anchor (the deplete
    // sound); a forced one keeps its charges.
    let target = find_respawn(&mut world, &data(pos, 0.0, false), true);
    assert!(
        matches!(target, RespawnTarget::Block { anchor: true, pos, .. }
        if pos == Vec3::new(3.5, -60.0, 2.5))
    );
    assert_eq!(get_int(world.state(pos), "charges"), Some(1));
    find_respawn(&mut world, &data(pos, 0.0, true), true);
    assert_eq!(get_int(world.state(pos), "charges"), Some(1));
    // An empty anchor set by use is missing.
    world.put(pos, sw("respawn_anchor", &[("charges", "0")]));
    assert_eq!(
        find_respawn(&mut world, &data(pos, 0.0, false), true),
        RespawnTarget::Missing
    );
}

#[test]
fn respawn_world_spawn_radius() {
    let world = floored();
    // Radius 0: the spawn column's surface.
    let spawn = BlockPos::new(0, -50, 0);
    assert_eq!(
        world_spawn_position(&world, spawn, 0, |_| 0),
        Vec3::new(0.5, -60.0, 0.5)
    );
    // Radius 10: 441 columns, a stride of 17 from the random start.
    let mut counted = 0;
    let pos = world_spawn_position(&world, spawn, 10, |count| {
        counted = count;
        5
    });
    assert_eq!(counted, 441);
    assert_eq!(pos, Vec3::new(-4.5, -60.0, -9.5));
    // A column under water is skipped for the next one in the stride (index 22).
    let mut world = floored();
    world.put(
        BlockPos::new(-5, -60, -10),
        default_state("minecraft:water").unwrap(),
    );
    let pos = world_spawn_position(&world, spawn, 10, |_| 5);
    assert_eq!(pos, Vec3::new(-8.5, -60.0, -8.5));
    // No surface at all: the spawn's bottom centre.
    let empty = MemoryWorld::new();
    assert_eq!(
        world_spawn_position(&empty, spawn, 2, |_| 0),
        Vec3::new(0.5, -50.0, 0.5)
    );
}
