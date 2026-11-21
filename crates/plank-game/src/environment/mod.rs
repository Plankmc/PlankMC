//! The level's environment (M9b design D6, D7): the environment attributes the growth, fire
//! and daylight rules read, the biomes' climate, the fuzzy biome zoom and the noise behind
//! them.
//!
//! * [`attributes`]: the attribute layers vanilla stacks (default, dimension, biome, the
//!   dimension's timelines, weather) for the attributes M9b reads, and the sky darkening;
//! * [`timeline`]: the timelines' keyframes, easing and modifiers;
//! * [`climate`]: each biome's temperature, downfall, precipitation and temperature modifier,
//!   and the height-adjusted temperature;
//! * [`biome_zoom`]: the noise biome of a quart cell and the block biome by vanilla's fuzzy
//!   zoom (`BiomeManager.getBiome`), and the hashed world seed it uses;
//! * [`noise`]: simplex noise and the legacy world-generation random it is seeded with (M12
//!   reuses them).
//!
//! The application computes the per-tick part of [`crate::world::Environment`] from these once
//! per tick, after the clocks and the weather (D4, D41). The climate, noise and zoom are pinned
//! bit for bit by the climate probe's vectors (`tests/fixtures/26.3/m9b/climate_cases.txt`,
//! D36), the attributes by the S9 captures.

pub mod attributes;
pub mod biome_zoom;
pub mod climate;
pub mod noise;
pub mod timeline;

#[cfg(test)]
mod probe_tests;
