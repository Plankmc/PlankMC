//! End travel (M12, package Q2): the obsidian platform an end portal builds at the end's
//! spawn point, and the exits of end gateways (`TheEndGatewayBlockEntity.getPortalPosition`).
//!
//! **Platform** ([`place_end_platform`], `EndPlatformFeature.createEndPlatform` with drops,
//! as Paper places it): every block of the 5 by 5 floor below the arrival point that is not
//! obsidian, and of the 5 by 5 by 3 space above it that is not air, is first broken with its
//! drops (`destroyBlock`, nothing for air blocks) and then set (flags 3); Paper decides every
//! block before it changes any, in the order dz, dx, dy.
//!
//! **Gateway exits.** A gateway with a stored exit (`exit_portal`, kept only inside the
//! spawnable bounds) sends entities there: exactly with `ExactTeleport`, otherwise one block
//! above the tallest full block within 5 blocks of the exit raised by 2 (bedrock and the
//! column itself skipped; [`find_tallest_block`]). A gateway in the end without one looks for
//! an exit first ([`exit_search_start`] and the application's chunk walk): from the gateway's
//! direction scaled to 1024 blocks, step back 16 blocks at a time (at most 16 times) while the
//! chunk there has blocks, then forward (at most 16 times) while it is empty. In that chunk the
//! end stone with two non-full blocks above it closest to the origin, from y 30 up to the top
//! of the highest non-empty section, wins ([`find_valid_spawn_in_chunk`]); without one an end
//! island grows at y 75 ([`place_end_island`], seeded with the position). The tallest full
//! block within 16 of that spot (bedrock allowed), raised by 10, gets a new gateway leading
//! back ([`spawn_gateway`]), and becomes the first gateway's exit ([`set_exit`]).

use plank_nbt::Tag;
use plank_types::{BlockPos, ChunkPos, Vec3};

use crate::blocks::families::state::{default_of, same_block};
use crate::blocks::support::is_collision_shape_full_block;
use crate::loot::random::{LegacyRandom, RandomSource};
use crate::world::flags::{UPDATE_LIMIT, UpdateFlags};
use crate::world::{BlockWorld, destroy_block};

/// `ServerLevel.END_SPAWN_POINT`.
pub const END_SPAWN_POINT: BlockPos = BlockPos::new(100, 50, 0);

fn block(name: &str) -> u16 {
    default_of(name).unwrap_or(0)
}

/// `EndPlatformFeature.createEndPlatform(level, origin, true)` as Paper places it (see the
/// module documentation). The chunks of the platform must be loaded.
pub fn place_end_platform(world: &mut dyn BlockWorld, origin: BlockPos) {
    let obsidian = block("minecraft:obsidian");
    let air = 0;
    let mut changes = Vec::new();
    for dz in -2..=2 {
        for dx in -2..=2 {
            for dy in -1..3 {
                let pos = BlockPos::new(origin.x + dx, origin.y + dy, origin.z + dz);
                let target = if dy == -1 { obsidian } else { air };
                if !same_block(world.state(pos), target) {
                    changes.push((pos, target));
                }
            }
        }
    }
    for (pos, target) in changes {
        destroy_block(world, pos, true, None, UPDATE_LIMIT);
        world.set_block_default(pos, target, UpdateFlags::ALL);
    }
}

/// The exit stored in the gateway's block entity at `pos` (`exit_portal` inside the
/// spawnable bounds) and its `ExactTeleport` flag.
pub fn stored_exit(world: &dyn BlockWorld, pos: BlockPos) -> (Option<BlockPos>, bool) {
    let Some(entity) = world.block_entity(pos) else {
        return (None, false);
    };
    let exit = match entity.nbt.get("exit_portal") {
        Some(Tag::IntArray(values)) if values.len() == 3 => {
            Some(BlockPos::new(values[0], values[1], values[2]))
        }
        _ => None,
    }
    .filter(|p| {
        // `Level.isInSpawnableBounds`.
        (-30_000_000..30_000_000).contains(&p.x)
            && (-30_000_000..30_000_000).contains(&p.z)
            && (-20_000_000..20_000_000).contains(&p.y)
    });
    let exact = matches!(entity.nbt.get("ExactTeleport"), Some(Tag::Byte(b)) if *b != 0);
    (exit, exact)
}

