//! The running level's state: seed, spawn, game time, world clocks, game rules, weather and
//! difficulty, and what is saved back to the level data.
//!
//! [`LevelState`] is built from the [`WorldInfo`] storage returned when the world was opened
//! and owns every level value the game loop changes. Storage keeps the raw documents and
//! merges [`LevelState::save_request`] into them (R54), so this type never needs to know
//! about keys it does not own.
//!
//! Clocks follow vanilla's `ServerClockManager` (`ServerClockManager.java:162-170`): each
//! unpaused clock accumulates `rate` into an IEEE `f32` partial tick and moves its whole part
//! into `total_ticks`, only while the `advance_time` game rule is on. The arithmetic is done
//! in `f32` on purpose so long-running clocks drift exactly like Java's.
//!
//! The operations `/time`, `/difficulty` and `/setworldspawn` need live here and return the
//! packet vanilla broadcasts; [`ServerState`](super::ServerState) sends it (see
//! `world_state`).

use plank_data::registry::synced_registry;
use plank_ports::{ClockSnapshot, DifficultySetting, LevelId, LevelSave, SpawnPoint, WorldInfo};
use plank_protocol::packets::play::{
    ChangeDifficulty, ClockState, GameEvent, SetDefaultSpawnPosition, SetTime,
};
use plank_protocol::types::{VarInt, VarLong};
use plank_types::{BlockPos, Difficulty, GameMode, Identifier};

use super::world_state::game_rules::GameRules;
use super::world_state::timelines;
use super::world_state::weather::Weather;

/// The clock registry whose entries the client knows by network id.
const CLOCK_REGISTRY: &str = "minecraft:world_clock";

/// One world clock while the server runs (vanilla `ServerClockInstance`).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ClockInstance {
    /// The clock id, e.g. `minecraft:overworld`.
    pub id: String,
    /// The clock's `minecraft:world_clock` network id; `None` for a stored clock the registry
    /// does not know. Such clocks are kept (and saved back) but never sent to clients.
    pub network_id: Option<u32>,
    /// Whole ticks elapsed.
    pub total_ticks: i64,
    /// The accumulated fraction of a tick.
    pub partial_tick: f32,
    /// Ticks per game tick.
    pub rate: f32,
    /// Whether the clock is paused.
    pub paused: bool,
}

impl ClockInstance {
    fn from_snapshot(snapshot: &ClockSnapshot, network_id: Option<u32>) -> Self {
        Self {
            id: snapshot.id.clone(),
            network_id,
            total_ticks: snapshot.total_ticks,
            partial_tick: snapshot.partial_tick,
            rate: snapshot.rate,
            paused: snapshot.paused,
        }
    }

    /// Advances the clock by one game tick (`ServerClockInstance.tick`).
    fn tick(&mut self) {
        if self.paused {
            return;
        }
        self.partial_tick += self.rate;
        let whole = java_floor(self.partial_tick);
        // Java: `partialTick -= fullTicks` promotes the int to float.
        #[allow(clippy::cast_precision_loss)] // the same int-to-float conversion Java does
        let whole_f = whole as f32;
        self.partial_tick -= whole_f;
        self.total_ticks = self.total_ticks.wrapping_add(i64::from(whole));
    }

    /// The clock's state in `set_time` (`packNetworkState`): rate 0 while paused or while
    /// time does not advance.
    fn network_state(&self, network_id: u32, advance_time: bool) -> ClockState {
        ClockState {
            clock: VarInt(i32::try_from(network_id).unwrap_or(i32::MAX)),
            total_ticks: VarLong(self.total_ticks),
            partial_tick: self.partial_tick,
            rate: if self.paused || !advance_time {
                0.0
            } else {
                self.rate
            },
        }
    }

    fn snapshot(&self) -> ClockSnapshot {
        ClockSnapshot {
            id: self.id.clone(),
            total_ticks: self.total_ticks,
            partial_tick: self.partial_tick,
            rate: self.rate,
            paused: self.paused,
        }
    }
}

/// The overworld's dimension id.
fn overworld_id() -> Identifier {
    Identifier::parse("minecraft:overworld").unwrap_or_else(|_| unreachable!("a valid id"))
}

