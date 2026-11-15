//! The running level's state: seed, spawn, game time and world clocks, and what is saved
//! back to the level data.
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

use plank_data::registry::synced_registry;
use plank_ports::{ClockSnapshot, LevelSave, SpawnPoint, WorldInfo};
use plank_protocol::packets::play::{ClockState, SetTime};
use plank_protocol::types::{VarInt, VarLong};
use plank_types::{Difficulty, GameMode};
use uuid::Uuid;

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

/// The level values the game loop owns while the server runs.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::struct_excessive_bools)] // independent level flags, not a state machine
pub(crate) struct LevelState {
    seed: i64,
    spawn: SpawnPoint,
    game_time: i64,
    clocks: Vec<ClockInstance>,
    advance_time: bool,
    difficulty: Difficulty,
    difficulty_locked: bool,
    hardcore: bool,
    world_uuid: Option<Uuid>,
}

impl LevelState {
    /// The state of an opened world.
    ///
    /// Vanilla creates one clock per registry entry and then loads the stored states into
    /// them, so a clock missing from the stored data starts at its defaults. Stored clocks
    /// the registry does not know follow, in stored order, so the level save hands them back
    /// unchanged. A duplicated stored id keeps its first occurrence.
    pub fn new(info: &WorldInfo) -> Self {
        let mut clocks: Vec<ClockInstance> = Vec::new();
        if let Some(registry) = synced_registry(CLOCK_REGISTRY) {
            for network_id in (0..registry.len()).filter_map(|i| u32::try_from(i).ok()) {
                let Some(id) = registry.entry(network_id) else {
                    continue;
                };
                let instance = info.clocks.iter().find(|c| c.id == id).map_or_else(
                    || ClockInstance::from_snapshot(&ClockSnapshot::new(id), Some(network_id)),
                    |stored| ClockInstance::from_snapshot(stored, Some(network_id)),
                );
                clocks.push(instance);
            }
        }
        for stored in &info.clocks {
            if !clocks.iter().any(|c| c.id == stored.id) {
                clocks.push(ClockInstance::from_snapshot(stored, None));
            }
        }
        Self {
            seed: info.seed,
            spawn: info.spawn,
            game_time: info.game_time,
            clocks,
            advance_time: info.advance_time,
            difficulty: info.difficulty,
            difficulty_locked: info.difficulty_locked,
            hardcore: info.hardcore,
            world_uuid: info.world_uuid,
        }
    }

    /// One game tick: the game time always advances (`ServerLevel.tickTime`); the clocks only
    /// while `advance_time` is on (`ServerClockManager.tick`).
    pub fn tick(&mut self) {
        self.game_time = self.game_time.wrapping_add(1);
        if self.advance_time {
            for clock in &mut self.clocks {
                clock.tick();
            }
        }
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
        let clocks = synced
            .into_iter()
            .map(|(id, clock)| ClockState {
                clock: VarInt(i32::try_from(id).unwrap_or(i32::MAX)),
                total_ticks: VarLong(clock.total_ticks),
                partial_tick: clock.partial_tick,
                rate: if clock.paused || !self.advance_time {
                    0.0
                } else {
                    clock.rate
                },
            })
            .collect();
        SetTime {
            game_time: self.game_time,
            clocks,
        }
    }

    /// The values to save (R54, R76); `default_mode` becomes `level.dat`'s `GameType`.
    pub fn save_request(&self, default_mode: GameMode) -> LevelSave {
        LevelSave {
            game_time: self.game_time,
            clocks: self.clocks.iter().map(ClockInstance::snapshot).collect(),
            default_game_mode: default_mode,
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

    /// The overworld UUID, if known.
    pub fn world_uuid(&self) -> Option<Uuid> {
        self.world_uuid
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

    /// The `advance_time` game rule (inspected by tests; the game only needs it in `tick`).
    #[cfg(test)]
    pub fn advance_time(&self) -> bool {
        self.advance_time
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
        let spawn = SpawnPoint {
            pos: BlockPos::new(8, -60, -8),
            yaw: 90.0,
            pitch: 0.0,
        };
        let mut info = WorldInfo::transient("world", 1234, spawn, Difficulty::Hard, false);
        info.clocks = clocks;
        info.advance_time = advance_time;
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
        world.world_uuid = Some(Uuid::from_u128(7));
        world.difficulty_locked = true;
        world.hardcore = true;
        let state = LevelState::new(&world);
        assert_eq!(state.seed(), 1234);
        assert_eq!(state.game_time(), 100);
        assert_eq!(state.spawn(), world.spawn);
        assert_eq!(state.world_uuid(), Some(Uuid::from_u128(7)));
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
        state.tick();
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
            state.tick();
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
            state.tick();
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
            state.tick();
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
            state.tick();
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
        state.tick();
        let save = state.save_request(GameMode::Creative);
        assert_eq!(save.game_time, 101);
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