/// `setExitPosition(exit, exact)` of the gateway at `pos`, then `setChanged`.
pub fn set_exit(world: &mut dyn BlockWorld, pos: BlockPos, exit: BlockPos, exact: bool) {
    if let Some(entity) = world.block_entity_mut(pos) {
        entity
            .nbt
            .insert("exit_portal", vec![exit.x, exit.y, exit.z]);
        if exact {
            entity.nbt.insert("ExactTeleport", true);
        } else {
            entity.nbt.remove("ExactTeleport");
        }
    }
    let state = world.state(pos);
    if !plank_data::blocks::is_air(state) {
        crate::redstone::signal::update_neighbour_for_output_signal(
            world,
            pos,
            crate::world::block_id(state),
        );
    }
}

/// `findExitPosition` (inexact) or the exit itself (exact): where an entity lands, as the
/// bottom centre of the block.
pub fn landing(world: &dyn BlockWorld, exit: BlockPos, exact: bool) -> Vec3 {
    let pos = if exact {
        exit
    } else {
        let tallest =
            find_tallest_block(world, BlockPos::new(exit.x, exit.y + 2, exit.z), 5, false);
        BlockPos::new(tallest.x, tallest.y + 1, tallest.z)
    };
    Vec3::new(
        f64::from(pos.x) + 0.5,
        f64::from(pos.y),
        f64::from(pos.z) + 0.5,
    )
}

/// `findTallestBlock(level, around, dist, allowBedrock)`.
pub fn find_tallest_block(
    world: &dyn BlockWorld,
    around: BlockPos,
    dist: i32,
    allow_bedrock: bool,
) -> BlockPos {
    let bedrock = block("minecraft:bedrock");
    let max_y = world.min_y() + world.height() - 1;
    let mut tallest: Option<BlockPos> = None;
    for xd in -dist..=dist {
        for zd in -dist..=dist {
            if xd == 0 && zd == 0 && !allow_bedrock {
                continue;
            }
            let floor = tallest.map_or(world.min_y(), |t| t.y);
            let mut y = max_y;
            while y > floor {
                let pos = BlockPos::new(around.x + xd, y, around.z + zd);
                let state = world.state(pos);
                if is_collision_shape_full_block(state)
                    && (allow_bedrock || !same_block(state, bedrock))
                {
                    tallest = Some(pos);
                    break;
                }
                y -= 1;
            }
        }
    }
    tallest.unwrap_or(around)
}

/// The direction an exit search walks along and its starting point: the gateway's horizontal
/// direction from the origin, normalised, and that direction scaled to 1024.
pub fn exit_search_start(gateway: BlockPos) -> (Vec3, Vec3) {
    let (x, z) = (f64::from(gateway.x), f64::from(gateway.z));
    let length = (x * x + z * z).sqrt();
    let direction = if length < f64::from(1.0e-5_f32) {
        Vec3::new(0.0, 0.0, 0.0)
    } else {
        Vec3::new(x / length, 0.0, z / length)
    };
    let start = Vec3::new(direction.x * 1024.0, 0.0, direction.z * 1024.0);
    (direction, start)
}

/// The chunk an exit search looks at for the position `pos`.
#[allow(clippy::cast_possible_truncation, reason = "Mth.floor")]
pub fn search_chunk(pos: Vec3) -> ChunkPos {
    ChunkPos::new((pos.x / 16.0).floor() as i32, (pos.z / 16.0).floor() as i32)
}

/// Whether the loaded chunk at `pos` has no block (`getHighestFilledSectionIndex() == -1`).
pub fn is_chunk_empty(world: &dyn BlockWorld, pos: ChunkPos) -> bool {
    world
        .chunk_at(pos)
        .is_none_or(|chunk| chunk.sections().iter().all(|section| section.is_empty()))
}