#[allow(dead_code, reason = "the /time command (M6 W2) calls it")]
/// `TimeCommand.wrapTime`: the command result of a tick count (`ticks % Integer.MAX_VALUE`).
pub(crate) fn wrap_time(ticks: i64) -> i32 {
    i32::try_from(ticks % i64::from(i32::MAX)).unwrap_or_default()
}

#[allow(dead_code, reason = "the /time command (M6 W2) calls it")]
/// The default clock of a dimension type (`DimensionType.defaultClock`), from the registry
/// data; `None` when it has none (`commands.time.no_default_clock`).
pub(crate) fn default_clock(dimension_type: &str) -> Option<String> {
    let entries = plank_data::registry::registry_data("minecraft:dimension_type")?;
    let (_, json) = entries.iter().find(|(id, _)| *id == dimension_type)?;
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    value.get("default_clock")?.as_str().map(str::to_owned)
}

fn qualified(id: &str) -> String {
    if id.contains(':') {
        id.to_owned()
    } else {
        format!("minecraft:{id}")
    }
}

/// Vanilla's `Mth.wrapDegrees(float)`: the angle in [-180, 180).
fn wrap_degrees(degrees: f32) -> f32 {
    let mut wrapped = degrees % 360.0;
    if wrapped >= 180.0 {
        wrapped -= 360.0;
    }
    if wrapped < -180.0 {
        wrapped += 360.0;
    }
    wrapped
}

/// Vanilla's `Mth.floor(float)`: truncate (saturating, NaN to 0, like Java's `(int)` cast),
/// then step down for negative fractions, wrapping like Java's `int` arithmetic.
fn java_floor(value: f32) -> i32 {
    #[allow(clippy::cast_possible_truncation)] // Java's saturating `(int)` cast is the rule
    let truncated = value as i32;
    #[allow(clippy::cast_precision_loss)] // Java compares in float as well
    let below = value < truncated as f32;
    if below {
        truncated.wrapping_sub(1)
    } else {
        truncated
    }
}

#[allow(dead_code, reason = "the /time command (M6 W2) reads it")]
/// The result of moving a clock to a time marker (`ServerClockManager.MoveResult`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MoveResult {
    /// The clock has no such marker (`commands.time.no_time_marker_found`).
    NoTimeMarkerFound,
    /// The clock is already at the marker (`commands.time.set.already_at_time_marker`).
    NotMoved,
    /// The clock moved to the marker's next occurrence.
    Moved,
}

/// The level values the game loop owns while the server runs.
///
/// One `LevelState` per loaded level: game time, clocks, weather and difficulty are the
/// level's own (Paper keeps a clock manager, a `WeatherData`, a game time counter and
/// difficulty settings per level), while the seed, the spawn and the game rules stay the
/// server's shared values (`SharedLevelData`, moved between the levels by
/// `levels::enter_level` and the save).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LevelState {
    seed: i64,
    spawn: SpawnPoint,
    game_time: i64,
    clocks: Vec<ClockInstance>,
    rules: GameRules,
    weather: Weather,
    difficulty: Difficulty,
    difficulty_locked: bool,
    hardcore: bool,
}

/// The values every level of the server shares, taken from one level's state and applied
/// to another's (`DerivedLevelData` in vanilla, the synced copy in Plank).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SharedLevelData {
    seed: i64,
    spawn: SpawnPoint,
    rules: GameRules,
    hardcore: bool,
}

impl LevelState {
    /// The state of an opened world.
    ///
    /// Vanilla creates one clock per registry entry and then loads the stored states into
    /// them, so a clock missing from the stored data starts at its defaults. Stored clocks
    /// the registry does not know follow, in stored order, so the level save hands them back
    /// unchanged. A duplicated stored id keeps its first occurrence.
    #[cfg(test)]
    pub fn new(info: &WorldInfo) -> Self {
        Self::with_values(info, info.game_time, &info.clocks, info.weather)
    }

    /// The state of `level` in `info`: the shared values from the overworld's, the game
    /// time, clocks and weather from the level's own stored values (`game_time_of`,
    /// `clocks_of`, `weather_of`), and the level's own difficulty settings (Paper's
    /// per-level state).
    pub fn for_level(info: &WorldInfo, level: LevelId) -> Self {
        let mut state = Self::with_values(
            info,
            info.game_time_of(level),
            info.clocks_of(level),
            info.weather_of(level),
        );
        if level != LevelId::OVERWORLD
            && let Some(data) = info.levels.iter().find(|data| data.level == level)
        {
            state.difficulty = data.difficulty;
            state.difficulty_locked = data.difficulty_locked;
        }
        state
    }

