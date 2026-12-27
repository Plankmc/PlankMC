//! Weather at a position (M9b design D8; GR §1.6, TK §1.7): `Level.precipitationAt` and the
//! biome's freezing and snowing tests (`Biome.shouldFreeze`, `Biome.shouldSnow`), over the
//! biome lookup of [`crate::environment::biome_zoom`] (the fuzzy zoom of the block's biome)
//! and the climate of [`crate::environment::climate`] (the height-adjusted temperature with
//! the frozen modifier):
//!
//! * [`precipitation_at`]: none unless it rains ([`super::Environment::raining`]), unless the
//!   sky light at the position is 15 and unless the column's `MOTION_BLOCKING` height is not
//!   above it; otherwise the biome's precipitation at the position (none without
//!   precipitation, snow below 0.15, else rain);
//! * [`should_freeze`]: too warm to rain → no; otherwise inside the build height, block light
//!   below 10, a water source in a liquid block, and (when asked) not water on all four sides;
//! * [`should_snow`]: the biome snows at the position, inside the build height, block light
//!   below 10, air or a snow layer, where a snow layer survives.

use plank_types::{BlockPos, ChunkPos};
use plank_world::HeightmapKind;

use super::light::{MAX_LIGHT, block_light, sky_light};
use super::precipitation::Precipitation;
use super::{BlockWorld, Direction, relative};
use crate::environment::{biome_zoom, climate};
use crate::fluids::state::{fluid_state, is_liquid_block};

/// Block light at or above this stops freezing and snowing.
const FREEZE_BLOCK_LIGHT: i32 = 10;