/// `findValidSpawnInChunk` over the loaded chunk at `pos`.
pub fn find_valid_spawn_in_chunk(world: &dyn BlockWorld, pos: ChunkPos) -> Option<BlockPos> {
    let chunk = world.chunk_at(pos)?;
    let end_stone = block("minecraft:end_stone");
    let highest = chunk
        .sections()
        .iter()
        .rposition(|section| !section.is_empty());
    let top = highest.map_or(world.min_y(), |index| {
        world.min_y() + i32::try_from(index).unwrap_or(0) * 16
    }) + 15;
    let (min_x, min_z) = (pos.x << 4, pos.z << 4);
    let mut closest: Option<(f64, BlockPos)> = None;
    for z in min_z..min_z + 16 {
        for y in 30..=top {
            for x in min_x..min_x + 16 {
                let at = BlockPos::new(x, y, z);
                let state = world.state(at);
                if !same_block(state, end_stone)
                    || is_collision_shape_full_block(world.state(BlockPos::new(x, y + 1, z)))
                    || is_collision_shape_full_block(world.state(BlockPos::new(x, y + 2, z)))
                {
                    continue;
                }
                let d = |v: i32| (f64::from(v) + 0.5).powi(2);
                let distance = d(x) + d(y) + d(z);
                if closest.is_none_or(|(best, _)| distance < best) {
                    closest = Some((distance, at));
                }
            }
        }
    }
    closest.map(|(_, at)| at)
}

/// `EndIslandFeature.place` with `RandomSource.create(origin.asLong())`: discs of end stone
/// shrinking downwards from `origin` (flags 3).
#[allow(
    clippy::cast_possible_truncation,
    reason = "Mth.floor and Mth.ceil of small sizes"
)]
pub fn place_end_island(world: &mut dyn BlockWorld, origin: BlockPos) {
    let end_stone = block("minecraft:end_stone");
    // The island's own random is seeded from the packed origin before the first draw.
    let mut random = LegacyRandom::new(origin.pack());
    #[allow(clippy::cast_precision_loss, reason = "small integers")]
    let mut disc_size = random.next_int_bounded(3) as f32 + 4.0;
    let mut depth = 0;
    while disc_size > 0.5 {
        fill_island_disc(world, origin, depth, disc_size, end_stone);
        // Placement order matters: the shrink draw follows each finished disc.
        #[allow(clippy::cast_precision_loss, reason = "small integers")]
        let shrink = random.next_int_bounded(2) as f32 + 0.5;
        disc_size -= shrink;
        depth -= 1;
    }
}

/// One end stone disc of the island: the floored and ceiled bounds of the current
/// size, filled x-outer, z-inner, wherever the squared distance fits the size.
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    reason = "Mth.floor and Mth.ceil of small sizes"
)]
fn fill_island_disc(
    world: &mut dyn BlockWorld,
    origin: BlockPos,
    depth: i32,
    disc_size: f32,
    end_stone: u16,
) {
    let (low, high) = ((-disc_size).floor() as i32, disc_size.ceil() as i32);
    for x in low..=high {
        for z in low..=high {
            let dist_sqr = (x * x + z * z) as f32;
            if dist_sqr <= (disc_size + 1.0) * (disc_size + 1.0) {
                let pos = BlockPos::new(origin.x + x, origin.y + depth, origin.z + z);
                world.set_block_default(pos, end_stone, UpdateFlags::ALL);
            }
        }
    }
}