    /// Builds the state from the shared values of `info` and one level's game time, clocks
    /// and weather.
    fn with_values(
        info: &WorldInfo,
        game_time: i64,
        stored_clocks: &[ClockSnapshot],
        weather: plank_ports::WeatherSnapshot,
    ) -> Self {
        let mut clocks: Vec<ClockInstance> = Vec::new();
        if let Some(registry) = synced_registry(CLOCK_REGISTRY) {
            for network_id in (0..registry.len()).filter_map(|i| u32::try_from(i).ok()) {
                let Some(id) = registry.entry(network_id) else {
                    continue;
                };
                let instance = stored_clocks.iter().find(|c| c.id == id).map_or_else(
                    || ClockInstance::from_snapshot(&ClockSnapshot::new(id), Some(network_id)),
                    |stored| ClockInstance::from_snapshot(stored, Some(network_id)),
                );
                clocks.push(instance);
            }
        }
        for stored in stored_clocks {
            if !clocks.iter().any(|c| c.id == stored.id) {
                clocks.push(ClockInstance::from_snapshot(stored, None));
            }
        }
        Self {
            seed: info.seed,
            spawn: info.spawn,
            game_time,
            clocks,
            rules: GameRules::from_stored(&info.game_rules),
            weather: Weather::new(weather),
            difficulty: info.difficulty,
            difficulty_locked: info.difficulty_locked,
            hardcore: info.hardcore,
        }
    }

    /// The shared values of this level (`SharedLevelData`).
    pub(crate) fn shared(&self) -> SharedLevelData {
        SharedLevelData {
            seed: self.seed,
            spawn: self.spawn,
            rules: self.rules.clone(),
            hardcore: self.hardcore,
        }
    }

    /// Takes the shared values of another level, keeping this level's game time, clocks,
    /// weather and difficulty.
    pub(crate) fn apply_shared(&mut self, shared: &SharedLevelData) {
        self.seed = shared.seed;
        self.spawn = shared.spawn;
        self.rules.clone_from(&shared.rules);
        self.hardcore = shared.hardcore;
    }

    /// One game tick while the game runs normally (the caller skips it while `/tick` freezes
    /// the game): the clocks while `advance_time` is on (`ServerClockManager.tick`), the
    /// weather (`ServerLevel.advanceWeatherCycle`, only in a dimension that can have
    /// weather: `can_have_weather`), then the game time (`ServerLevel.tickTime`). Returns
    /// the weather events to send to this level's players.
    pub fn tick(&mut self, can_have_weather: bool) -> Vec<GameEvent> {
        if self.advance_time() {
            for clock in &mut self.clocks {
                clock.tick();
            }
        }
        let events = if can_have_weather {
            self.weather.tick(self.rules.get_bool("advance_weather"))
        } else {
            Vec::new()
        };
        self.game_time = self.game_time.wrapping_add(1);
        events
    }

    /// The full `SetTime` sync sent on join (`createFullSyncPacket`).
    ///
    /// Clocks are listed in network id order (vanilla uses a hash map, whose order the client
    /// ignores; a fixed order keeps Plank's output reproducible). Clocks the registry does not
    /// know are left out. The rate sent is 0 when the clock is paused or `advance_time` is
    /// off, so the client does not extrapolate time that is not passing
    /// (`ServerClockInstance.packNetworkState`).
    pub fn set_time_packet(&self) -> SetTime {
        let mut synced: Vec<(u32, &ClockInstance)> = self
            .clocks
            .iter()
            .filter_map(|c| c.network_id.map(|id| (id, c)))
            .collect();
        synced.sort_by_key(|(id, _)| *id);
        let advance_time = self.advance_time();
        let clocks = synced
            .into_iter()
            .map(|(id, clock)| clock.network_state(id, advance_time))
            .collect();
        SetTime {
            game_time: self.game_time,
            clocks,
        }
    }

