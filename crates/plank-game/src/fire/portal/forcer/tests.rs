use std::collections::HashSet;

use plank_types::{BlockPos, ChunkPos, Vec3};

use super::*;
use crate::blocks::families::state;
use crate::world::memory::MemoryWorld;

fn block(name: &str) -> u16 {
    state::default_of(name).unwrap_or(0)
}

fn portal(axis: Axis) -> u16 {
    with(portal_default(), "axis", axis.name())
}

/// A stone floor whose top is at y −61 over the chunks around the origin.
fn floor_world() -> MemoryWorld {
    let mut world = MemoryWorld::new();
    let stone = block("minecraft:stone");
    for x in -40..40 {
        for z in -40..40 {
            for y in -64..=-61 {
                world.write_state(BlockPos::new(x, y, z), stone);
            }
        }
    }
    world
}

/// Every chunk around the origin, loaded.
fn all_loaded() -> HashSet<ChunkPos> {
    (-3..=3)
        .flat_map(|x| (-3..=3).map(move |z| ChunkPos::new(x, z)))
        .collect()
}

#[test]
fn spiral_order() {
    let spiral = spiral_around(BlockPos::new(0, 5, 0), 1, (1, 0), (0, 1));
    let expected: Vec<BlockPos> = [
        (0, 0),
        (1, 0),
        (1, 1),
        (0, 1),
        (-1, 1),
        (-1, 0),
        (-1, -1),
        (0, -1),
        (1, -1),
    ]
    .iter()
    .map(|&(x, z)| BlockPos::new(x, 5, z))
    .collect();
    assert_eq!(spiral, expected);
    let big = spiral_around(BlockPos::new(0, 0, 0), 16, (1, 0), (0, 1));
    assert_eq!(big.len(), 33 * 33);
    let unique: std::collections::HashSet<_> = big.iter().copied().collect();
    assert_eq!(unique.len(), big.len());
    assert!(big.iter().all(|p| p.x.abs() <= 16 && p.z.abs() <= 16));
}

#[test]
fn rectangles() {
    assert_eq!(max_rectangle_location(&[2, 1, 2]), ((0, 2), 1));
    assert_eq!(max_rectangle_location(&[1, 3, 3, 1]), ((1, 2), 3));
    let mut world = MemoryWorld::new();
    let state = portal(Axis::X);
    for x in 0..2 {
        for y in 64..67 {
            world.write_state(BlockPos::new(x, y, 0), state);
        }
    }
    let (rectangle, axis) = portal_rectangle(&world, BlockPos::new(1, 65, 0));
    assert_eq!(axis, Axis::X);
    assert_eq!(
        rectangle,
        FoundRectangle {
            min_corner: BlockPos::new(0, 64, 0),
            axis1_size: 2,
            axis2_size: 3,
        }
    );
}

/// On flat ground the portal stands on the floor at the scaled position, along the source
/// portal's axis, in an obsidian frame.
#[test]
fn create_portal_on_the_floor() {
    let mut world = floor_world();
    let origin = BlockPos::new(3, -60, 4);
    let rectangle = create_portal(
        &mut world,
        origin,
        Axis::Z,
        CREATE_RADIUS,
        384,
        &mut all_loaded(),
    )
    .unwrap();
    assert_eq!(rectangle.min_corner, origin);
    let obsidian = block("minecraft:obsidian");
    for width in -1..3 {
        for height in -1..4 {
            let pos = BlockPos::new(origin.x, origin.y + height, origin.z + width);
            let frame = width == -1 || width == 2 || height == -1 || height == 3;
            let expected = if frame { obsidian } else { portal(Axis::Z) };
            assert_eq!(world.state(pos), expected, "{pos:?}");
        }
    }
}

/// M12 Q3: in a level that has none of these chunks loaded (Paper's nether before anyone
/// arrives), the origin column reads the level's bottom as its height and only loads its
/// chunk; the next column of the spiral, east, then gets the portal.
#[test]
fn create_portal_where_chunks_were_not_loaded() {
    let mut world = floor_world();
    let origin = BlockPos::new(0, 40, 0);
    let mut loaded = HashSet::new();
    let rectangle =
        create_portal(&mut world, origin, Axis::X, CREATE_RADIUS, 384, &mut loaded).unwrap();
    assert_eq!(rectangle.min_corner, BlockPos::new(1, -60, 0));
    assert!(loaded.contains(&ChunkPos::new(0, 0)));
}

