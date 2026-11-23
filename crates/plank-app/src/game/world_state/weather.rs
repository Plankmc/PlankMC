//! The overworld's weather (vanilla `WeatherData` plus the rain and thunder levels of
//! `ServerLevel`).
//!
//! The saved part is the cycle: forced clear time, the rain and thunder timers and the two
//! flags. The levels (0 to 1) only exist while the server runs: they move by 0.01 per tick
//! towards the flags, and their changes are what clients see (`game_event` 1, 2, 7 and 8).
//! The whole cycle runs only while the game runs normally (not frozen by `/tick`); the timers
//! advance only while the `advance_weather` rule is on (`ServerLevel.advanceWeatherCycle`).

use std::time::{SystemTime, UNIX_EPOCH};

use plank_ports::WeatherSnapshot;
use plank_protocol::packets::play::{GameEvent, game_event};

/// `ServerLevel.RAIN_DELAY`: ticks of clear weather before rain (also `/weather clear`).
pub(crate) const RAIN_DELAY: (i32, i32) = (12_000, 180_000);
/// `ServerLevel.RAIN_DURATION`: ticks of rain (also `/weather rain`).
pub(crate) const RAIN_DURATION: (i32, i32) = (12_000, 24_000);
/// `ServerLevel.THUNDER_DELAY`: ticks before a thunderstorm.
pub(crate) const THUNDER_DELAY: (i32, i32) = (12_000, 180_000);
/// `ServerLevel.THUNDER_DURATION`: ticks of thunder (also `/weather thunder`).
pub(crate) const THUNDER_DURATION: (i32, i32) = (3_600, 15_600);

/// The weather state.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Weather {
    data: WeatherSnapshot,
    rain_level: f32,
    old_rain_level: f32,
    thunder_level: f32,
    old_thunder_level: f32,
    rng: SplitMix64,
}

