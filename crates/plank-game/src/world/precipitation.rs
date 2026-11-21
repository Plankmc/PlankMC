//! The precipitation hook (M9 design D11; M9b design D18): a hit of the precipitation trigger
//! picks a column and calls [`tick_column`] (`ServerLevel.tickPrecipitation`), which freezes
//! water, piles snow and fills cauldrons:
//!
//! 1. the column's top is the Y above its highest `MOTION_BLOCKING` block, from the chunk's
//!    FINAL heightmap (a freshly primed one while [`plank_world::Chunk::heightmaps_stale`];
//!    [`weather::motion_blocking_height`]); `below` is the block under it; the biome is the
//!    block biome at the top (the fuzzy zoom, [`biome_zoom::biome_at`]);
//! 2. `below` freezes when the biome would freeze it ([`precipitation::freeze`]), rain or not;
//! 3. while it rains ([`super::Environment::raining`]): the snow step at the top
//!    ([`precipitation::pile_snow`]), then, when the biome's precipitation at `below` (its
//!    height-adjusted temperature) is not none, the block at `below` handles it
//!    ([`BlockBehaviour::handle_precipitation`](crate::blocks::BlockBehaviour::handle_precipitation):
//!    cauldrons fill, [`crate::blocks::cauldron`]).
//!
//! A column in a chunk that is not loaded does nothing. Paper's
//! `environment.disable-ice-and-snow` is false ([`DISABLE_ICE_AND_SNOW`], D2), so the loop runs;
//! its form events are not modelled.

use plank_types::BlockPos;

use super::{BlockWorld, weather};
use crate::environment::{biome_zoom, climate};
use crate::growth::precipitation;

/// Paper's `environment.disable-ice-and-snow` (default false, D2): when set, the precipitation
/// trigger changes nothing.
pub const DISABLE_ICE_AND_SNOW: bool = false;

/// The precipitation at a position (`Biome.Precipitation`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Precipitation {
    /// No precipitation.
    #[default]
    None,
    /// Rain.
    Rain,
    /// Snow.
    Snow,
}

/// `ServerLevel.tickPrecipitation` for the column at block `x`, `z`; see the module
/// documentation.
pub fn tick_column(world: &mut dyn BlockWorld, x: i32, z: i32) {
    if DISABLE_ICE_AND_SNOW || !world.is_loaded(BlockPos::new(x, 0, z)) {
        return;
    }
    let top = BlockPos::new(x, weather::motion_blocking_height(world, x, z), z);
    let below = BlockPos::new(x, top.y - 1, z);
    let biome = biome_zoom::biome_at(world, top);
    precipitation::freeze(world, biome, below);
    if !world.context_ref().environment.raining {
        return;
    }
    precipitation::pile_snow(world, biome, top);
    let sea_level = world.context_ref().environment.sea_level;
    let kind = climate::precipitation_at(biome, below, sea_level);
    if kind != Precipitation::None {
        let state = world.state(below);
        world
            .behaviour()
            .handle_precipitation(world, state, below, kind);
    }
}

#[cfg(test)]
mod tests {
    use plank_data::blocks::default_state;
    use plank_types::ChunkPos;
    use plank_world::HeightmapKind;

    use super::*;
    use crate::growth::precipitation::view::View;
    use crate::world::memory::MemoryWorld;

    fn s(name: &str) -> u16 {
        default_state(&format!("minecraft:{name}")).unwrap()
    }

    const fn p(x: i32, y: i32, z: i32) -> BlockPos {
        BlockPos::new(x, y, z)
    }

    /// The column's top comes from a freshly primed heightmap while the chunk's stored ones are
    /// stale: snow lands on a pillar the stored heightmap never saw, and a column in an
    /// unloaded chunk does nothing.
    #[test]
    fn stale_heightmap_primed() {
        let snowy = climate::biome_id("minecraft:snowy_plains").unwrap();
        let mut world = MemoryWorld::new();
        world.fill_biome(snowy);
        world.put(p(8, 63, 8), s("stone"));
        world.context().environment.raining = true;
        // A copy of the chunk taken before the pillar; the pillar is then written into the
        // copy's sections behind its heightmaps' back (as a section edit does), and into the
        // world itself.
        let mut stale = world.chunk(ChunkPos::new(0, 0)).unwrap().clone();
        for y in 64..=70 {
            world.put(p(8, y, 8), s("stone"));
            let index = usize::try_from((y - stale.min_y()) / 16).unwrap();
            let local = usize::try_from((y - stale.min_y()) % 16).unwrap();
            stale
                .section_mut(index)
                .unwrap()
                .set_block(8, local, 8, s("stone"));
        }
        assert!(stale.heightmaps_stale());
        let stored = stale
            .heightmaps()
            .get(HeightmapKind::MotionBlocking)
            .unwrap()
            .get(8 | (8 << 4));
        assert_eq!(
            stale.min_y() + i32::try_from(stored).unwrap(),
            64,
            "the stored heightmap still ends at the ground"
        );
        let mut view = View::new(world);
        view.lend(stale);
        assert_eq!(weather::motion_blocking_height(&view, 8, 8), 71);
        tick_column(&mut view, 8, 8);
        assert_eq!(view.state(p(8, 71, 8)), s("snow"), "snow on the pillar");
        assert_eq!(view.state(p(8, 64, 8)), s("stone"));

        // Without the stale flag the stored heightmap is used as it is: a world where the
        // pillar went in through the chunk's own writes keeps it right.
        let mut world = MemoryWorld::new();
        world.fill_biome(snowy);
        world.put(p(8, 63, 8), s("stone"));
        for y in 64..=70 {
            world.put(p(8, y, 8), s("stone"));
        }
        world.context().environment.raining = true;
        assert!(!world.chunk(ChunkPos::new(0, 0)).unwrap().heightmaps_stale());
        tick_column(&mut world, 8, 8);
        assert_eq!(world.state(p(8, 71, 8)), s("snow"));

        // A column of a chunk that is not loaded: nothing, not even a cauldron draw.
        let mut world = MemoryWorld::new();
        world.fill_biome(snowy);
        world.put(p(8, 63, 8), s("cauldron"));
        world.context().environment.raining = true;
        let before = world.context_ref().random.clone();
        let mut view = View::new(world);
        view.hide(ChunkPos::new(0, 0));
        for _ in 0..50 {
            tick_column(&mut view, 8, 8);
        }
        assert_eq!(view.state(p(8, 63, 8)), s("cauldron"));
        assert_eq!(view.state(p(8, 64, 8)), 0);
        assert_eq!(view.context_ref().random, before);
    }
}
