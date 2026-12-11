//! `ServerLevel.tickThunder` (M11c1 LT, design 4.6): once per spawning chunk, right after its
//! inhabited time (Paper's `tickSpawningChunk` order), a raining and thundering level rolls one
//! strike in the chunk with Paper's chance ([`super::paper_defaults::THUNDER_CHANCE`]).
//!
//! A level that is not raining and thundering draws nothing. Otherwise `L.nextInt(chance)`;
//! on 0, a random column of the chunk from the level's position generator (as random ticks
//! use it), then the target ([`find_target`]):
//! 1. the closest lightning rod within 128 blocks of the column's `MOTION_BLOCKING` surface
//!    whose top is the world surface (`WORLD_SURFACE` height − 1), from the level's
//!    point-of-interest search (decision L6); the block above it;
//! 2. otherwise a random living entity (`L.nextInt(size)`, in query order) in the column box
//!    (the surface block up to the top of the world, inflated by 3) that is alive, sees the
//!    sky and is not a spectator (Paper); its block;
//! 3. otherwise the surface (raised by 2 when it is below the bottom of the world).
//!
//! When it rains at the target, the skeleton horse trap is rolled: `spawn_mobs` and
//! `L.nextDouble() < effective local difficulty ×`
//! [`super::paper_defaults::SKELETON_HORSE_THUNDER_SPAWN_CHANCE`] and no lightning rod below.
//! A trap makes the bolt visual only and its strike spawns the trapped skeleton horse
//! (decision L7, closed by M11d HC). The bolt strikes at the block's bottom centre through
//! [`crate::entity::lightning::strike`] (cause `WEATHER`).

use plank_types::{BlockPos, ChunkPos, Vec3};
use plank_world::HeightmapKind;

use super::difficulty::DifficultyInstance;
use super::paper_defaults::{SKELETON_HORSE_THUNDER_SPAWN_CHANCE, THUNDER_CHANCE};
use super::weather::{is_raining_at, motion_blocking_height};
use super::{BlockWorld, Direction, relative};
use crate::blocks::lightning_rod::{self, RANGE};
use crate::entity::index::IndexEntry;
use crate::hooks::LightningCause;
use crate::loot::random::RandomSource;

/// What one strike of [`tick_chunk`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Strike {
    /// The struck block (the bolt stands at its bottom centre).
    pub pos: BlockPos,
    /// The skeleton horse trap was rolled (the bolt is visual only and the trapped horse was
    /// spawned).
    pub trap: bool,
    /// The bolt's entity id, `None` when the `weather.lightning_strike` hook cancelled it.
    pub bolt: Option<i32>,
}

/// `tickThunder(chunk)` of the spawning chunk `chunk`; the strike, if one happened.
pub fn tick_chunk(world: &mut dyn BlockWorld, chunk: ChunkPos) -> Option<Strike> {
    let environment = &world.context_ref().environment;
    if !environment.raining || !environment.thundering || THUNDER_CHANCE <= 0 {
        return None;
    }
    if world.context().random.next_int_bounded(THUNDER_CHANCE) != 0 {
        return None;
    }
    let column = world
        .context()
        .position_lcg
        .block_random_pos(chunk.x << 4, 0, chunk.z << 4, 15);
    let pos = find_target(world, column);
    if !is_raining_at(world.as_dyn(), pos) {
        return None;
    }
    let difficulty = DifficultyInstance::at(world.as_dyn(), pos);
    let trap = world.context_ref().rules.spawn_mobs
        && world.context().random.next_double()
            < f64::from(difficulty.effective_difficulty()) * SKELETON_HORSE_THUNDER_SPAWN_CHANCE
        && !lightning_rod::is_rod(world.state(relative(pos, Direction::Down)));
    let at = Vec3::new(
        f64::from(pos.x) + 0.5,
        f64::from(pos.y),
        f64::from(pos.z) + 0.5,
    );
    let bolt = crate::entity::lightning::strike(world, at, trap, None, LightningCause::Weather);
    Some(Strike { pos, trap, bolt })
}

