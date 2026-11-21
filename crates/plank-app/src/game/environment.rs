//! The rules' per-tick environment snapshot (M9b design D4, D41): once per tick, after the
//! clocks and the weather (step 1) and before any phase reads it, the level's facts in
//! [`plank_game::world::Environment`] are refreshed, so every phase of a tick sees one value.
//! The dimension's facts are refreshed with every view instead (`block_world`).
//!
//! W0 skeleton: the weather, the difficulty, the sea level and the biome zoom seed; the
//! environment attributes (sky darkening, sun angle, eyeblossoms, turtle eggs) keep their
//! defaults until package TS evaluates them.

use plank_game::world::Environment;

use super::ServerState;
use super::player::hashed_seed;

impl ServerState {
    /// Refreshes the level's facts in the rules' environment snapshot (see the module
    /// documentation).
    pub(super) fn refresh_environment(&mut self) {
        let dimension = self.world.chunks.dimension();
        // `Level.canHaveWeather`: sky light and no ceiling.
        let weather_dimension = dimension.has_skylight && !dimension.has_ceiling;
        let weather = self.world.level_state.weather();
        let (rain_level, thunder_level) = if weather_dimension {
            (weather.rain_level(), weather.thunder_level())
        } else {
            (0.0, 0.0)
        };
        let raining = weather_dimension && weather.is_raining();
        let thundering = weather_dimension && weather.is_thundering();
        let difficulty = i32::from(self.world.level_state.difficulty().id());
        let sea_level = self.world.generator().sea_level();
        let biome_zoom_seed = hashed_seed(self.world.level_state.seed());
        let environment: &mut Environment = &mut self.block_changes.context.environment;
        environment.raining = raining;
        environment.thundering = thundering;
        environment.rain_level = rain_level;
        environment.thunder_level = thunder_level;
        environment.difficulty = difficulty;
        environment.sea_level = sea_level;
        environment.biome_zoom_seed = biome_zoom_seed;
    }
}

#[cfg(test)]
mod tests {
    use plank_game::world::BlockWorld;
    use plank_ports::{SpawnPoint, WeatherSnapshot, WorldInfo};
    use plank_types::{BlockPos, Difficulty};

    use super::super::tests::state_with;
    use super::*;

    /// The skeleton copies the weather (a world saved while thundering starts at full levels),
    /// the difficulty, the generator's sea level and the hashed seed, and a view keeps them.
    #[test]
    fn environment_skeleton_copies_weather_and_level_facts() {
        let mut info = WorldInfo::transient(
            "world",
            5,
            SpawnPoint {
                pos: BlockPos::new(0, -60, 0),
                yaw: 0.0,
                pitch: 0.0,
            },
            Difficulty::Hard,
            false,
        );
        info.weather = WeatherSnapshot {
            raining: true,
            thundering: true,
            rain_time: 1000,
            thunder_time: 1000,
            ..WeatherSnapshot::default()
        };
        let (mut state, _storage, _channel) = state_with(2, |_| {}, info);
        state.refresh_environment();
        let environment = state.level_blocks().context_ref().environment;
        assert!(environment.raining && environment.thundering);
        assert_eq!(
            (environment.rain_level, environment.thunder_level),
            (1.0, 1.0)
        );
        assert_eq!(environment.difficulty, 3);
        assert_eq!(environment.sea_level, 63);
        assert_eq!(environment.biome_zoom_seed, hashed_seed(5));
        // Not yet evaluated (package TS).
        assert_eq!(environment.sky_darken, 0);
    }
}