/// `EndGatewayFeature.place` with a known inexact exit `exit`: the gateway at `origin` in its
/// bedrock frame (flags 3), its block entity leading to `exit`.
pub fn spawn_gateway(world: &mut dyn BlockWorld, origin: BlockPos, exit: BlockPos) {
    let gateway = block("minecraft:end_gateway");
    let bedrock = block("minecraft:bedrock");
    for z in origin.z - 1..=origin.z + 1 {
        for y in origin.y - 2..=origin.y + 2 {
            for x in origin.x - 1..=origin.x + 1 {
                let pos = BlockPos::new(x, y, z);
                let (same_x, same_y, same_z) = (x == origin.x, y == origin.y, z == origin.z);
                let cap = (y - origin.y).abs() == 2;
                let state = if same_x && same_y && same_z {
                    gateway
                } else if same_y {
                    0
                } else if (cap && same_x && same_z) || ((same_x || same_z) && !cap) {
                    bedrock
                } else {
                    0
                };
                world.set_block_default(pos, state, UpdateFlags::ALL);
                if state == gateway {
                    set_exit(world, pos, exit, false);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::memory::MemoryWorld;

    /// The platform replaces what is not obsidian below and not air above, dropping it.
    #[test]
    fn end_platform_breaks_and_places() {
        let mut world = MemoryWorld::new();
        let stone = block("minecraft:stone");
        let origin = BlockPos::new(4, -50, 4);
        world.set_block_default(BlockPos::new(4, -49, 4), stone, UpdateFlags::ALL);
        place_end_platform(&mut world, origin);
        let obsidian = block("minecraft:obsidian");
        for dz in -2..=2 {
            for dx in -2..=2 {
                assert_eq!(world.state(BlockPos::new(4 + dx, -51, 4 + dz)), obsidian);
                for dy in 0..3 {
                    assert_eq!(world.state(BlockPos::new(4 + dx, -50 + dy, 4 + dz)), 0);
                }
            }
        }
        let drops = world
            .context()
            .events
            .drain()
            .filter(|event| {
                matches!(event, crate::world::events::WorldEvent::DropResources { pos, .. }
                    if *pos == BlockPos::new(4, -49, 4))
            })
            .count();
        assert_eq!(drops, 1);
    }

    #[test]
    fn exit_search_direction() {
        let (direction, start) = exit_search_start(BlockPos::new(96, 75, 0));
        assert_eq!(direction, Vec3::new(1.0, 0.0, 0.0));
        assert_eq!(start, Vec3::new(1024.0, 0.0, 0.0));
        assert_eq!(
            search_chunk(Vec3::new(-0.5, 0.0, 17.0)),
            ChunkPos::new(-1, 1)
        );
    }

    /// The island is a stack of shrinking discs: the top one is a disc of radius 4 to 6.
    #[test]
    fn end_island_discs() {
        let mut world = MemoryWorld::new();
        let origin = BlockPos::new(8, -40, 8);
        place_end_island(&mut world, origin);
        let end_stone = block("minecraft:end_stone");
        assert_eq!(world.state(origin), end_stone);
        assert_eq!(world.state(BlockPos::new(8, -39, 8)), 0);
        assert_eq!(world.state(BlockPos::new(12, -40, 8)), end_stone);
    }

    /// The seeded draws fix every layer: sizes 5, 4.5, 3, 2.5 and 1 going down, each
    /// disc cut by the squared distance against (size + 1) squared within its bounds.
    #[test]
    fn end_island_layer_sizes_follow_the_seed() {
        let mut world = MemoryWorld::new();
        let origin = BlockPos::new(8, -40, 8);
        place_end_island(&mut world, origin);
        let end_stone = block("minecraft:end_stone");
        let at = |dx: i32, dy: i32, dz: i32| world.state(BlockPos::new(8 + dx, -40 + dy, 8 + dz));
        // Top disc (size 5, limit 36): (5, 3) is in, (5, 4) is out.
        assert_eq!(at(5, 0, 3), end_stone);
        assert_eq!(at(5, 0, 4), 0);
        // Next disc (size 4.5, limit 30.25): (5, 2) is in, (5, 3) is out.
        assert_eq!(at(5, -1, 2), end_stone);
        assert_eq!(at(5, -1, 3), 0);
        // Then size 3 (limit 16) and size 2.5 (limit 12.25) discs.
        assert_eq!(at(3, -2, 2), end_stone);
        assert_eq!(at(3, -2, 3), 0);
        assert_eq!(at(3, -3, 1), end_stone);
        assert_eq!(at(3, -3, 2), 0);
        // The last disc (size 1) still fills its corners, and nothing lands below it.
        assert_eq!(at(-1, -4, -1), end_stone);
        assert_eq!(at(-2, -4, 0), 0);
        assert_eq!(at(0, -5, 0), 0);
    }
}
