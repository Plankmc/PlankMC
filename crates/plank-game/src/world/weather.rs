//! Weather at a position (M9b design D8; GR §1.6, TK §1.7): `Level.precipitationAt` and the
//! biome's freezing and snowing tests (`Biome.shouldFreeze`, `Biome.shouldSnow`), over the
//! biome lookup of [`crate::environment::biome_zoom`] and the climate of
//! [`crate::environment::climate`] (W0 stubs: every biome is plains until package TS).
//!
//! * [`precipitation_at`]: none unless it rains ([`super::Environment::raining`]), unless the
//!   sky light at the position is 15 and unless the column's `MOTION_BLOCKING` height is not
//!   above it; otherwise the biome's precipitation at the position;
//! * [`should_freeze`]: too warm to rain → no; otherwise inside the build height, block light
//!   below 10, a water source in a liquid block, and (when asked) not water on all four sides;
//! * [`should_snow`]: the biome snows at the position, inside the build height, block light
//!   below 10, air or a snow layer, where a snow layer survives.

use plank_types::{BlockPos, ChunkPos};
use plank_world::HeightmapKind;

use super::light::{MAX_LIGHT, block_light, sky_light};
use super::precipitation::Precipitation;
use super::{BlockWorld, Direction, WORLD_BORDER_LIMIT, relative};
use crate::environment::{biome_zoom, climate};
use crate::fluids::state::{fluid_state, is_liquid_block};

/// Block light at or above this stops freezing and snowing.
const FREEZE_BLOCK_LIGHT: i32 = 10;

/// `Level.getHeight(MOTION_BLOCKING, x, z)`: the Y above the column's highest motion-blocking
/// block (the minimum Y in an empty column), from the chunk's heightmap (a freshly primed one
/// while the stored ones are stale); the minimum Y in a chunk that is not loaded; sea level + 1
/// outside the horizontal world limit.
pub fn motion_blocking_height(world: &dyn BlockWorld, x: i32, z: i32) -> i32 {
    let inside = (-WORLD_BORDER_LIMIT..WORLD_BORDER_LIMIT).contains(&x)
        && (-WORLD_BORDER_LIMIT..WORLD_BORDER_LIMIT).contains(&z);
    if !inside {
        return world.context_ref().environment.sea_level + 1;
    }
    let Some(chunk) = world.chunk_at(ChunkPos::new(x >> 4, z >> 4)) else {
        return world.min_y();
    };
    // Masked to 0..256.
    #[allow(clippy::cast_sign_loss)]
    let index = ((x & 15) | ((z & 15) << 4)) as usize;
    let stored = match chunk.heightmaps().get(HeightmapKind::MotionBlocking) {
        Some(map) if !chunk.heightmaps_stale() => map.get(index),
        _ => chunk
            .primed_heightmap(HeightmapKind::MotionBlocking)
            .get(index),
    };
    chunk.min_y() + i32::try_from(stored).unwrap_or(0)
}

/// `Level.precipitationAt(pos)`; see the module documentation.
pub fn precipitation_at(world: &dyn BlockWorld, pos: BlockPos) -> Precipitation {
    let environment = &world.context_ref().environment;
    if !environment.raining {
        return Precipitation::None;
    }
    if sky_light(world, pos) < MAX_LIGHT {
        return Precipitation::None;
    }
    if motion_blocking_height(world, pos.x, pos.z) > pos.y {
        return Precipitation::None;
    }
    let biome = biome_zoom::biome_at(world, pos);
    climate::precipitation_at(biome, pos, environment.sea_level)
}

/// `Level.isRainingAt(pos)`: the precipitation at `pos` is rain.
pub fn is_raining_at(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    precipitation_at(world, pos) == Precipitation::Rain
}

/// `LevelReader.isInsideBuildHeight(y)`.
fn inside_build_height(world: &dyn BlockWorld, y: i32) -> bool {
    let offset = i64::from(y) - i64::from(world.min_y());
    (0..i64::from(world.height())).contains(&offset)
}

