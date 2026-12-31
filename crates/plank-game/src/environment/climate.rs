//! Biome climate (M9b design D7; GR §1.6, TK §1.7): each biome's `temperature`, `downfall`,
//! `has_precipitation` and `temperature_modifier` from its synchronized registry data, and
//! vanilla's temperature at a position (`Biome.getTemperature`):
//!
//! 1. the base temperature, or for the `frozen` modifier 0.2 inside the ice patches: where the
//!    frozen-temperature stack at (0.05 x, 0.05 z) times 7 plus the biome-info noise at
//!    (0.2 x, 0.2 z) is below 0.3 and the biome-info noise at (0.09 x, 0.09 z) below 0.8;
//! 2. above sea level + 17, minus `(8 · noise(x / 8, z / 8) + y − (sea level + 17)) · 0.05 / 40`
//!    with the temperature noise, in `f32`.
//!
//! It is warm enough to rain from 0.15. The per-biome cache of 1024 temperatures vanilla keeps
//! changes no result and is omitted. Pinned bit for bit by the climate probe (D36).

use plank_data::game_data::PerVersion;

use plank_types::BlockPos;
use serde_json::Value as Json;

use super::attributes::json_f32;
use super::noise;
use crate::world::precipitation::Precipitation;

/// The biome registry.
const BIOME_REGISTRY: &str = "minecraft:worldgen/biome";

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

/// Plains' climate (the answer for an id the registry does not know).
pub const PLAINS: Climate = Climate {
    temperature: 0.8,
    downfall: 0.4,
    has_precipitation: true,
    temperature_modifier: TemperatureModifier::None,
};

/// `Biome.warmEnoughToRain`'s threshold.
pub const RAIN_TEMPERATURE: f32 = 0.15;

/// The frozen modifier's temperature inside an ice patch.
const ICE_PATCH_TEMPERATURE: f32 = 0.2;

/// The `minecraft:worldgen/biome` network id of `name` (a full identifier).
pub fn biome_id(name: &str) -> Option<u32> {
    #[cfg(test)]
    plank_mojang::testing::install_registries().expect("official server jar");
    plank_data::registry::synced_registry(BIOME_REGISTRY)?.id_of(name)
}

/// Every biome's climate, by network id.
fn climates() -> &'static [Climate] {
    static CLIMATES: PerVersion<Vec<Climate>> = PerVersion::new();
    CLIMATES.get_or_init(|| {
        let data = plank_data::registry::registry_data(BIOME_REGISTRY).unwrap_or_default();
        let Some(registry) = plank_data::registry::synced_registry(BIOME_REGISTRY) else {
            return Vec::new();
        };
        registry
            .entries
            .iter()
            .map(|name| {
                data.iter()
                    .find(|(id, _)| id == name)
                    .and_then(|(_, json)| parse_climate(&serde_json::from_str(json).ok()?))
                    .unwrap_or_else(|| {
                        // The table lists the other version's biomes too.
                        if plank_data::registry::name_in_version(BIOME_REGISTRY, name) {
                            tracing::warn!(
                                "The biome {name} has no readable climate; using plains' climate"
                            );
                        }
                        PLAINS
                    })
            })
            .collect()
    })
}

/// A biome's climate from its registry JSON.
fn parse_climate(json: &Json) -> Option<Climate> {
    let temperature_modifier = match json.get("temperature_modifier").and_then(Json::as_str) {
        None | Some("none") => TemperatureModifier::None,
        Some("frozen") => TemperatureModifier::Frozen,
        Some(_) => return None,
    };
    Some(Climate {
        temperature: json_f32(json.get("temperature")?)?,
        downfall: json_f32(json.get("downfall")?)?,
        has_precipitation: json.get("has_precipitation")?.as_bool()?,
        temperature_modifier,
    })
}

/// The climate of the biome with `minecraft:worldgen/biome` id `biome` (plains' for an unknown
/// id, logged once). Chunks never hold such an id: the chunk codec loads a biome name Plank does
/// not know as plains and keeps the name for the save.
pub fn climate(biome: u32) -> Climate {
    usize::try_from(biome)
        .ok()
        .and_then(|index| climates().get(index).copied())
        .unwrap_or_else(|| {
            static WARNED: std::sync::Once = std::sync::Once::new();
            WARNED.call_once(|| {
                tracing::warn!(
                    "Biome id {biome} is not in the biome registry; using plains' climate (logged once)"
                );
            });
            PLAINS
        })
}

/// `TemperatureModifier.FROZEN.modifyTemperature(pos, base)`: 0.2 inside the ice patches at
/// column (`x`, `z`), else `base`.
pub fn frozen_modifier(x: i32, z: i32, base: f32) -> f32 {
    let (x, z) = (f64::from(x), f64::from(z));
    let large = f64::from(noise::frozen_temperature_noise().get(x * 0.05, z * 0.05) * 7.0);
    let edge = f64::from(noise::biome_info_noise().get(x * 0.2, z * 0.2));
    if large + edge < 0.3 {
        let small = f64::from(noise::biome_info_noise().get(x * 0.09, z * 0.09));
        if small < 0.8 {
            return ICE_PATCH_TEMPERATURE;
        }
    }
    base
}