    /// The values to save (R54, R76); `default_mode` becomes `level.dat`'s `GameType`.
    pub fn save_request(&self, default_mode: GameMode) -> LevelSave {
        LevelSave {
            portal_tickets: None,
            forced_chunks: None,
            border: None,
            raids: None,
            scoreboard: None,
            custom_boss_events: None,
            stopwatches: None,
            random_sequences: None,
            wandering_trader: None,
            poi_ticket_repair_done: None,
            initialized: None,
            // The overworld holds the server's level data (M12: `derived_save_request` for
            // the other levels).
            level: LevelId::OVERWORLD,
            game_time: self.game_time,
            clocks: self.clocks.iter().map(ClockInstance::snapshot).collect(),
            default_game_mode: default_mode,
            game_rules: Some(self.rules.to_stored()),
            weather: Some(self.weather.snapshot()),
            difficulty: Some(DifficultySetting {
                difficulty: self.difficulty,
                locked: self.difficulty_locked,
            }),
            spawn: Some(self.spawn),
            end_fight: None,
            command_storage: None,
        }
    }

    /// The values a level other than the overworld saves (M12): only what Paper keeps per
    /// level goes to storage (the game time and the difficulty settings in the level's
    /// `level_overrides`, its weather in its own `weather` document and its clocks in its
    /// own `world_clocks` document); everything else stays as stored.
    pub fn derived_save_request(&self, level: LevelId, default_mode: GameMode) -> LevelSave {
        LevelSave {
            portal_tickets: None,
            forced_chunks: None,
            border: None,
            raids: None,
            scoreboard: None,
            custom_boss_events: None,
            stopwatches: None,
            random_sequences: None,
            wandering_trader: None,
            poi_ticket_repair_done: None,
            initialized: None,
            level,
            game_time: self.game_time,
            clocks: self.clocks.iter().map(ClockInstance::snapshot).collect(),
            default_game_mode: default_mode,
            game_rules: None,
            weather: Some(self.weather.snapshot()),
            difficulty: Some(DifficultySetting {
                difficulty: self.difficulty,
                locked: self.difficulty_locked,
            }),
            spawn: None,
            end_fight: None,
            command_storage: None,
        }
    }

    /// The game time in ticks.
    pub fn game_time(&self) -> i64 {
        self.game_time
    }

    /// The world seed.
    pub fn seed(&self) -> i64 {
        self.seed
    }

    /// The world spawn.
    pub fn spawn(&self) -> SpawnPoint {
        self.spawn
    }

    /// The world difficulty.
    pub fn difficulty(&self) -> Difficulty {
        self.difficulty
    }

    /// Whether the difficulty is locked.
    pub fn difficulty_locked(&self) -> bool {
        self.difficulty_locked
    }

    /// Whether the world is hardcore.
    pub fn hardcore(&self) -> bool {
        self.hardcore
    }

    /// The `advance_time` game rule.
    pub fn advance_time(&self) -> bool {
        self.rules.get_bool("advance_time")
    }

    /// The game rules.
    pub fn rules(&self) -> &GameRules {
        &self.rules
    }

    /// The game rules, to change (the caller applies `onGameRuleChanged`).
    pub fn rules_mut(&mut self) -> &mut GameRules {
        &mut self.rules
    }

    /// The weather.
    pub fn weather(&self) -> &Weather {
        &self.weather
    }

    /// The weather, to change (`/weather`); clients follow on the next ticks.
    pub fn weather_mut(&mut self) -> &mut Weather {
        &mut self.weather
    }
}

/// The operations of the world commands (`/difficulty`, `/setworldspawn`, `/time`).
#[allow(dead_code, reason = "the world commands (M6 W2) call these")]
impl LevelState {
    // --- difficulty and spawn -----------------------------------------------------------------

    /// The `change_difficulty` packet of the current settings.
    pub fn difficulty_packet(&self) -> ChangeDifficulty {
        ChangeDifficulty {
            difficulty: VarInt(i32::from(self.difficulty.id())),
            locked: self.difficulty_locked,
        }
    }

    /// `MinecraftServer.setDifficulty(difficulty, ignoreLock)`: unless locked (and the lock
    /// is not ignored), sets the difficulty (always hard in hardcore) and returns the packet
    /// to send to every player (sent even when the value did not change).
    pub fn set_difficulty(
        &mut self,
        difficulty: Difficulty,
        ignore_lock: bool,
    ) -> Option<ChangeDifficulty> {
        if !ignore_lock && self.difficulty_locked {
            return None;
        }
        self.difficulty = if self.hardcore {
            Difficulty::Hard
        } else {
            difficulty
        };
        Some(self.difficulty_packet())
    }