/// `Level.getHeight(MOTION_BLOCKING, x, z)`: the Y above the column's highest motion-blocking
/// block (the minimum Y in an empty column), from the chunk's heightmap (a freshly primed one
/// while the stored ones are stale); the minimum Y in a chunk that is not loaded; sea level + 1
/// outside the horizontal world limit.
pub fn motion_blocking_height(world: &dyn BlockWorld, x: i32, z: i32) -> i32 {
    let limit = -super::WORLD_LIMIT..super::WORLD_LIMIT;
    if !limit.contains(&x) || !limit.contains(&z) {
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
    let conditions = &world.context_ref().environment;
    // The three conditions short-circuit in this order (raining, full sky light, then
    // the column height not above the position); the biome is read only past all three.
    let raining = conditions.raining;
    let sky_full = raining && sky_light(world, pos) >= MAX_LIGHT;
    let column_clear = sky_full && motion_blocking_height(world, pos.x, pos.z) <= pos.y;
    if !column_clear {
        return Precipitation::None;
    }
    let sea_level = conditions.sea_level;
    let local_biome = biome_zoom::biome_at(world, pos);
    climate::precipitation_at(local_biome, pos, sea_level)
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
    let waterline = world.context_ref().environment.sea_level;
    // The tests short-circuit in this order: snowing precipitation, build height, block
    // light; only then is the block at the position read.
    if climate::precipitation_at(biome, pos, waterline) != Precipitation::Snow
        || !inside_build_height(world, pos.y)
        || block_light(world, pos) >= FREEZE_BLOCK_LIGHT
    {
        return false;
    }
    let present = world.state(pos);
    let Some(layer) = plank_data::blocks::default_state("minecraft:snow") else {
        return false;
    };
    (plank_data::blocks::is_air(present) || super::block_id(present) == super::block_id(layer))
        && crate::blocks::families::can_survive(world, layer, pos)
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

    fn with(name: &str, properties: &[(&str, &str)]) -> u16 {
        plank_data::blocks::block(&format!("minecraft:{name}"))
            .and_then(|block| block.state_with(properties))
            .unwrap()
    }

    fn biome(name: &str) -> u32 {
        climate::biome_id(&format!("minecraft:{name}")).unwrap()
    }

    /// `Level.precipitationAt`: rain only while raining, under open sky (sky light 15) and at
    /// or above the motion-blocking height; then the biome's precipitation at the position
    /// (the fuzzy-zoomed biome, the height-adjusted temperature, the sea level).
    #[test]
    fn precipitation_at_rules() {
        // Positions away from the chunk's edges: the zoom reads the quart cells around the
        // block shifted by -2, which stay inside this chunk for local coordinates 2..=13.
        let mut world = MemoryWorld::new();
        world.fill_biome(biome("plains"));
        world.put(p(8, 63, 8), s("grass_block"));
        world.put(p(9, 63, 8), s("grass_block"));
        world.put(p(9, 70, 8), s("stone"));
        let open = p(8, 64, 8);
        // Clear weather: nothing falls.
        assert_eq!(precipitation_at(&world, open), Precipitation::None);
        world.context().environment.raining = true;
        assert_eq!(precipitation_at(&world, open), Precipitation::Rain);
        assert!(is_raining_at(&world, open));
        // Under a roof: the motion-blocking height is above the position.
        assert_eq!(motion_blocking_height(&world, 9, 8), 71);
        assert_eq!(motion_blocking_height(&world, 8, 8), 64);
        assert_eq!(precipitation_at(&world, p(9, 64, 8)), Precipitation::None);
        assert_eq!(precipitation_at(&world, p(9, 71, 8)), Precipitation::Rain);
        // Inside the ground (below the height) or without full sky light: none.
        assert_eq!(precipitation_at(&world, p(8, 63, 8)), Precipitation::None);
        world.set_sky_light(open, 14);
        assert_eq!(precipitation_at(&world, open), Precipitation::None);
        world.set_sky_light(open, 15);
        // Outside the world limit the height is sea level + 1; unloaded chunks the minimum Y.
        assert_eq!(motion_blocking_height(&world, 30_000_000, 0), 64);
        world.unload(ChunkPos::new(10, 10));
        assert_eq!(motion_blocking_height(&world, 160, 160), -64);
        // The biome decides: none in the desert, snow on snowy plains.
        world.fill_biome(biome("desert"));
        assert_eq!(precipitation_at(&world, open), Precipitation::None);
        world.fill_biome(biome("snowy_plains"));
        assert_eq!(precipitation_at(&world, open), Precipitation::Snow);
        assert!(!is_raining_at(&world, open));
        // Windswept hills (0.2) rain low and snow high (above sea level + 17 the temperature
        // drops by (8 noise + y - 80) / 800: rain at 100, snow at 200 whatever the noise); the
        // sea level moves the snow line (snow at 20 for sea level -63).
        world.fill_biome(biome("windswept_hills"));
        assert_eq!(precipitation_at(&world, open), Precipitation::Rain);
        assert_eq!(precipitation_at(&world, p(8, 100, 8)), Precipitation::Rain);
        assert_eq!(precipitation_at(&world, p(8, 200, 8)), Precipitation::Snow);
        world.put(p(8, 19, 8), s("stone"));
        world.put(p(8, 63, 8), 0);
        world.set_sea_level(-63);
        assert_eq!(precipitation_at(&world, p(8, 20, 8)), Precipitation::Snow);
        world.set_sea_level(63);
        assert_eq!(precipitation_at(&world, p(8, 20, 8)), Precipitation::Rain);
        // Not raining: nothing, whatever the biome.
        world.context().environment.raining = false;
        assert_eq!(precipitation_at(&world, p(8, 200, 8)), Precipitation::None);
    }

    /// `Biome.shouldFreeze` and `Biome.shouldSnow` with real climates.
    #[test]
    fn should_freeze_and_snow() {
        let mut world = MemoryWorld::new();
        let cold = biome("snowy_plains");
        let warm = biome("plains");
        world.fill_biome(cold);
        let water = p(0, 62, 0);
        world.put(p(0, 61, 0), s("stone"));
        world.put(water, s("water"));
        // A lone water source in a cold biome freezes, with or without the neighbour check;
        // freezing needs no rain.
        assert!(should_freeze(&world, cold, water, true));
        assert!(should_freeze(&world, cold, water, false));
        assert!(!should_freeze(&world, warm, water, true));
        // Water on all four sides: only without the neighbour check.
        for side in [p(-1, 62, 0), p(1, 62, 0), p(0, 62, -1), p(0, 62, 1)] {
            world.put(side, s("water"));
        }
        assert!(!should_freeze(&world, cold, water, true));
        assert!(should_freeze(&world, cold, water, false));
        // Flowing water on a side counts as water too.
        world.put(p(1, 62, 0), with("water", &[("level", "1")]));
        assert!(!should_freeze(&world, cold, water, true));
        world.put(p(1, 62, 0), 0);
        assert!(should_freeze(&world, cold, water, true));
        // Block light 10 stops it; flowing water and a waterlogged block never freeze.
        world.set_block_light(water, 10);
        assert!(!should_freeze(&world, cold, water, false));
        world.set_block_light(water, 9);
        assert!(should_freeze(&world, cold, water, false));
        world.put(water, with("water", &[("level", "2")]));
        assert!(!should_freeze(&world, cold, water, false));
        world.put(water, with("oak_slab", &[("waterlogged", "true")]));
        assert!(!should_freeze(&world, cold, water, false));
        // Outside the build height: no.
        assert!(!should_freeze(&world, cold, p(0, 400, 0), false));

        // Snow: air (or a snow layer) where a snow layer survives, in a biome that snows there.
        let ground = p(4, 63, 4);
        let above = p(4, 64, 4);
        world.put(ground, s("grass_block"));
        assert!(should_snow(&world, cold, above));
        assert!(!should_snow(&world, warm, above));
        assert!(!should_snow(&world, biome("desert"), above));
        world.put(above, s("snow"));
        assert!(should_snow(&world, cold, above));
        world.put(above, 0);
        world.set_block_light(above, 10);
        assert!(!should_snow(&world, cold, above));
        world.set_block_light(above, 0);
        // Nothing to stand on, or something already there: no.
        assert!(!should_snow(&world, cold, p(8, 100, 8)));
        world.put(above, s("dandelion"));
        assert!(!should_snow(&world, cold, above));
        // Windswept hills snow only above the height-adjusted snow line.
        let hills = biome("windswept_hills");
        world.put(p(4, 199, 4), s("stone"));
        assert!(should_snow(&world, hills, p(4, 200, 4)));
        world.put(p(4, 99, 4), s("stone"));
        assert!(!should_snow(&world, hills, p(4, 100, 4)));
    }
}
