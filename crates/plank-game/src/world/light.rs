//! Light reads (M9b design D5): brightness as Paper's light engine answers it, from the light
//! M8 stores per chunk ([`plank_world::Chunk::light`]).
//!
//! Paper reads light through Starlight (as Moonrise runs it, `getSkyLightValue` and
//! `getBlockLightValue`), whatever state a section's nibble is in:
//!
//! * **sky light**: 0 in a dimension without sky light; 15 in a chunk that is not loaded and
//!   above the top light section; below the bottom light section, the bottom light section's
//!   lowest plane. In a section whose nibble holds data (`Init` or `Hidden`) its level, and 0
//!   in an `Uninit` one. In a `Null` section: 15 without the engine's sky emptiness map or
//!   above the chunk's highest section that is not empty; otherwise the lowest plane of the
//!   first section above with a nibble that is not `Null`;
//! * **block light**: 0 outside the light sections and in a chunk that is not loaded; the
//!   nibble's level where it holds data, 0 otherwise.
//!
//! Light lags block changes by one light pass (Plank lights at step 6d, Paper
//! asynchronously): reads see the last pass.

use plank_types::BlockPos;
use plank_world::LightNibble;
pub use plank_world::light::LightKind;

use super::BlockWorld;

/// The brightest light level.
pub const MAX_LIGHT: i32 = 15;

/// The index of `(x, y, z)` in its section's nibble (`x | z << 4 | y << 8`).
fn nibble_index(x: i32, y: i32, z: i32) -> usize {
    // Each part is masked to 0..=15, so the index is 0..4096.
    #[allow(clippy::cast_sign_loss)]
    let index = ((x & 15) | ((z & 15) << 4) | ((y & 15) << 8)) as usize;
    index
}

fn level(nibble: &LightNibble, x: i32, y: i32, z: i32) -> i32 {
    i32::from(nibble.level(nibble_index(x, y, z)))
}

/// `Level.getBrightness(layer, pos)`: the stored sky or block light at `pos`, read as Paper's
/// engine reads it (see the module documentation).
pub fn brightness(world: &dyn BlockWorld, layer: LightKind, pos: BlockPos) -> i32 {
    match layer {
        LightKind::Sky => sky_light(world, pos),
        LightKind::Block => block_light(world, pos),
    }
}

/// The sky light at `pos` (Starlight's `getSkyLightValue`).
pub fn sky_light(world: &dyn BlockWorld, pos: BlockPos) -> i32 {
    if !world.context_ref().environment.has_skylight {
        return 0;
    }
    let Some(chunk) = world.chunk_at(pos.chunk()) else {
        return MAX_LIGHT;
    };
    let light = chunk.light();
    let nibbles = light.sky();
    let Ok(count) = i32::try_from(nibbles.len()) else {
        return MAX_LIGHT;
    };
    if count < 3 {
        // Light lent to the engine (no sections): nothing to read.
        return MAX_LIGHT;
    }
    let min_section = chunk.min_section_y();
    let min_light = min_section - 1;
    let max_light = min_light + count - 1;
    let max_section = max_light - 1;
    let mut section_y = pos.y >> 4;
    let mut y = pos.y;
    if section_y > max_light {
        return MAX_LIGHT;
    }
    if section_y < min_light {
        section_y = min_light;
        y = section_y << 4;
    }
    let nibble_at = |section: i32| {
        usize::try_from(section - min_light)
            .ok()
            .map(|i| &nibbles[i])
    };
    let Some(immediate) = nibble_at(section_y) else {
        return MAX_LIGHT;
    };
    if !immediate.is_null() {
        return level(immediate, pos.x, y, pos.z);
    }
    let Some(emptiness) = light.emptiness(LightKind::Sky) else {
        return MAX_LIGHT;
    };
    // Above the chunk's highest section that is not empty: full sky light.
    let empty = |section: i32| {
        usize::try_from(section - min_section)
            .ok()
            .and_then(|i| emptiness.get(i).copied())
            .unwrap_or(true)
    };
    let lowest = (min_section..=max_section)
        .rev()
        .find(|&section| !empty(section))
        .unwrap_or(min_light - 1);
    if section_y > lowest {
        return MAX_LIGHT;
    }
    // Otherwise the light depends on the first section above that has data.
    (section_y + 1..=max_light)
        .filter_map(nibble_at)
        .find(|nibble| !nibble.is_null())
        .map_or(MAX_LIGHT, |nibble| level(nibble, pos.x, 0, pos.z))
}