    /// `MinecraftServer.setDifficultyLocked`; returns the packet to send to every player.
    pub fn set_difficulty_locked(&mut self, locked: bool) -> ChangeDifficulty {
        self.difficulty_locked = locked;
        self.difficulty_packet()
    }

    /// `ServerLevel.setRespawnData` of `level`: the angles are normalized like
    /// `RespawnData.of` (yaw wrapped to [-180, 180), pitch clamped to [-90, 90]). Returns the
    /// stored spawn and, when it changed, the packet to send to the players of `level`.
    pub fn set_spawn(
        &mut self,
        level: LevelId,
        pos: BlockPos,
        yaw: f32,
        pitch: f32,
    ) -> (SpawnPoint, Option<SetDefaultSpawnPosition>) {
        let spawn = SpawnPoint {
            level,
            pos,
            yaw: wrap_degrees(yaw),
            pitch: pitch.clamp(-90.0, 90.0),
        };
        if spawn == self.spawn {
            return (spawn, None);
        }
        self.spawn = spawn;
        (spawn, Some(self.spawn_packet()))
    }

    /// The `set_default_spawn_position` packet of the world spawn.
    pub fn spawn_packet(&self) -> SetDefaultSpawnPosition {
        SetDefaultSpawnPosition {
            dimension: self
                .spawn
                .level
                .name()
                .and_then(|name| Identifier::parse(name).ok())
                .unwrap_or_else(overworld_id),
            pos: self.spawn.pos,
            yaw: self.spawn.yaw,
            pitch: self.spawn.pitch,
        }
    }

    // --- clocks (`/time`) ---------------------------------------------------------------------

    /// A registry clock by id (`minecraft:` optional); stored clocks the registry does not
    /// know cannot be named.
    pub fn clock(&self, id: &str) -> Option<&ClockInstance> {
        let id = qualified(id);
        self.clocks
            .iter()
            .find(|c| c.network_id.is_some() && c.id == id)
    }

    /// The ids of the registry clocks, in network order (the `world_clock` argument).
    pub fn clock_ids(&self) -> Vec<&str> {
        self.clocks
            .iter()
            .filter(|c| c.network_id.is_some())
            .map(|c| c.id.as_str())
            .collect()
    }

    /// `ServerClockManager.setTotalTicks`: the partial tick resets. Returns the `set_time`
    /// update for every player, `None` for an unknown clock.
    pub fn set_clock_total_ticks(&mut self, clock: &str, total_ticks: i64) -> Option<SetTime> {
        self.modify_clock(clock, |c| {
            c.total_ticks = total_ticks;
            c.partial_tick = 0.0;
        })
    }

    /// `ServerClockManager.addTicks`: never below 0. Returns the update.
    pub fn add_clock_ticks(&mut self, clock: &str, ticks: i32) -> Option<SetTime> {
        self.modify_clock(clock, |c| {
            c.total_ticks = c.total_ticks.wrapping_add(i64::from(ticks)).max(0);
        })
    }

    /// `ServerClockManager.moveToTimeMarker`: to the marker's next occurrence (partial tick
    /// reset). The update is returned whatever the result, as vanilla broadcasts it.
    pub fn move_clock_to_time_marker(
        &mut self,
        clock: &str,
        marker: &str,
    ) -> Option<(MoveResult, SetTime)> {
        let id = self.clock(clock)?.id.clone();
        let marker = timelines::time_marker(&id, marker);
        let mut result = MoveResult::NoTimeMarkerFound;
        let update = self.modify_clock(&id, |c| {
            result = match marker {
                None => MoveResult::NoTimeMarkerFound,
                Some(marker) if marker.occurs_at(c.total_ticks) => MoveResult::NotMoved,
                Some(marker) => {
                    c.total_ticks = marker.resolve_time_to_move_to(c.total_ticks);
                    c.partial_tick = 0.0;
                    MoveResult::Moved
                }
            };
        })?;
        Some((result, update))
    }

    /// `ServerClockManager.setPaused`. Returns the update.
    pub fn set_clock_paused(&mut self, clock: &str, paused: bool) -> Option<SetTime> {
        self.modify_clock(clock, |c| c.paused = paused)
    }

