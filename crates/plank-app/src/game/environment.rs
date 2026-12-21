//! The rules' per-tick environment snapshot (M9b design D4, D41): once per tick, after the
//! clocks and the weather (steps 1–4) and before any phase reads it, the level's facts in
//! [`plank_game::world::Environment`] are refreshed, so every phase of a tick sees one value.
//! The dimension's facts are refreshed with every view instead (`block_world`), and so is the
//! difficulty, like the game rules.
//!
//! The snapshot holds the weather (raining and thundering flags, the rain level and the thunder
//! level times the rain level, all zero where the dimension cannot have weather), the
//! difficulty, the generator's sea level, the hashed seed of the biome zoom and the
//! environment attributes the rules read for the whole level
//! ([`plank_game::environment::attributes::level_attributes`]): the sky darkening, the sun
//! angle, whether eyeblossoms are open and the turtle egg hatch chance, from the dimension's
//! timelines at their clocks' ticks and the weather levels.
//!
//! Vanilla ticks the clocks before the levels and computes the darkening after the weather step
//! (S9: a block-entity update in tick T reads tick T's clock and weather levels), and computes
//! it on frozen ticks too, so a `/time set` or `/weather` between frozen steps reaches the rules
//! at the next tick: the refresh runs every tick, frozen or not.

use plank_game::environment::attributes::{self, WeatherLevels};
use plank_game::environment::biome_zoom::hashed_seed;
use plank_game::world::Environment;

use plank_game::loot::random::RandomSequences;

use super::ServerState;

/// The overworld clock (`getOverworldClockTime`: the day time of every level).
const OVERWORLD_CLOCK: &str = "minecraft:overworld";
/// The sunburn attribute (`gameplay/monsters_burn`).
const MONSTERS_BURN: &str = "minecraft:gameplay/monsters_burn";
/// The zombification attribute (`gameplay/piglins_zombify`, M11c1 HG).
const PIGLINS_ZOMBIFY: &str = "minecraft:gameplay/piglins_zombify";
/// The creaking activation attribute (`gameplay/creaking_active`, M11c2 CK).
const CREAKING_ACTIVE: &str = "minecraft:gameplay/creaking_active";
/// The nether portal piglin attribute (`gameplay/nether_portal_spawns_piglin`).
const NETHER_PORTAL_SPAWNS_PIGLIN: &str = "minecraft:gameplay/nether_portal_spawns_piglin";
/// `DimensionType.MOON_BRIGHTNESS_PER_PHASE`.
const MOON_BRIGHTNESS_PER_PHASE: [f32; 8] = [1.0, 0.75, 0.5, 0.25, 0.0, 0.25, 0.5, 0.75];

/// `getMoonBrightness`: the brightness of the `visual/moon_phase` attribute, which only the
/// `minecraft:moon` timeline moves (one phase per day of the overworld clock); a level
/// without it keeps the default full moon.
fn moon_brightness(dimension: Option<&attributes::Dimension>, day_time: i64) -> f32 {
    let moving = dimension.is_some_and(|d| d.timelines.iter().any(|t| t.id == "minecraft:moon"));
    if !moving {
        return MOON_BRIGHTNESS_PER_PHASE[0];
    }
    let phase = usize::try_from(day_time.div_euclid(24_000).rem_euclid(8)).unwrap_or(0);
    MOON_BRIGHTNESS_PER_PHASE[phase]
}