impl Weather {
    /// The weather of an opened world (`ServerLevel.prepareWeather`): a world saved while
    /// raining starts with full rain (and full thunder when thundering).
    pub fn new(data: WeatherSnapshot) -> Self {
        let seed = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| {
            u64::from(d.subsec_nanos()) ^ d.as_secs().rotate_left(32)
        });
        Self::with_seed(data, seed)
    }

    /// Like [`Weather::new`] with a fixed random seed (tests).
    pub fn with_seed(data: WeatherSnapshot, seed: u64) -> Self {
        let rain_level = if data.raining { 1.0 } else { 0.0 };
        let thunder_level = if data.raining && data.thundering {
            1.0
        } else {
            0.0
        };
        Self {
            data,
            rain_level,
            old_rain_level: rain_level,
            thunder_level,
            old_thunder_level: thunder_level,
            rng: SplitMix64(seed),
        }
    }

    /// The saved part.
    pub fn snapshot(&self) -> WeatherSnapshot {
        self.data
    }

    /// The rain level (`getRainLevel(1)`: `Mth.lerp(1, old, current)`), 0 to 1.
    pub fn rain_level(&self) -> f32 {
        lerp_full(self.old_rain_level, self.rain_level)
    }

    /// The thunder level as clients see it (`getThunderLevel(1)`: thunder times rain).
    pub fn thunder_level(&self) -> f32 {
        lerp_full(self.old_thunder_level, self.thunder_level) * self.rain_level()
    }

    /// `Level.isRaining`: the rain level is above 0.2 (compared as a double, like Java).
    pub fn is_raining(&self) -> bool {
        f64::from(self.rain_level()) > 0.2
    }

    /// `Level.isThundering`: the thunder level is above 0.9.
    pub fn is_thundering(&self) -> bool {
        f64::from(self.thunder_level()) > 0.9
    }

    /// One weather tick (`ServerLevel.advanceWeatherCycle`); the events to send to every
    /// player, in vanilla's order.
    pub fn tick(&mut self, advance_weather: bool) -> Vec<GameEvent> {
        let was_raining = self.is_raining();
        if advance_weather {
            self.advance_timers();
        }
        self.old_thunder_level = self.thunder_level;
        self.thunder_level = step_level(self.thunder_level, self.data.thundering);
        self.old_rain_level = self.rain_level;
        self.rain_level = step_level(self.rain_level, self.data.raining);

        let mut events = Vec::new();
        #[allow(clippy::float_cmp, reason = "vanilla compares the levels exactly")]
        {
            if self.old_rain_level != self.rain_level {
                events.push(event(game_event::RAIN_LEVEL_CHANGE, self.rain_level));
            }
            if self.old_thunder_level != self.thunder_level {
                events.push(event(game_event::THUNDER_LEVEL_CHANGE, self.thunder_level));
            }
        }
        if was_raining != self.is_raining() {
            let kind = if was_raining {
                game_event::STOP_RAINING
            } else {
                game_event::START_RAINING
            };
            events.push(event(kind, 0.0));
            events.push(event(game_event::RAIN_LEVEL_CHANGE, self.rain_level));
            events.push(event(game_event::THUNDER_LEVEL_CHANGE, self.thunder_level));
        }
        events
    }

    fn advance_timers(&mut self) {
        let WeatherSnapshot {
            mut clear_weather_time,
            mut rain_time,
            mut thunder_time,
            mut raining,
            mut thundering,
        } = self.data;
        if clear_weather_time > 0 {
            clear_weather_time -= 1;
            thunder_time = i32::from(!thundering);
            rain_time = i32::from(!raining);
            thundering = false;
            raining = false;
        } else {
            if thunder_time > 0 {
                thunder_time -= 1;
                if thunder_time == 0 {
                    thundering = !thundering;
                }
            } else if thundering {
                thunder_time = self.sample(THUNDER_DURATION);
            } else {
                thunder_time = self.sample(THUNDER_DELAY);
            }
            if rain_time > 0 {
                rain_time -= 1;
                if rain_time == 0 {
                    raining = !raining;
                }
            } else if raining {
                rain_time = self.sample(RAIN_DURATION);
            } else {
                rain_time = self.sample(RAIN_DELAY);
            }
        }
        self.data = WeatherSnapshot {
            clear_weather_time,
            rain_time,
            thunder_time,
            raining,
            thundering,
        };
    }

    /// `MinecraftServer.setWeatherParameters`: the thunder timer takes the rain time.
    pub fn set_parameters(
        &mut self,
        clear_time: i32,
        rain_time: i32,
        raining: bool,
        thundering: bool,
    ) {
        self.data = WeatherSnapshot {
            clear_weather_time: clear_time,
            rain_time,
            thunder_time: rain_time,
            raining,
            thundering,
        };
    }

    /// `/weather clear [duration]`: clear for `duration` ticks, or a random
    /// [`RAIN_DELAY`]. Returns the duration used.
    pub fn set_clear(&mut self, duration: Option<i32>) -> i32 {
        let duration = duration.unwrap_or_else(|| self.sample(RAIN_DELAY));
        self.set_parameters(duration, 0, false, false);
        duration
    }

    /// `/weather rain [duration]`: rain for `duration` ticks, or a random
    /// [`RAIN_DURATION`]. Returns the duration used.
    pub fn set_rain(&mut self, duration: Option<i32>) -> i32 {
        let duration = duration.unwrap_or_else(|| self.sample(RAIN_DURATION));
        self.set_parameters(0, duration, true, false);
        duration
    }

    /// `/weather thunder [duration]`: a thunderstorm for `duration` ticks, or a random
    /// [`THUNDER_DURATION`]. Returns the duration used.
    pub fn set_thunder(&mut self, duration: Option<i32>) -> i32 {
        let duration = duration.unwrap_or_else(|| self.sample(THUNDER_DURATION));
        self.set_parameters(0, duration, true, true);
        duration
    }

    /// `ServerLevel.resetWeatherCycle` (everyone slept through the rain).
    pub fn reset_cycle(&mut self) {
        self.data.rain_time = 0;
        self.data.raining = false;
        self.data.thunder_time = 0;
        self.data.thundering = false;
    }

    /// The weather part of `PlayerList.sendLevelInfo`: when it rains, start raining and both
    /// levels.
    pub fn join_events(&self) -> Vec<GameEvent> {
        if !self.is_raining() {
            return Vec::new();
        }
        vec![
            event(game_event::START_RAINING, 0.0),
            event(game_event::RAIN_LEVEL_CHANGE, self.rain_level()),
            event(game_event::THUNDER_LEVEL_CHANGE, self.thunder_level()),
        ]
    }

    /// The weather part of Paper's `sendLevelInfo` at a respawn (`CraftBukkit`'s player
    /// weather): clear sends the stop-raining event and both levels (from the sentinel `-1`, so
    /// always); downfall sends the start-raining event, then each level that differs from its
    /// negation (a non-zero level) (M10 design D32).
    pub fn respawn_events(&self) -> Vec<GameEvent> {
        let (rain, thunder) = (self.rain_level, self.thunder_level);
        if self.is_raining() {
            let mut events = vec![event(game_event::START_RAINING, 0.0)];
            #[allow(clippy::float_cmp, reason = "Java's `!=` on the raw levels")]
            {
                if -rain != rain {
                    events.push(event(game_event::RAIN_LEVEL_CHANGE, rain));
                }
                if -thunder != thunder {
                    events.push(event(game_event::THUNDER_LEVEL_CHANGE, thunder));
                }
            }
            events
        } else {
            vec![
                event(game_event::STOP_RAINING, 0.0),
                event(game_event::RAIN_LEVEL_CHANGE, rain),
                event(game_event::THUNDER_LEVEL_CHANGE, thunder),
            ]
        }
    }

    /// `UniformInt.of(min, max).sample`: uniform in `min..=max`.
    fn sample(&mut self, (min, max): (i32, i32)) -> i32 {
        let span = u64::from((max - min).unsigned_abs()) + 1;
        let offset = i32::try_from(self.rng.next() % span).unwrap_or(0);
        min + offset
    }
}