    /// `ServerClockManager.setRate`. Returns the update.
    pub fn set_clock_rate(&mut self, clock: &str, rate: f32) -> Option<SetTime> {
        self.modify_clock(clock, |c| c.rate = rate)
    }

    /// `/time query <timeline>`: the clock's tick within the timeline's period
    /// (`Timeline.getCurrentTicks`); `None` for an unknown timeline or clock.
    pub fn timeline_ticks(&self, timeline: &str) -> Option<i64> {
        let timeline = timelines::timeline(timeline)?;
        Some(timeline.current_ticks(self.clock(&timeline.clock)?.total_ticks))
    }

    /// `/time query <timeline> repetition`: completed periods (`getPeriodCount`).
    pub fn timeline_repetitions(&self, timeline: &str) -> Option<i32> {
        let timeline = timelines::timeline(timeline)?;
        Some(timeline.period_count(self.clock(&timeline.clock)?.total_ticks))
    }

    /// `ServerClockManager.modifyClock`: changes one clock and returns the `set_time` packet
    /// carrying only that clock.
    fn modify_clock(
        &mut self,
        clock: &str,
        action: impl FnOnce(&mut ClockInstance),
    ) -> Option<SetTime> {
        let id = qualified(clock);
        let advance_time = self.advance_time();
        let instance = self
            .clocks
            .iter_mut()
            .find(|c| c.network_id.is_some() && c.id == id)?;
        action(instance);
        let network_id = instance.network_id?;
        Some(SetTime {
            game_time: self.game_time,
            clocks: vec![instance.network_state(network_id, advance_time)],
        })
    }

    /// The clocks: registry clocks in network id order, then unknown stored clocks
    /// (inspected by tests; the game reads them through the packet and the save request).
    #[cfg(test)]
    pub fn clocks(&self) -> &[ClockInstance] {
        &self.clocks
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // clock values are compared bit-exactly against Java
mod tests {
    use super::*;
    use plank_types::BlockPos;

    fn info(clocks: Vec<ClockSnapshot>, advance_time: bool) -> WorldInfo {
        plank_mojang::testing::install_registries().expect("official server jar");
        let spawn = SpawnPoint {
            pos: BlockPos::new(8, -60, -8),
            yaw: 90.0,
            pitch: 0.0,
            ..Default::default()
        };
        let mut info = WorldInfo::transient("world", 1234, spawn, Difficulty::Hard, false);
        info.clocks = clocks;
        info.game_rules = vec![(
            "advance_time".to_owned(),
            plank_ports::GameRuleSetting::Bool(advance_time),
        )];
        info.game_time = 100;
        info
    }

    fn clock(id: &str, total: i64, partial: f32, rate: f32, paused: bool) -> ClockSnapshot {
        ClockSnapshot {
            id: id.to_owned(),
            total_ticks: total,
            partial_tick: partial,
            rate,
            paused,
        }
    }

    fn find<'a>(state: &'a LevelState, id: &str) -> &'a ClockInstance {
        state.clocks().iter().find(|c| c.id == id).unwrap()
    }

    #[test]
    fn new_takes_world_values_and_registry_clocks() {
        let mut world = info(vec![clock("minecraft:the_end", 5, 0.0, 1.0, false)], true);
        world.difficulty_locked = true;
        world.hardcore = true;
        let state = LevelState::new(&world);
        assert_eq!(state.seed(), 1234);
        assert_eq!(state.game_time(), 100);
        assert_eq!(state.spawn(), world.spawn);
        assert_eq!(state.difficulty(), Difficulty::Hard);
        assert!(state.difficulty_locked());
        assert!(state.hardcore());
        assert!(state.advance_time());
        // Both registry clocks exist even though only one was stored.
        let ids: Vec<(&str, Option<u32>)> = state
            .clocks()
            .iter()
            .map(|c| (c.id.as_str(), c.network_id))
            .collect();
        assert_eq!(
            ids,
            [
                ("minecraft:overworld", Some(0)),
                ("minecraft:the_end", Some(1))
            ]
        );
        assert_eq!(find(&state, "minecraft:overworld").total_ticks, 0);
        assert_eq!(find(&state, "minecraft:the_end").total_ticks, 5);
    }

