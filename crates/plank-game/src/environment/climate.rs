//! Biome climate (M9b design D7; GR §1.6, TK §1.7): each biome's `temperature`, `downfall`,
//! `has_precipitation` and `temperature_modifier` from `data/26.3/registry_data.json`, and
//! vanilla's temperature at a position (`Biome.getTemperature`): the base temperature, the
//! frozen modifier, then the height adjustment above sea level + 17.
//!
//! W0 stub: every biome answers plains' climate (0.8, with precipitation) and the temperature
//! is the base temperature, so rain can be tested before package TS lands the real climate.

use plank_types::BlockPos;

use crate::world::precipitation::Precipitation;

/// `Biome.TemperatureModifier`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TemperatureModifier {
    /// `none`.
    #[default]
    None,
    /// `frozen` (frozen oceans).
    Frozen,
}

/// A biome's climate settings (`Biome.ClimateSettings`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Climate {
    /// `temperature`.
    pub temperature: f32,
    /// `downfall`.
    pub downfall: f32,
    /// `has_precipitation`.
    pub has_precipitation: bool,
    /// `temperature_modifier`.
    pub temperature_modifier: TemperatureModifier,
}

/// Plains' climate.
pub const PLAINS: Climate = Climate {
    temperature: 0.8,
    downfall: 0.4,
    has_precipitation: true,
    temperature_modifier: TemperatureModifier::None,
};

/// `Biome.warmEnoughToRain`'s threshold.
pub const RAIN_TEMPERATURE: f32 = 0.15;

/// The climate of the biome with `minecraft:worldgen/biome` id `biome`. W0 stub: plains.
pub fn climate(biome: u32) -> Climate {
    let _ = biome;
    PLAINS
}

/// `Biome.getTemperature(pos, seaLevel)`: the biome's temperature at `pos` (frozen modifier,
/// then the height adjustment). W0 stub: the base temperature.
pub fn temperature(biome: u32, pos: BlockPos, sea_level: i32) -> f32 {
    let _ = (pos, sea_level);
    climate(biome).temperature
}

/// `Biome.warmEnoughToRain(pos, seaLevel)`: the temperature is at least 0.15.
pub fn warm_enough_to_rain(biome: u32, pos: BlockPos, sea_level: i32) -> bool {
    temperature(biome, pos, sea_level) >= RAIN_TEMPERATURE
}

/// `Biome.getPrecipitationAt(pos, seaLevel)`: none without precipitation, snow where it is too
/// cold to rain, rain otherwise.
pub fn precipitation_at(biome: u32, pos: BlockPos, sea_level: i32) -> Precipitation {
    if !climate(biome).has_precipitation {
        Precipitation::None
    } else if warm_enough_to_rain(biome, pos, sea_level) {
        Precipitation::Rain
    } else {
        Precipitation::Snow
    }
}