/// `Biome.getHeightAdjustedTemperature(pos, seaLevel)` of a biome with `climate`.
#[allow(
    clippy::cast_precision_loss,
    reason = "Java's int-to-float promotions, the same rounding"
)]
pub fn height_adjusted_temperature(climate: Climate, pos: BlockPos, sea_level: i32) -> f32 {
    let adjusted = match climate.temperature_modifier {
        TemperatureModifier::None => climate.temperature,
        TemperatureModifier::Frozen => frozen_modifier(pos.x, pos.z, climate.temperature),
    };
    let snow_level = sea_level.wrapping_add(17);
    if pos.y <= snow_level {
        return adjusted;
    }
    let sample = noise::temperature_noise()
        .get(f64::from(pos.x as f32 / 8.0), f64::from(pos.z as f32 / 8.0));
    let v = sample * 8.0;
    adjusted - (v + pos.y as f32 - snow_level as f32) * 0.05 / 40.0
}

/// `Biome.getTemperature(pos, seaLevel)`: the biome's temperature at `pos` (frozen modifier,
/// then the height adjustment).
pub fn temperature(biome: u32, pos: BlockPos, sea_level: i32) -> f32 {
    height_adjusted_temperature(climate(biome), pos, sea_level)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn climates_from_the_registry() {
        let plains = climate(biome_id("minecraft:plains").unwrap());
        assert_eq!(plains, PLAINS);
        let frozen = climate(biome_id("minecraft:frozen_ocean").unwrap());
        assert_eq!(frozen.temperature_modifier, TemperatureModifier::Frozen);
        assert!(frozen.has_precipitation);
        let desert = climate(biome_id("minecraft:desert").unwrap());
        assert!(!desert.has_precipitation);
        assert_eq!(desert.temperature.to_bits(), 2.0f32.to_bits());
        // Badlands is id 0 (the noise biome of an unloaded chunk): hot and dry.
        assert!(!climate(0).has_precipitation);
        assert_eq!(climate(u32::MAX), PLAINS);
        let count = plank_data::registry::synced_registry(BIOME_REGISTRY)
            .unwrap()
            .len();
        assert_eq!(climates().len(), count);
    }

    #[test]
    fn height_adjustment_starts_above_sea_level_plus_17() {
        let plains = biome_id("minecraft:plains").unwrap();
        let base = PLAINS.temperature.to_bits();
        assert_eq!(
            temperature(plains, BlockPos::new(0, 80, 0), 63).to_bits(),
            base
        );
        assert_ne!(
            temperature(plains, BlockPos::new(0, 81, 0), 63).to_bits(),
            base
        );
        assert!(temperature(plains, BlockPos::new(0, 300, 0), 63) < 0.8);
        assert_eq!(
            precipitation_at(
                biome_id("minecraft:snowy_plains").unwrap(),
                BlockPos::new(0, 0, 0),
                63
            ),
            Precipitation::Snow
        );
    }
}

#[cfg(test)]
mod warning_tests {
    use std::sync::{Arc, Mutex};

    use plank_data::GameVersion;
    use tracing::field::{Field, Visit};
    use tracing::span;

    /// Keeps the message of every event.
    #[derive(Clone, Default)]
    struct Messages(Arc<Mutex<Vec<String>>>);

    impl Visit for Messages {
        fn record_debug(&mut self, _: &Field, value: &dyn std::fmt::Debug) {
            self.0.lock().expect("messages").push(format!("{value:?}"));
        }
    }

    impl tracing::Subscriber for Messages {
        fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
            true
        }
        fn new_span(&self, _: &span::Attributes<'_>) -> span::Id {
            span::Id::from_u64(1)
        }
        fn record(&self, _: &span::Id, _: &span::Record<'_>) {}
        fn record_follows_from(&self, _: &span::Id, _: &span::Id) {}
        fn event(&self, event: &tracing::Event<'_>) {
            event.record(&mut self.clone());
        }
        fn enter(&self, _: &span::Id) {}
        fn exit(&self, _: &span::Id) {}
    }

    #[test]
    fn no_warning_about_a_biome_the_running_version_does_not_have() {
        plank_mojang::testing::install_registries().expect("official server jar");
        for version in [GameVersion::V26_3, GameVersion::V26_4] {
            let messages = Messages::default();
            tracing::subscriber::with_default(messages.clone(), || {
                plank_data::game_data::with_version(version, || {
                    assert!(!super::climates().is_empty());
                });
            });
            let messages = messages.0.lock().expect("messages");
            assert!(
                !messages.iter().any(|m| m.contains("readable climate")),
                "{version:?}: {messages:?}"
            );
        }
    }
}