/// `Mth.lerp(1.0F, old, current)`, in float like Java (not always exactly `current`).
fn lerp_full(old: f32, current: f32) -> f32 {
    old + (current - old)
}

/// A level moving 0.01 per tick towards on (1) or off (0), clamped like `Mth.clamp`.
fn step_level(level: f32, on: bool) -> f32 {
    let moved = if on { level + 0.01 } else { level - 0.01 };
    moved.clamp(0.0, 1.0)
}

fn event(event: u8, param: f32) -> GameEvent {
    GameEvent { event, param }
}

/// A small non-cryptographic generator for the weather's random durations (vanilla uses the
/// level's random; the exact sequence is not observable beyond its range).
#[derive(Debug, Clone, PartialEq)]
struct SplitMix64(u64);

impl SplitMix64 {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // levels are compared bit-exactly against Java float arithmetic
mod tests {
    use super::*;

    fn clear() -> Weather {
        Weather::with_seed(WeatherSnapshot::default(), 7)
    }

    #[test]
    fn a_world_saved_while_raining_starts_at_full_rain() {
        let raining = WeatherSnapshot {
            raining: true,
            thundering: true,
            ..WeatherSnapshot::default()
        };
        let weather = Weather::with_seed(raining, 1);
        assert!(weather.is_raining());
        assert!(weather.is_thundering());
        assert_eq!(weather.join_events().len(), 3);
        // Thundering without rain stays at 0.
        let dry = WeatherSnapshot {
            thundering: true,
            ..WeatherSnapshot::default()
        };
        assert_eq!(Weather::with_seed(dry, 1).thunder_level(), 0.0);
        assert!(clear().join_events().is_empty());
    }

    #[test]
    fn empty_timers_are_sampled_in_vanilla_ranges() {
        for seed in 0..200 {
            let mut weather = Weather::with_seed(WeatherSnapshot::default(), seed);
            assert!(weather.tick(true).is_empty());
            let data = weather.snapshot();
            assert!((RAIN_DELAY.0..=RAIN_DELAY.1).contains(&data.rain_time));
            assert!((THUNDER_DELAY.0..=THUNDER_DELAY.1).contains(&data.thunder_time));
            assert!(!data.raining && !data.thundering);
        }
        let mut raining = Weather::with_seed(
            WeatherSnapshot {
                raining: true,
                thundering: true,
                ..WeatherSnapshot::default()
            },
            3,
        );
        raining.tick(true);
        let data = raining.snapshot();
        assert!((RAIN_DURATION.0..=RAIN_DURATION.1).contains(&data.rain_time));
        assert!((THUNDER_DURATION.0..=THUNDER_DURATION.1).contains(&data.thunder_time));
    }