/// With nowhere to stand the frame floats at the scaled height on a 2 by 3 obsidian floor,
/// one block behind the scaled position.
#[test]
fn create_portal_in_the_air() {
    let mut world = MemoryWorld::new();
    let origin = BlockPos::new(8, 100, 8);
    let rectangle = create_portal(
        &mut world,
        origin,
        Axis::X,
        CREATE_RADIUS,
        384,
        &mut all_loaded(),
    )
    .unwrap();
    let corner = BlockPos::new(7, 100, 8);
    assert_eq!(rectangle.min_corner, corner);
    let obsidian = block("minecraft:obsidian");
    for side in -1..2 {
        for width in 0..2 {
            assert_eq!(
                world.state(BlockPos::new(corner.x + width, 99, corner.z + side)),
                obsidian
            );
        }
    }
    assert_eq!(world.state(BlockPos::new(7, 100, 9)), 0);
    assert_eq!(world.state(corner), portal(Axis::X));
    assert_eq!(world.state(BlockPos::new(6, 100, 8)), obsidian);
    assert_eq!(world.state(BlockPos::new(9, 103, 8)), obsidian);
}

#[test]
fn closest_portal_then_lowest() {
    let approximate = BlockPos::new(0, 64, 0);
    let candidates = [
        BlockPos::new(3, 64, 0),
        BlockPos::new(0, 61, 0),
        BlockPos::new(0, 67, 0),
        BlockPos::new(200, 64, 0),
    ];
    assert_eq!(
        find_closest_portal(
            &crate::world::WorldBorder::new(),
            candidates,
            approximate,
            128,
            None
        ),
        Some(BlockPos::new(0, 61, 0))
    );
    assert_eq!(
        find_closest_portal(
            &crate::world::WorldBorder::new(),
            [BlockPos::new(20, 64, 0)],
            approximate,
            16,
            None
        ),
        None
    );
}

/// Paper's ceiling filter on the search (`PortalForcer.findClosestPortalPosition`): in
/// the nether with `nether-ceiling-void-damage-height` set, a portal at or above the
/// height is never an exit, however close.
#[test]
fn closest_portal_skips_the_ceiling() {
    let approximate = BlockPos::new(0, 130, 0);
    let candidates = [BlockPos::new(0, 130, 0), BlockPos::new(0, 64, 0)];
    assert_eq!(
        find_closest_portal(
            &crate::world::WorldBorder::new(),
            candidates,
            approximate,
            128,
            None
        ),
        Some(BlockPos::new(0, 130, 0))
    );
    assert_eq!(
        find_closest_portal(
            &crate::world::WorldBorder::new(),
            candidates,
            approximate,
            128,
            Some(128)
        ),
        Some(BlockPos::new(0, 64, 0))
    );
}

/// Paper's ceiling cap on creation (`PortalForcer.createPortal`): the placeable height
/// stops one below the ceiling height, so a floor above it cannot host the frame and the
/// fallback stands clamped under the cap.
#[test]
fn create_portal_stays_below_the_ceiling() {
    let mut world = MemoryWorld::new();
    world.context().environment.dimension = "minecraft:the_nether";
    world
        .context()
        .environment
        .nether_ceiling_void_damage_height = Some(100);
    let stone = block("minecraft:stone");
    for x in -10..10 {
        for z in -10..10 {
            for y in 100..=101 {
                world.write_state(BlockPos::new(x, y, z), stone);
            }
        }
    }
    let origin = BlockPos::new(3, 120, 4);
    let rectangle = create_portal(
        &mut world,
        origin,
        Axis::X,
        CREATE_RADIUS,
        384,
        &mut all_loaded(),
    )
    .unwrap();
    assert_eq!(rectangle.min_corner, BlockPos::new(2, 90, 4));
    assert_eq!(
        world.state(BlockPos::new(3, 102, 4)),
        0,
        "nothing built above the cap"
    );
}

/// The entity keeps its place across the portal: halfway along a 2-wide portal it arrives
/// halfway along the other.
#[test]
fn relative_exit() {
    let source = FoundRectangle {
        min_corner: BlockPos::new(0, 64, 0),
        axis1_size: 2,
        axis2_size: 3,
    };
    let offset = relative_position(source, Axis::X, Vec3::new(1.0, 64.0, 0.5), 0.6, 1.8);
    assert_eq!(offset, Vec3::new(0.5, 0.0, 0.0));
    let mut world = MemoryWorld::new();
    for x in 10..12 {
        for y in 70..73 {
            world.write_state(BlockPos::new(x, y, 10), portal(Axis::X));
        }
    }
    let destination = FoundRectangle {
        min_corner: BlockPos::new(10, 70, 10),
        axis1_size: 2,
        axis2_size: 3,
    };
    let exit = exit_position(
        &world,
        destination,
        Axis::X,
        offset,
        (0.6, 1.8),
        &CollisionContext::empty(),
    );
    assert_eq!(exit.yaw, 0.0);
    assert!((exit.pos.x - 11.0).abs() < 1e-9 && (exit.pos.z - 10.5).abs() < 1e-9);
    assert!((exit.pos.y - 70.0).abs() < 1e-9);
    let turned = exit_position(
        &world,
        destination,
        Axis::Z,
        offset,
        (0.6, 1.8),
        &CollisionContext::empty(),
    );
    assert_eq!(turned.yaw, 90.0);
}