impl ServerState {
    /// Refreshes the level's facts in the rules' environment snapshot (see the module
    /// documentation).
    pub(super) fn refresh_environment(&mut self) {
        let dimension = attributes::dimension(self.world.chunks.dimension().name);
        let weather_dimension = dimension.is_some_and(attributes::Dimension::can_have_weather);
        let level = &self.world.level_state;
        let weather = level.weather();
        let levels = if weather_dimension {
            WeatherLevels {
                rain_level: weather.rain_level(),
                thunder_level: weather.thunder_level(),
            }
        } else {
            WeatherLevels::default()
        };
        let raining = weather_dimension && weather.is_raining();
        let thundering = weather_dimension && weather.is_thundering();
        let clock_ticks = |clock: &str| level.clock(clock).map_or(0, |c| c.total_ticks);
        let values = attributes::level_attributes(dimension, &clock_ticks, levels);
        let difficulty = i32::from(level.difficulty().id());
        let biome_zoom_seed = hashed_seed(level.seed());
        let sea_level = self.world.generator().sea_level();
        let environment: &mut Environment = &mut self.block_changes.context.environment;
        environment.level_id = self.world.name();
        environment.raining = raining;
        environment.thundering = thundering;
        environment.rain_level = levels.rain_level;
        environment.thunder_level = levels.thunder_level;
        environment.difficulty = difficulty;
        environment.sea_level = sea_level;
        environment.biome_zoom_seed = biome_zoom_seed;
        environment.sky_darken = values.sky_darken;
        environment.sun_angle = values.sun_angle;
        environment.eyeblossom_open = values.eyeblossom_open;
        environment.turtle_egg_hatch_chance = values.turtle_egg_hatch_chance;
        // M11a (design D9, D10): the local difficulty's day time and moon, and sunburn.
        let day_time = clock_ticks(OVERWORLD_CLOCK);
        let moon_brightness = moon_brightness(dimension, day_time);
        let monsters_burn = attributes::definition(MONSTERS_BURN).is_some_and(|definition| {
            attributes::dimension_value(dimension, definition, &clock_ticks, levels).as_bool(false)
        });
        let piglins_zombify = attributes::definition(PIGLINS_ZOMBIFY).is_none_or(|definition| {
            attributes::dimension_value(dimension, definition, &clock_ticks, levels).as_bool(true)
        });
        let creaking_active = attributes::definition(CREAKING_ACTIVE).is_some_and(|definition| {
            attributes::dimension_value(dimension, definition, &clock_ticks, levels).as_bool(false)
        });
        let nether_portal_spawns_piglin = attributes::definition(NETHER_PORTAL_SPAWNS_PIGLIN)
            .is_some_and(|definition| {
                attributes::dimension_value(dimension, definition, &clock_ticks, levels)
                    .as_bool(false)
            });
        let world_seed = level.seed();
        let environment: &mut Environment = &mut self.block_changes.context.environment;
        environment.day_time = day_time;
        environment.moon_brightness = moon_brightness;
        environment.monsters_burn = monsters_burn;
        environment.piglins_zombify = piglins_zombify;
        environment.creaking_active = creaking_active;
        environment.nether_portal_spawns_piglin = nether_portal_spawns_piglin;
        environment.nether_ceiling_void_damage_height =
            self.settings.nether_ceiling_void_damage_height;
        environment.enable_zombie_pigmen_portal_spawns =
            self.settings.enable_zombie_pigmen_portal_spawns;
        environment.nerf_pigmen_from_nether_portals = self.settings.nerf_pigmen_from_nether_portals;
        // M11a (design D6): the entity loot sequences, seeded once with the world seed.
        if !self.entities.loot_sequences_seeded {
            self.entities.loot_sequences_seeded = true;
            self.block_changes.context.loot_sequences = RandomSequences::new(world_seed);
        }
    }