/// `getHeight(WORLD_SURFACE, x, z)`: the Y above the column's highest non-air block.
fn world_surface(world: &dyn BlockWorld, x: i32, z: i32) -> i32 {
    let Some(chunk) = world.chunk_at(ChunkPos::new(x >> 4, z >> 4)) else {
        return world.min_y();
    };
    #[allow(clippy::cast_sign_loss, reason = "masked to 0..256")]
    let index = ((x & 15) | ((z & 15) << 4)) as usize;
    let stored = match chunk.heightmaps().get(HeightmapKind::WorldSurface) {
        Some(map) if !chunk.heightmaps_stale() => map.get(index),
        _ => chunk
            .primed_heightmap(HeightmapKind::WorldSurface)
            .get(index),
    };
    chunk.min_y() + i32::try_from(stored).unwrap_or(0)
}

/// `findLightningRod(center)`: the closest rod within [`RANGE`] (squared block distance, the
/// first of the search order on a tie) whose top is the world surface; the block above it.
fn find_rod(world: &dyn BlockWorld, center: BlockPos) -> Option<BlockPos> {
    let max = i64::from(RANGE) * i64::from(RANGE);
    let mut best: Option<(i64, BlockPos)> = None;
    for rod in world.lightning_rods_in_square(center, RANGE) {
        let (dx, dy, dz) = (
            i64::from(rod.x - center.x),
            i64::from(rod.y - center.y),
            i64::from(rod.z - center.z),
        );
        let distance = dx * dx + dy * dy + dz * dz;
        if distance > max
            || rod.y != world_surface(world, rod.x, rod.z) - 1
            || best.is_some_and(|(closest, _)| closest <= distance)
        {
            continue;
        }
        best = Some((distance, rod));
    }
    best.map(|(_, rod)| relative(rod, Direction::Up))
}

/// `findLightningTargetAround(pos)` (see the module documentation).
pub fn find_target(world: &mut dyn BlockWorld, pos: BlockPos) -> BlockPos {
    let mut center = BlockPos::new(
        pos.x,
        motion_blocking_height(world.as_dyn(), pos.x, pos.z),
        pos.z,
    );
    if let Some(rod) = find_rod(world.as_dyn(), center) {
        return rod;
    }
    let max_y = world.min_y() + world.height() - 1;
    let aabb = [
        f64::from(center.x) - 3.0,
        f64::from(center.y) - 3.0,
        f64::from(center.z) - 3.0,
        f64::from(center.x) + 4.0,
        f64::from(max_y) + 5.0,
        f64::from(center.z) + 4.0,
    ];
    let candidates = living_targets(world.as_dyn(), &aabb);
    if !candidates.is_empty() {
        let size = i32::try_from(candidates.len()).unwrap_or(i32::MAX);
        let index = world.context().random.next_int_bounded(size);
        return candidates[usize::try_from(index).unwrap_or(0)];
    }
    if center.y == world.min_y() - 1 {
        center.y += 2;
    }
    center
}

/// The block positions of the living entities in `aabb` that are alive, see the sky and are
/// not spectators, in query order.
fn living_targets(world: &dyn BlockWorld, aabb: &[f64; 6]) -> Vec<BlockPos> {
    let sees_sky = |pos: BlockPos| super::light::sky_light(world, pos) >= super::light::MAX_LIGHT;
    let mut out = Vec::new();
    world
        .context_ref()
        .entities
        .query_each(aabb, |entry, record| {
            let pos = match (entry, record) {
                (IndexEntry::Player(id), _) => {
                    let Some(player) = world.players().iter().find(|p| p.entity_id == id) else {
                        return;
                    };
                    if !player.alive || player.spectator {
                        return;
                    }
                    containing(player.feet)
                }
                (IndexEntry::Entity(_), Some(entity)) => {
                    let living = u16::try_from(entity.base.type_id)
                        .ok()
                        .and_then(plank_data::entities::entity_type)
                        .is_some_and(plank_data::entities::EntityType::is_living);
                    let dying = matches!(&entity.kind,
                    crate::entity::EntityKind::Mob(mob) if mob.living.health <= 0.0);
                    if !living || !entity.base.is_alive() || dying {
                        return;
                    }
                    entity.base.block_pos()
                }
                (IndexEntry::Entity(_), None) => return,
            };
            if sees_sky(pos) {
                out.push(pos);
            }
        });
    out
}

/// `BlockPos.containing`.
#[allow(clippy::cast_possible_truncation, reason = "Mth.floor")]
fn containing(v: Vec3) -> BlockPos {
    BlockPos::new(v.x.floor() as i32, v.y.floor() as i32, v.z.floor() as i32)
}

#[cfg(test)]
mod tests;