/// The block light at `pos` (Starlight's `getBlockLightValue`).
pub fn block_light(world: &dyn BlockWorld, pos: BlockPos) -> i32 {
    let Some(chunk) = world.chunk_at(pos.chunk()) else {
        return 0;
    };
    let min_light = chunk.min_section_y() - 1;
    usize::try_from((pos.y >> 4) - min_light)
        .ok()
        .and_then(|index| chunk.light().block().get(index))
        .map_or(0, |nibble| level(nibble, pos.x, pos.y, pos.z))
}

/// `Level.getRawBrightness(pos, darken)`: the sky light lowered by `darken`, or the block
/// light when that is brighter (Starlight skips the block light read when the sky gives 15).
pub fn raw_brightness(world: &dyn BlockWorld, pos: BlockPos, darken: i32) -> i32 {
    let sky = sky_light(world, pos) - darken;
    if sky == MAX_LIGHT {
        return MAX_LIGHT;
    }
    sky.max(block_light(world, pos))
}

/// The fixed horizontal world limit of `LevelReader.getMaxLocalRawBrightness`: blocks with
/// x and z in `[-30_000_000, 30_000_000)` read their raw brightness; outside is full light.
/// The level's configurable world border plays no part, in either official version.
const WORLD_LIMIT: i32 = 30_000_000;

/// `LevelReader.getMaxLocalRawBrightness(pos)`: [`raw_brightness`] with the level's sky
/// darkening ([`super::Environment::sky_darken`]); 15 outside the fixed horizontal world
/// limit ([`WORLD_LIMIT`]), never by the level's world border.
pub fn max_local_raw_brightness(world: &dyn BlockWorld, pos: BlockPos) -> i32 {
    if pos.x < -WORLD_LIMIT || pos.x >= WORLD_LIMIT || pos.z < -WORLD_LIMIT || pos.z >= WORLD_LIMIT
    {
        return MAX_LIGHT;
    }
    raw_brightness(world, pos, world.context_ref().environment.sky_darken)
}

/// `LevelReader.getEffectiveSkyBrightness(pos)`: the sky light lowered by the level's sky
/// darkening, at least 0.
pub fn effective_sky_brightness(world: &dyn BlockWorld, pos: BlockPos) -> i32 {
    (sky_light(world, pos) - world.context_ref().environment.sky_darken).max(0)
}

#[cfg(test)]
mod tests {
    use plank_data::blocks::default_state;
    use plank_types::ChunkPos;
    use plank_world::{ChunkLight, LightLayer, LightOrigin};

    use super::*;
    use crate::world::memory::MemoryWorld;

    fn s(name: &str) -> u16 {
        default_state(&format!("minecraft:{name}")).unwrap()
    }

    const fn p(x: i32, y: i32, z: i32) -> BlockPos {
        BlockPos::new(x, y, z)
    }

    /// The level stored in the nibble of `pos` (0 without data), straight from the chunk.
    fn stored(world: &MemoryWorld, kind: LightKind, pos: BlockPos) -> Option<(bool, i32)> {
        let chunk = world.chunk(pos.chunk())?;
        let index = usize::try_from((pos.y >> 4) - (chunk.min_section_y() - 1)).ok()?;
        let nibble = chunk.light().nibbles(kind).get(index)?;
        Some((nibble.is_null(), level(nibble, pos.x, pos.y, pos.z)))
    }

    #[test]
    fn unlit_unloaded_and_skyless_reads() {
        let mut world = MemoryWorld::new();
        let pos = p(3, 64, 3);
        world.put(pos, s("stone"));
        // A chunk the engine never lit: full sky, no block light.
        assert_eq!((sky_light(&world, pos), block_light(&world, pos)), (15, 0));
        assert_eq!(raw_brightness(&world, pos, 0), 15);
        world.context().environment.sky_darken = 4;
        assert_eq!(raw_brightness(&world, pos, 4), 11);
        assert_eq!(max_local_raw_brightness(&world, pos), 11);
        assert_eq!(effective_sky_brightness(&world, pos), 11);
        // The fixed world limit, not the level's (configurable, here default) world border:
        // inside [-30_000_000, 30_000_000) the sky darkening applies even where the border
        // already excludes the block, and at the limit it is full light (`LevelReader`).
        assert_eq!(max_local_raw_brightness(&world, p(-29_999_000, 64, 0)), 11);
        assert_eq!(max_local_raw_brightness(&world, p(-29_999_990, 64, 0)), 11);
        assert_eq!(max_local_raw_brightness(&world, p(-30_000_000, 64, 0)), 11);
        assert_eq!(max_local_raw_brightness(&world, p(29_999_999, 64, 0)), 11);
        assert_eq!(max_local_raw_brightness(&world, p(30_000_000, 64, 0)), 15);
        assert_eq!(max_local_raw_brightness(&world, p(0, 64, 30_000_000)), 15);
        assert_eq!(max_local_raw_brightness(&world, p(0, 64, -30_000_001)), 15);
        // A chunk that is not loaded.
        let far = p(100, 64, 100);
        world.unload(far.chunk());
        assert_eq!((sky_light(&world, far), block_light(&world, far)), (15, 0));
        // No sky light in the dimension: the raw brightness is the block light.
        world.context().environment.has_skylight = false;
        world.set_block_light(pos, 6);
        assert_eq!(sky_light(&world, pos), 0);
        assert_eq!(brightness(&world, LightKind::Block, pos), 6);
        assert_eq!(raw_brightness(&world, pos, 4), 6);
        assert_eq!(effective_sky_brightness(&world, pos), 0);
    }