    #[test]
    fn unknown_stored_clocks_are_kept_and_saved_but_not_sent() {
        let world = info(
            vec![
                clock("example:moon", 42, 0.5, 2.0, false),
                clock("minecraft:overworld", 9, 0.0, 1.0, false),
            ],
            true,
        );
        let mut state = LevelState::new(&world);
        let moon = find(&state, "example:moon");
        assert_eq!(moon.network_id, None);
        state.tick(true);
        assert_eq!(find(&state, "example:moon").total_ticks, 44);
        let packet = state.set_time_packet();
        assert_eq!(packet.clocks.len(), 2);
        let save = state.save_request(GameMode::Survival);
        let ids: Vec<&str> = save.clocks.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(
            ids,
            ["minecraft:overworld", "minecraft:the_end", "example:moon"]
        );
    }

    #[test]
    fn fractional_rate_matches_java_float_arithmetic() {
        // Expected values from running vanilla's `ServerClockInstance.tick` loop in Java
        // (float partial tick, `Mth.floor`): rate 0.3 for 1000 ticks from zero gives 300
        // ticks and a partial tick of 2.3841858E-5 (bits 0x37c80000), not 0.
        let world = info(vec![clock("minecraft:overworld", 0, 0.0, 0.3, false)], true);
        let mut state = LevelState::new(&world);
        for _ in 0..1000 {
            state.tick(true);
        }
        let overworld = find(&state, "minecraft:overworld");
        assert_eq!(overworld.total_ticks, 300);
        assert_eq!(overworld.partial_tick.to_bits(), 0x37c8_0000);
        assert_eq!(state.game_time(), 1100);
        // The other registry clock ran at the default rate.
        assert_eq!(find(&state, "minecraft:the_end").total_ticks, 1000);
    }

    #[test]
    fn rate_above_one_with_a_starting_fraction_matches_java() {
        // Java: start total 10, partial 0.25, rate 1.7, 333 ticks -> 576 and 0x3eb33548.
        let world = info(
            vec![clock("minecraft:overworld", 10, 0.25, 1.7, false)],
            true,
        );
        let mut state = LevelState::new(&world);
        for _ in 0..333 {
            state.tick(true);
        }
        let overworld = find(&state, "minecraft:overworld");
        assert_eq!(overworld.total_ticks, 576);
        assert_eq!(overworld.partial_tick.to_bits(), 0x3eb3_3548);
    }

    #[test]
    fn paused_clocks_stay_still_but_game_time_advances() {
        let world = info(vec![clock("minecraft:overworld", 50, 0.0, 1.0, true)], true);
        let mut state = LevelState::new(&world);
        for _ in 0..20 {
            state.tick(true);
        }
        assert_eq!(find(&state, "minecraft:overworld").total_ticks, 50);
        assert_eq!(find(&state, "minecraft:the_end").total_ticks, 20);
        assert_eq!(state.game_time(), 120);
    }

    #[test]
    fn advance_time_off_freezes_every_clock_but_not_game_time() {
        let world = info(
            vec![clock("minecraft:overworld", 50, 0.5, 2.0, false)],
            false,
        );
        let mut state = LevelState::new(&world);
        for _ in 0..20 {
            state.tick(true);
        }
        let overworld = find(&state, "minecraft:overworld");
        assert_eq!(overworld.total_ticks, 50);
        assert_eq!(overworld.partial_tick, 0.5);
        assert_eq!(find(&state, "minecraft:the_end").total_ticks, 0);
        assert_eq!(state.game_time(), 120);
    }

    #[test]
    fn set_time_lists_clocks_in_network_order_with_the_rate_rule() {
        // Stored in reverse order: the packet still follows network ids.
        let world = info(
            vec![
                clock("minecraft:the_end", 7, 0.25, 3.0, true),
                clock("minecraft:overworld", 11, 0.5, 2.0, false),
            ],
            true,
        );
        let state = LevelState::new(&world);
        let packet = state.set_time_packet();
        assert_eq!(packet.game_time, 100);
        assert_eq!(
            packet.clocks,
            [
                ClockState {
                    clock: VarInt(0),
                    total_ticks: VarLong(11),
                    partial_tick: 0.5,
                    rate: 2.0,
                },
                // Paused: rate 0, values kept.
                ClockState {
                    clock: VarInt(1),
                    total_ticks: VarLong(7),
                    partial_tick: 0.25,
                    rate: 0.0,
                },
            ]
        );

        // advance_time off: every rate is 0.
        let frozen = LevelState::new(&info(world.clocks.clone(), false));
        assert!(
            frozen
                .set_time_packet()
                .clocks
                .iter()
                .all(|c| c.rate == 0.0)
        );
    }