/// The relative position: half the entity width is the start offset along the axis, the
/// free span divides and clamps to 0..1, a span with no free width sits halfway and one
/// with no free height at the bottom, and the forward part is measured from the middle
/// of the corner cell on the other horizontal axis.
#[test]
fn relative_position_clamps_and_falls_back() {
    let portal = FoundRectangle {
        min_corner: BlockPos::new(10, 64, 20),
        axis1_size: 4,
        axis2_size: 4,
    };
    let inside = relative_position(portal, Axis::X, Vec3::new(12.0, 65.0, 21.5), 1.0, 2.0);
    assert_eq!(inside, Vec3::new(0.5, 0.5, 1.0));
    let clamped = relative_position(portal, Axis::X, Vec3::new(20.0, 60.0, 20.5), 1.0, 2.0);
    assert_eq!(clamped, Vec3::new(1.0, 0.0, 0.0));
    let no_free = relative_position(portal, Axis::X, Vec3::new(12.0, 65.0, 20.5), 4.0, 4.0);
    assert_eq!(no_free, Vec3::new(0.5, 0.0, 0.0));
    let along_z = relative_position(portal, Axis::Z, Vec3::new(11.5, 65.0, 22.0), 1.0, 2.0);
    assert_eq!(along_z, Vec3::new(0.5, 0.5, 1.0));
}

/// The frame test scans width by height up to the first failure, recording each visited
/// cell's chunk: below the frame the block must be solid, at and above it replaceable.
#[test]
fn frame_hosting_scans_to_the_first_failure() {
    let origin = BlockPos::new(0, 64, 0);
    let mut world = MemoryWorld::new();
    let mut loaded = HashSet::new();
    assert!(!can_host_frame(
        &world,
        origin,
        ((1, 0), (0, 1)),
        0,
        &mut loaded
    ));
    assert_eq!(loaded, HashSet::from([ChunkPos::new(-1, 0)]));

    let stone = block("minecraft:stone");
    for width in -1..3 {
        world.write_state(BlockPos::new(width, 63, 0), stone);
    }
    let mut loaded = HashSet::new();
    assert!(can_host_frame(
        &world,
        origin,
        ((1, 0), (0, 1)),
        0,
        &mut loaded
    ));
    assert_eq!(
        loaded,
        HashSet::from([ChunkPos::new(-1, 0), ChunkPos::new(0, 0)])
    );
}

#[test]
fn absolute_placement_turns_the_motion() {
    let source = Placement {
        pos: Vec3::new(1.0, 2.0, 3.0),
        motion: Vec3::new(1.0, 0.0, 0.0),
        yaw: 0.0,
        pitch: 10.0,
    };
    let change = Placement {
        pos: Vec3::new(5.0, 6.0, 7.0),
        motion: Vec3::ZERO,
        yaw: 90.0,
        pitch: 0.0,
    };
    let result = calculate_absolute(source, change, relative::DELTA | relative::ROTATION);
    assert_eq!(result.pos, Vec3::new(5.0, 6.0, 7.0));
    assert_eq!((result.yaw, result.pitch), (90.0, 10.0));
    assert!(result.motion.x.abs() < 1e-6 && (result.motion.z - 1.0).abs() < 1e-6);
    let absolute = calculate_absolute(source, change, 0);
    assert_eq!(absolute.motion, Vec3::ZERO);
    assert_eq!((absolute.yaw, absolute.pitch), (90.0, 0.0));
}

#[test]
fn open_block_breaking_lets_a_portal_stand_on_bedrock() {
    let mut world = MemoryWorld::new();
    for width in -1..3 {
        world.write_state(BlockPos::new(width, 63, 0), block("minecraft:bedrock"));
    }
    let origin = BlockPos::new(0, 64, 0);
    let frame = ((1, 0), (0, 1));
    assert!(!can_host_frame(
        &world,
        origin,
        frame,
        0,
        &mut HashSet::new()
    ));
    let settings = &mut world.context().environment.unsupported;
    settings.allow_permanent_block_break_exploits = true;
    assert!(can_host_frame(
        &world,
        origin,
        frame,
        0,
        &mut HashSet::new()
    ));
}