    #[test]
    fn nibble_states_read_like_starlight() {
        let mut world = MemoryWorld::new();
        let chunk = ChunkPos::new(0, 0);
        world.put(p(0, 0, 0), s("stone"));
        let count = world.chunk(chunk).unwrap().light().len();
        let mut sky = vec![LightNibble::Null; count];
        let mut block = vec![LightNibble::Null; count];
        // Light section index of section y: y + 5 in the overworld (min section -4).
        let index = |section: i32| usize::try_from(section + 5).unwrap();
        let mut seven = LightLayer::filled(0);
        seven.set(1, 2, 3, 7);
        sky[index(0)] = LightNibble::Uninit;
        sky[index(1)] = LightNibble::Hidden(seven.clone());
        sky[index(2)] = LightNibble::Init(seven.clone());
        block[index(0)] = LightNibble::Uninit;
        block[index(1)] = LightNibble::Hidden(seven.clone());
        block[index(2)] = LightNibble::Init(seven);
        world.set_chunk_light(chunk, ChunkLight::new(LightOrigin::Computed, sky, block));
        // Uninit holds no data: 0, also for sky light.
        assert_eq!(sky_light(&world, p(1, 2, 3)), 0);
        assert_eq!(block_light(&world, p(1, 2, 3)), 0);
        // Hidden and Init read their data.
        for y in [16 + 2, 32 + 2] {
            assert_eq!(sky_light(&world, p(1, y, 3)), 7, "y {y}");
            assert_eq!(block_light(&world, p(1, y, 3)), 7, "y {y}");
            assert_eq!(sky_light(&world, p(2, y, 3)), 0, "y {y}");
        }
        // Null sky without the engine's emptiness map: 15; Null block light: 0.
        assert_eq!(sky_light(&world, p(1, 50, 3)), 15);
        assert_eq!(block_light(&world, p(1, 50, 3)), 0);
        // Above the top light section 15, below the world nothing for blocks.
        assert_eq!(sky_light(&world, p(1, 400, 3)), 15);
        assert_eq!(block_light(&world, p(1, -200, 3)), 0);
    }

    /// A stone roof over a 41 × 41 area with glowstone under it, lit with M8's engine: the
    /// reads follow the stored nibbles where they hold data and Paper's rules elsewhere.
    #[test]
    fn reads_match_engine_light() {
        let mut world = MemoryWorld::new();
        for x in -20..=20 {
            for z in -20..=20 {
                world.put(p(x, 70, z), s("stone"));
            }
        }
        world.put(p(0, 66, 0), s("glowstone"));
        world.light_all();
        // Block light around the glowstone (emission 15, one level per block).
        assert_eq!(block_light(&world, p(0, 66, 0)), 15);
        assert_eq!(block_light(&world, p(1, 66, 0)), 14);
        assert_eq!(block_light(&world, p(0, 66, 3)), 12);
        assert_eq!(raw_brightness(&world, p(1, 66, 0), 0), 14);
        // Under the middle of the roof the sky light from the open sides has died out.
        assert_eq!(sky_light(&world, p(0, 60, 0)), 0);
        assert_eq!(sky_light(&world, p(0, 71, 0)), 15);
        assert_eq!(sky_light(&world, p(30, 0, 30)), 15);
        assert_eq!(sky_light(&world, p(0, 400, 0)), 15);
        // Below the bottom light section: its lowest plane.
        assert_eq!(
            sky_light(&world, p(30, -100, 30)),
            sky_light(&world, p(30, -80, 30))
        );
        assert_eq!(
            sky_light(&world, p(0, -100, 0)),
            sky_light(&world, p(0, -80, 0))
        );
        // Wherever a nibble holds data, the read is the stored level.
        for &(x, z) in &[(0, 0), (5, -7), (19, 19), (21, 0), (-25, 3)] {
            for y in (-80..=330).step_by(7) {
                let pos = p(x, y, z);
                for kind in [LightKind::Sky, LightKind::Block] {
                    if let Some((false, value)) = stored(&world, kind, pos) {
                        assert_eq!(brightness(&world, kind, pos), value, "{kind:?} at {pos}");
                    }
                }
            }
        }
    }
}