    #[test]
    fn rain_starts_when_its_timer_runs_out_and_levels_ramp() {
        let mut weather = Weather::with_seed(
            WeatherSnapshot {
                rain_time: 2,
                thunder_time: 1000,
                ..WeatherSnapshot::default()
            },
            7,
        );
        assert!(weather.tick(true).is_empty());
        assert!(!weather.snapshot().raining);
        // The timer reaches 0: raining flips, and the level starts moving at once.
        let events = weather.tick(true);
        assert!(weather.snapshot().raining);
        assert_eq!(
            events,
            [event(game_event::RAIN_LEVEL_CHANGE, 0.01)],
            "the thunder level stays at 0"
        );
        // Float steps of 0.01 pass 0.2 (compared as a double) on the 20th step: 20 * 0.01f
        // accumulates to slightly more than 0.2, in Java as here (IEEE binary32).
        let mut steps = 1;
        let mut start = Vec::new();
        while !weather.is_raining() {
            start = weather.tick(true);
            steps += 1;
        }
        assert_eq!(steps, 20);
        // The changes carry the raw level (`rainLevel`, not the interpolated one).
        let level = start[0].param;
        assert!(level > 0.2 && level < 0.22, "{level}");
        assert_eq!(
            start,
            [
                event(game_event::RAIN_LEVEL_CHANGE, level),
                event(game_event::START_RAINING, 0.0),
                event(game_event::RAIN_LEVEL_CHANGE, level),
                event(game_event::THUNDER_LEVEL_CHANGE, 0.0),
            ]
        );
    }

    #[test]
    fn forced_clear_weather_stops_rain_and_holds_the_timers() {
        let mut weather = Weather::with_seed(
            WeatherSnapshot {
                raining: true,
                rain_time: 500,
                ..WeatherSnapshot::default()
            },
            9,
        );
        assert_eq!(weather.set_clear(Some(100)), 100);
        let mut events = Vec::new();
        for _ in 0..100 {
            events.extend(weather.tick(true));
        }
        let data = weather.snapshot();
        assert_eq!(data.clear_weather_time, 0);
        // While clear is forced the timers are held at 1 when the flag is off.
        assert_eq!((data.rain_time, data.thunder_time), (1, 1));
        assert!(!weather.is_raining());
        assert!(events.contains(&event(game_event::STOP_RAINING, 0.0)));
        // 1.0 minus 100 float steps of 0.01 leaves a residue, as in Java.
        assert!(weather.rain_level() < 0.000_001);
        // The held rain timer of 1 runs out on the next tick: rain starts again, as in vanilla.
        weather.tick(true);
        assert!(weather.snapshot().raining);
    }

    #[test]
    fn commands_set_the_parameters_like_vanilla() {
        let mut weather = clear();
        assert_eq!(weather.set_thunder(Some(600)), 600);
        assert_eq!(
            weather.snapshot(),
            WeatherSnapshot {
                clear_weather_time: 0,
                rain_time: 600,
                thunder_time: 600,
                raining: true,
                thundering: true
            }
        );
        let rain = weather.set_rain(None);
        assert!((RAIN_DURATION.0..=RAIN_DURATION.1).contains(&rain));
        assert!(!weather.snapshot().thundering);
        let clear_for = weather.set_clear(None);
        assert!((RAIN_DELAY.0..=RAIN_DELAY.1).contains(&clear_for));
        assert_eq!(weather.snapshot().rain_time, 0);
        weather.set_parameters(5, 6, true, true);
        weather.reset_cycle();
        assert_eq!(
            weather.snapshot(),
            WeatherSnapshot {
                clear_weather_time: 5,
                ..WeatherSnapshot::default()
            }
        );
    }

    #[test]
    fn advance_weather_off_holds_the_timers_but_levels_follow_the_flags() {
        let mut weather = clear();
        weather.set_rain(Some(10));
        for _ in 0..30 {
            weather.tick(false);
        }
        assert_eq!(weather.snapshot().rain_time, 10);
        assert!(weather.is_raining());
        assert!(!weather.is_thundering());
    }
}