    #[test]
    fn save_request_carries_owned_values() {
        let world = info(
            vec![clock("minecraft:overworld", 3, 0.75, 0.5, false)],
            true,
        );
        let mut state = LevelState::new(&world);
        state.tick(true);
        let save = state.save_request(GameMode::Creative);
        assert_eq!(save.game_time, 101);
        assert_eq!(save.spawn, Some(world.spawn));
        assert_eq!(
            save.difficulty,
            Some(DifficultySetting {
                difficulty: Difficulty::Hard,
                locked: false
            })
        );
        assert!(save.weather.is_some());
        assert!(save.game_rules.unwrap().contains(&(
            "advance_time".to_owned(),
            plank_ports::GameRuleSetting::Bool(true)
        )));
        assert_eq!(save.default_game_mode, GameMode::Creative);
        assert_eq!(
            save.clocks[0],
            clock("minecraft:overworld", 4, 0.25, 0.5, false)
        );
        assert_eq!(
            save.clocks[1],
            clock("minecraft:the_end", 1, 0.0, 1.0, false)
        );
    }

    #[test]
    fn default_clock_follow_both_version_data_sets() {
        use plank_data::{GameVersion, game_data};
        plank_mojang::testing::install_registries().expect("official server jar");

        let clocks = [GameVersion::V26_3, GameVersion::V26_4].map(|version| {
            game_data::with_version(version, || {
                [
                    default_clock("minecraft:overworld"),
                    default_clock("minecraft:overworld_caves"),
                    default_clock("minecraft:the_end"),
                    default_clock("minecraft:the_nether"),
                ]
            })
        });
        assert_eq!(clocks[0], clocks[1]);
        assert_eq!(clocks[0][0].as_deref(), Some("minecraft:overworld"));
        assert_eq!(clocks[0][2].as_deref(), Some("minecraft:the_end"));
        assert_eq!(clocks[0][3], None);
    }

    #[test]
    fn a_level_takes_its_own_weather_and_a_dry_dimension_does_not_advance_it() {
        use plank_ports::{LevelData, WeatherSnapshot};
        let mut world = info(vec![], true);
        world.levels.push(LevelData {
            level: LevelId::NETHER,
            world_uuid: uuid::Uuid::from_u128(7),
            end_fight: None,
            portal_tickets: Vec::new(),
            forced_chunks: Vec::new(),
            raids: None,
            border: plank_ports::BorderSettings::DEFAULT,
            weather: WeatherSnapshot {
                rain_time: 500,
                raining: true,
                ..WeatherSnapshot::default()
            },
            clocks: Vec::new(),
            game_time: 777,
            difficulty: world.difficulty,
            difficulty_locked: world.difficulty_locked,
        });
        let mut state = LevelState::for_level(&world, LevelId::NETHER);
        assert!(state.weather().is_raining());
        assert_eq!(state.weather().snapshot().rain_time, 500);
        // No weather in this dimension: the timers and levels stand still, while the
        // clocks and the game time go on (`advanceWeatherCycle` is gated on the dimension).
        assert!(state.tick(false).is_empty());
        assert_eq!(state.weather().snapshot().rain_time, 500);
        assert_eq!(state.game_time(), 778, "its stored 777 plus this tick");
        assert_eq!(find(&state, "minecraft:overworld").total_ticks, 1);
        // Taking the shared values of another level keeps this level's weather.
        let overworld = LevelState::new(&info(vec![], true));
        assert!(!overworld.weather().is_raining());
        state.apply_shared(&overworld.shared());
        assert!(state.weather().is_raining());
    }

    #[test]
    fn java_floor_matches_mth_floor() {
        assert_eq!(java_floor(1.5), 1);
        assert_eq!(java_floor(-0.5), -1);
        assert_eq!(java_floor(-1.0), -1);
        assert_eq!(java_floor(f32::NAN), 0);
        assert_eq!(java_floor(3.0e9), i32::MAX);
        // (int)-inf is MIN_VALUE, and -inf < MIN_VALUE as float steps down with wrapping.
        assert_eq!(java_floor(f32::NEG_INFINITY), i32::MAX);
    }
}