    /// Refreshes the difficulty in the rules' snapshot (with every view, like the game rules:
    /// vanilla reads it live).
    pub(super) fn refresh_difficulty(&mut self) {
        self.block_changes.context.environment.difficulty =
            i32::from(self.world.level_state.difficulty().id());
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // levels are compared bit for bit against vanilla's f32 arithmetic
mod tests {
    use std::time::Instant;

    use plank_game::world::BlockWorld;
    use plank_ports::{SpawnPoint, WeatherSnapshot, WorldInfo};
    use plank_types::{BlockPos, Difficulty};

    use super::super::tests::state_with;
    use super::super::world_state::game_rules::RuleValue;
    use super::*;

    const OVERWORLD: &str = "minecraft:overworld";

    fn world_info(seed: i64, weather: WeatherSnapshot) -> WorldInfo {
        plank_mojang::testing::install_registries().expect("official server jar");
        let mut info = WorldInfo::transient(
            "world",
            seed,
            SpawnPoint {
                pos: BlockPos::new(0, -60, 0),
                yaw: 0.0,
                pitch: 0.0,
                ..Default::default()
            },
            Difficulty::Hard,
            false,
        );
        info.weather = weather;
        info
    }

    /// The snapshot copies the weather (a world saved while thundering starts at full levels),
    /// the difficulty, the generator's sea level, the hashed seed and the attributes, and a view
    /// keeps them.
    #[test]
    fn environment_copies_weather_level_facts_and_attributes() {
        let thundering = WeatherSnapshot {
            raining: true,
            thundering: true,
            rain_time: 1000,
            thunder_time: 1000,
            ..WeatherSnapshot::default()
        };
        let (mut state, _storage, _channel) = state_with(2, |_| {}, world_info(5, thundering));
        assert!(state.set_clock_total_ticks(plank_ports::LevelId::OVERWORLD, OVERWORLD, 6000));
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
        // Noon under full thunder: darkening 5 (S9), the sun at 0°, eyeblossoms closed, the
        // default hatch chance.
        assert_eq!(environment.sky_darken, 5);
        assert_eq!(environment.sun_angle, 0.0);
        assert_eq!(environment.eyeblossom_open, Some(false));
        assert_eq!(environment.turtle_egg_hatch_chance, 0.002);
    }

    /// D4: the snapshot is computed once per tick after the clock and weather steps (a tick's
    /// phases read that tick's clock and rain level), on frozen ticks too, and views between
    /// ticks do not recompute it.
    #[test]
    fn snapshot_after_weather_once_per_tick() {
        let (mut state, _storage, _channel) =
            state_with(2, |_| {}, world_info(0, WeatherSnapshot::default()));
        // S9's edge: the clock reads 12031 in the tick after `time set 12030`, darkening 1.
        assert!(state.set_clock_total_ticks(plank_ports::LevelId::OVERWORLD, OVERWORLD, 12_030));
        state.tick(Instant::now());
        let environment = state.block_changes.context.environment;
        assert_eq!(
            state.clock_total_ticks(plank_ports::LevelId::OVERWORLD, OVERWORLD),
            Some(12_031)
        );
        assert_eq!(environment.sky_darken, 1);
        assert_eq!(environment.rain_level, 0.0);
        assert_eq!(environment.eyeblossom_open, Some(false));
        // Rain starts: the snapshot holds this tick's level, after its weather step.
        state.set_weather_rain(plank_ports::LevelId::OVERWORLD, Some(6000));
        state.tick(Instant::now());
        let environment = state.block_changes.context.environment;
        assert_eq!(environment.rain_level, 0.01);
        assert!(!environment.raining);
        // A command between ticks reaches the rules with the next tick, not with views.
        assert!(state.set_clock_total_ticks(plank_ports::LevelId::OVERWORLD, OVERWORLD, 13_670));
        drop(state.level_blocks());
        assert_eq!(state.block_changes.context.environment.sky_darken, 1);
        // Frozen: neither the clock nor the weather moves, but the snapshot is recomputed.
        state.tick_freeze(true);
        state.tick(Instant::now());
        let environment = state.block_changes.context.environment;
        assert_eq!(
            state.clock_total_ticks(plank_ports::LevelId::OVERWORLD, OVERWORLD),
            Some(13_670)
        );
        assert_eq!(environment.sky_darken, 11);
        assert_eq!(environment.rain_level, 0.01);
        assert!(state.set_clock_total_ticks(plank_ports::LevelId::OVERWORLD, OVERWORLD, 12_600));
        state.tick(Instant::now());
        assert_eq!(
            state.block_changes.context.environment.eyeblossom_open,
            Some(true)
        );
        assert_eq!(
            state.clock_total_ticks(plank_ports::LevelId::OVERWORLD, OVERWORLD),
            Some(12_600)
        );
    }

    /// D4: the game rules (with M9b's three) and the difficulty reach the rules with the next
    /// view, without waiting for a tick; the tick's snapshot carries the difficulty too.
    #[test]
    fn rules_and_difficulty_refreshed() {
        let (mut state, _storage, _channel) =
            state_with(2, |_| {}, world_info(0, WeatherSnapshot::default()));
        let rules = state.level_blocks().context_ref().rules;
        assert_eq!(rules.fire_spread_radius_around_player, 128);
        assert_eq!(rules.max_snow_accumulation_height, 1);
        assert!(rules.spread_vines);
        for (rule, value) in [
            ("fire_spread_radius_around_player", RuleValue::Int(-1)),
            ("max_snow_accumulation_height", RuleValue::Int(8)),
            ("spread_vines", RuleValue::Bool(false)),
        ] {
            state.set_game_rule(rule, value).unwrap();
        }
        let rules = state.level_blocks().context_ref().rules;
        assert_eq!(rules.fire_spread_radius_around_player, -1);
        assert_eq!(rules.max_snow_accumulation_height, 8);
        assert!(!rules.spread_vines);
        assert_eq!(state.level_blocks().context_ref().environment.difficulty, 3);
        assert!(state.set_difficulty(Difficulty::Peaceful, true));
        assert_eq!(state.level_blocks().context_ref().environment.difficulty, 0);
        assert!(state.set_difficulty(Difficulty::Normal, true));
        state.tick(Instant::now());
        assert_eq!(state.block_changes.context.environment.difficulty, 2);
    }
}