/// `Biome.shouldFreeze(level, pos, checkNeighbours)` for the biome with id `biome`; see the
/// module documentation.
pub fn should_freeze(
    world: &dyn BlockWorld,
    biome: u32,
    pos: BlockPos,
    check_neighbours: bool,
) -> bool {
    let sea_level = world.context_ref().environment.sea_level;
    if climate::warm_enough_to_rain(biome, pos, sea_level) {
        return false;
    }
    if !inside_build_height(world, pos.y) || block_light(world, pos) >= FREEZE_BLOCK_LIGHT {
        return false;
    }
    let state = world.state(pos);
    let fluid = fluid_state(state);
    if !(fluid.is_water() && fluid.is_source() && is_liquid_block(state)) {
        return false;
    }
    if !check_neighbours {
        return true;
    }
    let water_at = |direction| fluid_state(world.state(relative(pos, direction))).is_water();
    let surrounded = [
        Direction::West,
        Direction::East,
        Direction::North,
        Direction::South,
    ]
    .into_iter()
    .all(water_at);
    !surrounded
}

/// `Biome.shouldSnow(level, pos)` for the biome with id `biome`; see the module
/// documentation.
pub fn should_snow(world: &dyn BlockWorld, biome: u32, pos: BlockPos) -> bool {
    let sea_level = world.context_ref().environment.sea_level;
    if climate::precipitation_at(biome, pos, sea_level) != Precipitation::Snow {
        return false;
    }
    if !inside_build_height(world, pos.y) || block_light(world, pos) >= FREEZE_BLOCK_LIGHT {
        return false;
    }
    let state = world.state(pos);
    let Some(snow) = plank_data::blocks::default_state("minecraft:snow") else {
        return false;
    };
    let air_or_snow =
        plank_data::blocks::is_air(state) || super::block_id(state) == super::block_id(snow);
    air_or_snow && crate::blocks::families::can_survive(world, snow, pos)
}

#[cfg(test)]
mod tests {
    use plank_data::blocks::default_state;

    use super::*;
    use crate::world::memory::MemoryWorld;

    fn s(name: &str) -> u16 {
        default_state(&format!("minecraft:{name}")).unwrap()
    }

    const fn p(x: i32, y: i32, z: i32) -> BlockPos {
        BlockPos::new(x, y, z)
    }

    #[test]
    fn weather_skeleton_precipitation_rules() {
        let mut world = MemoryWorld::new();
        world.put(p(0, 63, 0), s("grass_block"));
        world.put(p(1, 63, 0), s("grass_block"));
        world.put(p(1, 70, 0), s("stone"));
        let open = p(0, 64, 0);
        // Clear weather: nothing falls.
        assert_eq!(precipitation_at(&world, open), Precipitation::None);
        world.context().environment.raining = true;
        // The W0 climate is plains everywhere: rain.
        assert_eq!(precipitation_at(&world, open), Precipitation::Rain);
        assert!(is_raining_at(&world, open));
        // Under a roof: the motion-blocking height is above the position.
        assert_eq!(motion_blocking_height(&world, 1, 0), 71);
        assert_eq!(motion_blocking_height(&world, 0, 0), 64);
        assert_eq!(precipitation_at(&world, p(1, 64, 0)), Precipitation::None);
        assert_eq!(precipitation_at(&world, p(1, 71, 0)), Precipitation::Rain);
        // Inside the ground (below the height) or without full sky light: none.
        assert_eq!(precipitation_at(&world, p(0, 63, 0)), Precipitation::None);
        world.set_sky_light(open, 14);
        assert_eq!(precipitation_at(&world, open), Precipitation::None);
        // Outside the world limit the height is sea level + 1; unloaded chunks the minimum Y.
        assert_eq!(motion_blocking_height(&world, 30_000_000, 0), 64);
        world.unload(ChunkPos::new(10, 10));
        assert_eq!(motion_blocking_height(&world, 160, 160), -64);
    }

    #[test]
    fn weather_skeleton_warm_biomes_neither_freeze_nor_snow() {
        let mut world = MemoryWorld::new();
        let water = p(0, 62, 0);
        world.put(water, s("water"));
        world.context().environment.raining = true;
        // Plains (the W0 climate) is warm enough to rain everywhere.
        assert!(!should_freeze(&world, 0, water, false));
        assert!(!should_snow(&world, 0, p(0, 63, 0)));
    }
}
