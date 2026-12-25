//! The respawn data codec and the respawn position search (M10 design D32, S9).

#![allow(
    clippy::unwrap_used,
    clippy::float_cmp,
    reason = "exact values in tests"
)]

use plank_data::blocks::{block, default_state};

use plank_types::ChunkPos;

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
    data_in(OVERWORLD, pos, yaw, forced)
}

const NETHER: &str = "minecraft:the_nether";
const END: &str = "minecraft:the_end";

fn data_in(dimension: &str, pos: BlockPos, yaw: f32, forced: bool) -> RespawnData {
    let mut data = RespawnData::default();
    data.set_config_in(
        dimension,
        Some(RespawnConfig {
            pos,
            yaw,
            pitch: 0.0,
            forced,
        }),
    );
    data
}

/// The walk over `world`, whose chunks count as loaded or not as they are.
fn world_spawn_position(
    world: &dyn BlockWorld,
    spawn: BlockPos,
    radius: i32,
    ceiling: Option<i32>,
    start: impl FnOnce(i32) -> i32,
) -> Vec3 {
    SpawnSearch::new(spawn, radius, ceiling, start).position(world)
}

/// The chunk the walk from `first` waits for, if any.
fn world_spawn_unloaded_chunk(
    world: &dyn BlockWorld,
    spawn: BlockPos,
    radius: i32,
    ceiling: Option<i32>,
    first: i32,
) -> Option<ChunkPos> {
    match SpawnSearch::new(spawn, radius, ceiling, |_| first).advance(world) {
        SpawnStep::NeedsChunk(chunk) => Some(chunk),
        SpawnStep::Found(_) => None,
    }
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

/// A bubble column is a liquid block (`Block.isPossibleToRespawnInThis` refuses it), so a
/// forced point inside one or with one above it is obstructed.
#[test]
fn a_forced_point_in_a_bubble_column_is_obstructed() {
    let mut world = floored();
    let bubble = default_state("minecraft:bubble_column").unwrap();
    let forced = data(BlockPos::new(10, -60, 10), 0.0, true);
    // The block at the point.
    world.put(BlockPos::new(10, -60, 10), bubble);
    assert_eq!(respawn_target(&mut world, &forced), RespawnTarget::Missing);
    // The block above it.
    world.put(
        BlockPos::new(10, -60, 10),
        default_state("minecraft:air").unwrap(),
    );
    world.put(BlockPos::new(10, -59, 10), bubble);
    assert_eq!(respawn_target(&mut world, &forced), RespawnTarget::Missing);
    // Water above stays a liquid too; a sign above is free.
    world.put(BlockPos::new(10, -59, 10), sw("oak_sign", &[]));
    assert!(matches!(
        respawn_target(&mut world, &forced),
        RespawnTarget::Block { .. }
    ));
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
    let target = find_respawn(&mut world, &data_in(NETHER, pos, 0.0, false), NETHER);
    assert!(
        matches!(target, RespawnTarget::Block { anchor: true, pos, .. }
        if pos == Vec3::new(3.5, -60.0, 2.5))
    );
    assert_eq!(get_int(world.state(pos), "charges"), Some(1));
    find_respawn(&mut world, &data_in(NETHER, pos, 0.0, true), NETHER);
    assert_eq!(get_int(world.state(pos), "charges"), Some(1));
    // An empty anchor set by use is missing.
    world.put(pos, sw("respawn_anchor", &[("charges", "0")]));
    assert_eq!(
        find_respawn(&mut world, &data_in(NETHER, pos, 0.0, false), NETHER),
        RespawnTarget::Missing
    );
}

#[test]
fn respawn_world_spawn_radius() {
    let world = floored();
    // Radius 0: the spawn column's surface.
    let spawn = BlockPos::new(0, -50, 0);
    assert_eq!(
        world_spawn_position(&world, spawn, 0, None, |_| 0),
        Vec3::new(0.5, -60.0, 0.5)
    );
    // Radius 10: 441 columns, a stride of 17 from the random start.
    let mut counted = 0;
    let pos = world_spawn_position(&world, spawn, 10, None, |count| {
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
    let pos = world_spawn_position(&world, spawn, 10, None, |_| 5);
    assert_eq!(pos, Vec3::new(-8.5, -60.0, -8.5));
    // No surface at all: `fixupSpawnHeight` at the spawn (down to the world floor here).
    let empty = MemoryWorld::new();
    assert_eq!(
        world_spawn_position(&empty, spawn, 2, None, |_| 0),
        Vec3::new(0.5, -63.0, 0.5)
    );
}

/// Paper's stride (MC-302446): the first number from 17 coprime to the whole candidate
/// area, so a 51×51 square (area divisible by 17) is sampled whole instead of one
/// seventeenth of its columns.
#[test]
fn the_spawn_stride_is_coprime_to_the_area() {
    assert_eq!(coprime(441), 17);
    assert_eq!(coprime(2601), 19);
    assert_eq!(coprime(16), 15);
    assert_eq!(coprime(9), 8);
}

/// A walk that uses up its attempts ends with the height fix-up at the spawn, which reads the
/// spawn column: its chunk is waited for too.
#[test]
fn an_exhausted_walk_reads_the_spawn_chunk() {
    let mut world = MemoryWorld::new();
    let spawn = BlockPos::new(0, -50, 0);
    // Radius 100 from start 0: 1024 attempts stay more than 10 blocks north of the spawn.
    assert_eq!(
        world_spawn_unloaded_chunk(&world, spawn, 100, None, 0),
        None
    );
    world.unload(spawn.chunk());
    assert_eq!(
        world_spawn_unloaded_chunk(&world, spawn, 100, None, 0),
        Some(spawn.chunk())
    );
}

/// `fixupSpawnHeight`: out of the solid block the spawn sits in, down to the floor, and
/// liquid counts as collision on the way down.
#[test]
fn fixup_moves_out_of_blocks_and_liquid_to_the_floor() {
    let world = floored();
    // Inside the floor stone: up out of it.
    assert_eq!(
        fixup_spawn_height(&world, BlockPos::new(0, -61, 0)),
        Vec3::new(0.5, -60.0, 0.5)
    );
    // In the air above it: down to the floor's top.
    assert_eq!(
        fixup_spawn_height(&world, BlockPos::new(0, -50, 0)),
        Vec3::new(0.5, -60.0, 0.5)
    );
    // Water over the floor: the feet stop above the liquid.
    let mut world = floored();
    world.put(
        BlockPos::new(0, -60, 0),
        default_state("minecraft:water").unwrap(),
    );
    assert_eq!(
        fixup_spawn_height(&world, BlockPos::new(0, -50, 0)),
        Vec3::new(0.5, -59.0, 0.5)
    );
}

/// `findSpawn`'s border clamp: the floored distance caps the radius, at most 1 forces 1.
#[test]
fn the_border_clamps_the_spawn_radius() {
    assert_eq!(spawn_radius_for_border(10, 100.0), 10);
    assert_eq!(spawn_radius_for_border(10, 3.9), 3);
    assert_eq!(spawn_radius_for_border(10, 1.5), 1);
    assert_eq!(spawn_radius_for_border(10, 0.5), 1);
    assert_eq!(spawn_radius_for_border(10, -5.0), 1);
    assert_eq!(spawn_radius_for_border(0, 100.0), 0);
    assert_eq!(spawn_radius_for_border(0, 0.5), 1);
}

/// M12: each dimension type's spawn-block attributes, from the registry data.
#[test]
fn dimension_rules_come_from_the_data() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let overworld = bed_rule(OVERWORLD, false);
    assert_eq!(overworld, BedRule::CAN_SLEEP_WHEN_DARK);
    for dimension in [NETHER, END] {
        let rule = bed_rule(dimension, false);
        assert!(rule.destroy_on_use);
        assert_eq!(rule.can_set_spawn, BedCondition::Never);
        assert_eq!(rule.error_message, None);
    }
    let straw = bed_rule(OVERWORLD, true);
    assert_eq!(straw.can_set_spawn, BedCondition::Never);
    assert!(straw.destroy_on_leave && !straw.destroy_on_use);
    assert!(bed_rule(NETHER, true).destroy_on_use);
    assert!(respawn_anchor_works(NETHER));
    assert!(!respawn_anchor_works(OVERWORLD) && !respawn_anchor_works(END));
    // An unknown dimension type has the attributes' defaults.
    assert_eq!(bed_rule("plank:void", false), BedRule::CAN_SLEEP_WHEN_DARK);
    assert_eq!(bed_rule("plank:void", true), BedRule::DESTROY_ON_LEAVE);
    assert!(!respawn_anchor_works("plank:void"));
}

/// M12: the configuration and the death location keep their dimension; the same block in
/// another dimension is another position.
#[test]
fn respawn_data_keeps_its_dimensions() {
    let mut data = data_in(NETHER, BlockPos::new(1, 70, 2), 0.0, false);
    data.set_last_death_in(END, BlockPos::new(3, 50, 4));
    let mut nbt = Compound::new();
    data.write_nbt(&mut nbt);
    assert_eq!(
        nbt.compound("respawn").unwrap().string("dimension"),
        Some(NETHER)
    );
    assert_eq!(
        nbt.compound("LastDeathLocation")
            .unwrap()
            .string("dimension"),
        Some(END)
    );
    let back = RespawnData::from_nbt(&nbt);
    assert_eq!(back, data);
    assert_eq!(back.config_dimension(), NETHER);
    assert!(back.overworld_config().is_none());
    assert!(back.is_config_at(NETHER, BlockPos::new(1, 70, 2)));
    assert!(!back.is_config_at(OVERWORLD, BlockPos::new(1, 70, 2)));
    let config = back.config;
    let mut moved = back.clone();
    assert!(moved.set_config_in(OVERWORLD, config), "another dimension");
    assert!(!moved.set_config_in(OVERWORLD, config), "the same position");
    assert_eq!(moved.config_dimension(), OVERWORLD);
    assert!(moved.set_config_in(NETHER, None));
    assert_eq!(moved.config_dimension(), OVERWORLD);
}

/// M12: a bed in the nether is no respawn block (its rule never sets the spawn): a set
/// point is missing, a forced one falls back to the forced check; a configuration in another
/// dimension is no configuration here.
#[test]
fn nether_beds_are_no_respawn_block() {
    let mut world = floored();
    let head = BlockPos::new(0, -60, 1);
    world.put(
        BlockPos::new(0, -60, 0),
        sw("red_bed", &[("facing", "south"), ("part", "foot")]),
    );
    world.put(
        head,
        sw("red_bed", &[("facing", "south"), ("part", "head")]),
    );
    assert!(matches!(
        find_respawn(&mut world, &data(head, 0.0, false), OVERWORLD),
        RespawnTarget::Block { anchor: false, .. }
    ));
    assert_eq!(
        find_respawn(&mut world, &data_in(NETHER, head, 0.0, false), NETHER),
        RespawnTarget::Missing
    );
    // A forced point falls back to the forced check, and a bed (legacy solid) is no place
    // to respawn inside.
    assert_eq!(
        find_respawn(&mut world, &data_in(NETHER, head, 0.0, true), NETHER),
        RespawnTarget::Missing
    );
    assert_eq!(
        find_respawn(&mut world, &data(head, 0.0, false), NETHER),
        RespawnTarget::WorldSpawn
    );
}

#[test]
fn dimension_rules_follow_both_version_data_sets() {
    use plank_data::{GameVersion, game_data};
    plank_mojang::testing::install_registries().expect("official server jar");

    let rules = [GameVersion::V26_3, GameVersion::V26_4].map(|version| {
        game_data::with_version(version, || {
            [OVERWORLD, NETHER, END, "plank:void"].map(|dimension| {
                (
                    bed_rule(dimension, false),
                    bed_rule(dimension, true),
                    respawn_anchor_works(dimension),
                )
            })
        })
    });
    assert_eq!(rules[0], rules[1]);
    assert_eq!(rules[0][0].0, BedRule::CAN_SLEEP_WHEN_DARK);
    assert!(rules[0][1].2);
}

fn put(world: &mut MemoryWorld, y: i32, name: &str) {
    world.put(BlockPos::new(0, y, 0), default_state(name).unwrap());
}

/// In a level with a ceiling the column is scanned from the generator's spawn height down,
/// never from the roof.
#[test]
fn a_ceiling_column_is_scanned_from_the_spawn_height() {
    let mut world = floored();
    put(&mut world, 127, "minecraft:bedrock");
    assert_eq!(
        spawn_candidate(&world, 0, 0, None),
        Some(Vec3::new(0.5, 128.0, 0.5))
    );
    assert_eq!(
        spawn_candidate(&world, 0, 0, Some(64)),
        Some(Vec3::new(0.5, -60.0, 0.5))
    );
}

/// Liquid covering a column rejects it; a column without a motion-blocking block too.
#[test]
fn covered_and_empty_columns_give_no_candidate() {
    let mut world = floored();
    put(&mut world, -60, "minecraft:water");
    assert_eq!(spawn_candidate(&world, 0, 0, None), None);
    assert_eq!(spawn_candidate(&MemoryWorld::new(), 0, 0, None), None);
}

/// The fit: a water block in the box refuses the place, a water plant does not (only liquid
/// blocks are whole cubes to the official test).
#[test]
fn only_liquid_blocks_count_as_liquid() {
    let start = BlockPos::new(0, -60, 0);
    let mut world = floored();
    put(&mut world, -59, "minecraft:kelp_plant");
    assert_eq!(
        fixup_spawn_height(&world, start),
        Vec3::new(0.5, -60.0, 0.5)
    );
    let mut world = floored();
    put(&mut world, -59, "minecraft:lava");
    assert_eq!(
        fixup_spawn_height(&world, start),
        Vec3::new(0.5, -58.0, 0.5)
    );
}

/// The world border takes no part in the fit, as the official call names no entity.
#[test]
fn the_border_does_not_refuse_a_place() {
    let mut world = floored();
    let mut border = crate::world::border::WorldBorder::new();
    border.set_center(1000.0, 1000.0);
    border.set_size(2.0);
    world.set_border(border);
    assert_eq!(
        fixup_spawn_height(&world, BlockPos::new(0, -60, 0)),
        Vec3::new(0.5, -60.0, 0.5)
    );
}

/// A live shulker (like a boat) refuses a place.
#[test]
fn a_collidable_entity_refuses_a_place() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let mut world = floored();
    world.add_mob("minecraft:shulker", Vec3::new(0.5, -60.0, 0.5));
    assert_eq!(spawn_candidate(&world, 0, 0, None), None);
}

/// Solid from the start to above the build height: the way up of the height fix-up ends at
/// the highest block layer.
#[test]
fn the_way_up_ends_at_the_highest_block_layer() {
    let mut world = floored();
    let top = world.min_y() + world.height() - 1;
    for y in -60..=top + 1 {
        put(&mut world, y, "minecraft:stone");
    }
    assert_eq!(
        fixup_spawn_height(&world, BlockPos::new(0, -60, 0)),
        Vec3::new(0.5, f64::from(top), 0.5)
    );
}

/// A top face covered by the collision shape's boxes together is full.
#[test]
fn a_top_face_is_read_from_the_whole_shape() {
    for state in 0..plank_data::blocks::STATE_SLOTS {
        let state = u16::try_from(state).unwrap();
        if let Some(physics) = plank_data::physics::state(state) {
            let one_box = physics
                .collision_shape()
                .iter()
                .any(|b| b[0] <= 0.0 && b[2] <= 0.0 && b[3] >= 1.0 && b[5] >= 1.0 && b[4] >= 1.0);
            assert!(!one_box || full_top(state), "{state}");
        }
    }
}

/// A top face that only several boxes of the shape together cover is full: an upside-down
/// stair carries the feet.
#[test]
fn a_top_face_covered_by_two_boxes_holds_a_player() {
    let stair = sw("oak_stairs", &[("half", "top")]);
    let mut world = floored();
    world.put(BlockPos::new(0, -60, 0), stair);
    assert_eq!(
        spawn_candidate(&world, 0, 0, None),
        Some(Vec3::new(0.5, -59.0, 0.5))
    );
}
