//! World state the commands change (M6 W1-D, D16/D17): game rules, weather, difficulty, the
//! world spawn, the world clocks and the tick rate.
//!
//! The models live in [`game_rules`], [`weather`], [`timelines`], the level state
//! (`game/level.rs`) and the tick rate manager (`game/tick_rate.rs`). This module is the API
//! the world commands (`/difficulty`, `/time`, `/weather`, `/gamerule`, `/seed`,
//! `/setworldspawn`, `/tick`) call: methods on [`ServerState`] that apply a change, send the
//! packets vanilla broadcasts, and return what the command reports. Command checks that only
//! compare values (`commands.difficulty.failure`, `commands.time.set.already_at_time`, ...)
//! are left to the command, which reads the current value first, exactly like vanilla.

pub(crate) mod game_rules;
pub(crate) mod timelines;
pub(crate) mod weather;

use bytes::Bytes;
use plank_game::environment::attributes;
use plank_ports::{ConnectionId, LevelId, SpawnPoint};
use plank_protocol::packets::play::{self, GameEvent, game_event};
use plank_protocol::{Encode, Packet, encode_packet};
use plank_types::log_text;
use plank_types::{BlockPos, Difficulty, Identifier, TextComponent};
use rustc_hash::FxHashMap;
use tracing::warn;

use super::ServerState;
use super::level::MoveResult;
use super::player::Player;
use super::tick_rate::{TickQuery, TickRateManager};
use game_rules::{GameRuleError, GameRules, RuleValue};
use weather::Weather;

/// `EntityEvent.REDUCED_DEBUG_INFO`: sent to each player about itself when the
/// `reduced_debug_info` rule turns on.
const REDUCED_DEBUG_INFO: i8 = 22;
/// `EntityEvent.FULL_DEBUG_INFO`: when it turns off.
const FULL_DEBUG_INFO: i8 = 23;

/// `Commands.LEVEL_GAMEMASTERS`: the permission `/gamerule` and the game rules screen need.
const GAMEMASTER_LEVEL: u8 = 2;

/// The server ticks between two game time packets (`MinecraftServer.tickChildren`).
const TIME_SYNC_INTERVAL: u64 = 20;

/// Encodes `packet` once and queues it for every player.
pub(crate) fn broadcast<P: Packet + Encode>(
    players: &mut FxHashMap<ConnectionId, Player>,
    packet: &P,
) {
    if players.is_empty() {
        return;
    }
    match encode_packet(packet) {
        Ok(bytes) => {
            let bytes = Bytes::from(bytes);
            for player in players.values_mut() {
                player.send_bytes(&bytes);
            }
        }
        Err(e) => warn!("failed to encode {}: {e}", P::NAME),
    }
}

impl ServerState {
    // --- game rules ---------------------------------------------------------------------------

    /// The game rules (`/gamerule <rule>` reads a value with [`GameRules::get`]).
    pub(crate) fn game_rules(&self) -> &GameRules {
        self.world.level_state.rules()
    }

    /// The boolean rule `name` (`minecraft:` optional), e.g. `send_command_feedback`,
    /// `log_admin_commands`, `command_block_output`, `reduced_debug_info`; `false` for an
    /// unknown or integer rule.
    pub(crate) fn game_rule_bool(&self, name: &str) -> bool {
        self.world.level_state.rules().get_bool(name)
    }

    /// The integer rule `name`, e.g. `max_command_sequence_length`.
    pub(crate) fn game_rule_int(&self, name: &str) -> Option<i32> {
        self.world.level_state.rules().get_int(name)
    }

    /// `/gamerule <rule> <value>`: sets the rule (refusing an unchanged value with
    /// [`GameRuleError::NotSet`]) and applies vanilla's side effects
    /// (`MinecraftServer.onGameRuleChanged`): `reduced_debug_info` sends each player entity
    /// event 22/23, `limited_crafting` and `immediate_respawn` send game events 12/11, and
    /// `advance_time` resends every clock. Returns the value set; the command reports
    /// `commands.gamerule.set` with the rule's path and [`RuleValue::serialize`] and returns
    /// [`RuleValue::command_result`].
    pub(crate) fn set_game_rule(
        &mut self,
        name: &str,
        value: RuleValue,
    ) -> Result<RuleValue, GameRuleError> {
        let rule = self.world.level_state.rules_mut().set(name, value)?;
        self.on_game_rule_changed(rule, value);
        Ok(value)
    }

    /// The game rules screen's change (`ServerboundSetGameRulePacket`): sets the rule even
    /// when the value is unchanged, like vanilla's `GameRules.set` (which has no "not set"
    /// refusal), and applies its side effects. `false` for a rule this world does not have.
    pub(crate) fn apply_game_rule(&mut self, name: &str, value: RuleValue) -> bool {
        let Ok(rule) = self.world.level_state.rules_mut().force_set(name, value) else {
            return false;
        };
        self.on_game_rule_changed(rule, value);
        true
    }

    /// `MinecraftServer.onGameRuleChanged`: the packets a rule change causes.
    fn on_game_rule_changed(
        &mut self,
        rule: &'static plank_data::game_rules::GameRule,
        value: RuleValue,
    ) {
        // The block rules read the change at once, also through views that do not refresh it.
        self.refresh_rules();
        // The rules are the server's, so every level recomputes its flag.
        if rule.name == "spawn_monsters" {
            self.update_mob_spawning_flags();
        }
        match (rule.name, value) {
            ("reduced_debug_info", RuleValue::Bool(on)) => {
                let event = if on {
                    REDUCED_DEBUG_INFO
                } else {
                    FULL_DEBUG_INFO
                };
                for player in self.players.values_mut() {
                    let entity_id = player.entity_id();
                    player.send(&play::EntityEvent { entity_id, event });
                }
            }
            ("limited_crafting" | "immediate_respawn", RuleValue::Bool(on)) => {
                let event = if rule.name == "limited_crafting" {
                    game_event::LIMITED_CRAFTING
                } else {
                    game_event::IMMEDIATE_RESPAWN
                };
                broadcast(
                    &mut self.players,
                    &GameEvent {
                        event,
                        param: if on { 1.0 } else { 0.0 },
                    },
                );
            }
            ("advance_time", _) => {
                // Every level's manager resends its own clocks to its own players.
                for level in self.level_ids() {
                    if let Some(state) = self.level_state(level) {
                        let packet = state.set_time_packet();
                        self.send_to_level(level, &packet);
                    }
                }
            }
            ("locator_bar", RuleValue::Bool(on)) => {
                self.tracking.set_locator_bar(on, &mut self.players);
            }
            _ => {}
        }
    }

    /// `ServerGamePacketListenerImpl.sendGameRuleValues`: every rule of the level with its
    /// value, for a gamemaster's game rules screen; anyone else gets nothing (the official
    /// server only logs it).
    pub(crate) fn send_game_rule_values(&mut self, connection: ConnectionId) {
        let Some(player) = self.players.get(&connection) else {
            return;
        };
        if self.op_level(player.uuid()) < GAMEMASTER_LEVEL {
            warn!(
                "Player {} tried to request game rule values without required permissions",
                log_text(player.name())
            );
            return;
        }
        let values = self
            .world
            .level_state
            .rules()
            .iter()
            .filter_map(|(rule, value)| {
                let game_rule = Identifier::parse(&format!("minecraft:{}", rule.name)).ok()?;
                Some(play::GameRuleEntry {
                    game_rule,
                    value: value.serialize(),
                })
            })
            .collect();
        if let Some(player) = self.players.get_mut(&connection) {
            player.send(&play::GameRuleValues { values });
        }
    }

    /// `ServerGamePacketListenerImpl.handleSetGameRule`: a gamemaster's entries are parsed
    /// and applied (each change announced to operators as `commands.gamerule.set`); a player
    /// without the gamemaster permission is refused (the official server only logs it), and
    /// an unknown rule or a value that does not parse is logged or skipped.
    pub(crate) fn set_game_rule_packet(
        &mut self,
        connection: ConnectionId,
        packet: &play::SetGameRule,
    ) {
        let Some(player) = self.players.get(&connection) else {
            return;
        };
        if self.op_level(player.uuid()) < GAMEMASTER_LEVEL {
            warn!(
                "Player {} tried to set game rule values without required permissions",
                log_text(player.name())
            );
            return;
        }
        for entry in &packet.entries {
            let key = entry.game_rule.as_str();
            let Some(rule) = plank_data::game_rules::by_name(key) else {
                warn!("Received request to set unknown game rule: {key}");
                continue;
            };
            let Ok(value) = game_rules::parse_value(rule, &entry.value) else {
                continue;
            };
            if !self.apply_game_rule(rule.name, value) {
                // The rule is registered but not in this world (an experimental rule).
                warn!(
                    "Tried to set invalid game rule '{}' to value '{}'",
                    rule.name,
                    value.serialize()
                );
            }
            // The official server announces every parsed entry, even one the world refused.
            let message = TextComponent::translatable(
                "commands.gamerule.set",
                vec![
                    TextComponent::text(rule.name),
                    TextComponent::text(value.serialize()),
                ],
            );
            for op in self.online_ops() {
                let Some(player) = self.players.get_mut(&op) else {
                    continue;
                };
                if player.chat().accepts_system_messages() {
                    player.send(&play::SystemChat {
                        content: message.clone(),
                        overlay: false,
                    });
                }
            }
        }
    }

    // --- difficulty ---------------------------------------------------------------------------

    /// The world difficulty (`/difficulty` query; `commands.difficulty.query` takes the
    /// difficulty's display name and the command returns its id).
    pub(crate) fn difficulty(&self) -> Difficulty {
        self.world.level_state.difficulty()
    }

    /// `MinecraftServer.setDifficulty(difficulty, ignore_lock)`; `/difficulty <d>` passes
    /// `ignore_lock = true` after checking the value differs. Hardcore worlds stay hard.
    /// Every player gets `change_difficulty`. Returns whether the change was applied (false
    /// when locked and the lock is not ignored).
    pub(crate) fn set_difficulty(&mut self, difficulty: Difficulty, ignore_lock: bool) -> bool {
        let Some(packet) = self
            .world
            .level_state
            .set_difficulty(difficulty, ignore_lock)
        else {
            return false;
        };
        // The difficulty is the level's (Paper), and so is the flag it refreshes.
        self.block_changes.context.spawning_monsters = self.spawning_monsters_by_the_rules();
        broadcast(&mut self.players, &packet);
        true
    }

    /// `ServerLevel.isSpawningMonsters`: both spawning rules, as they are now.
    fn spawning_monsters_by_the_rules(&self) -> bool {
        self.game_rule_bool("spawn_mobs") && self.game_rule_bool("spawn_monsters")
    }

    /// `MinecraftServer.updateMobSpawningFlags`: stores the answer of the moment in every
    /// level, which keeps it until the next refresh.
    pub(crate) fn update_mob_spawning_flags(&mut self) {
        let spawning = self.spawning_monsters_by_the_rules();
        for changes in self.all_block_changes_mut() {
            changes.context.spawning_monsters = spawning;
        }
    }

    /// `MinecraftServer.setDifficultyLocked`: every level takes the lock, and every player
    /// gets `change_difficulty` with their own level's difficulty.
    pub(crate) fn set_difficulty_locked(&mut self, locked: bool) {
        for level in self.level_ids() {
            let Some(state) = self.level_state_mut(level) else {
                continue;
            };
            let packet = state.set_difficulty_locked(locked);
            for player in self
                .players
                .values_mut()
                .chain(self.levels.away.values_mut())
            {
                if player.level() == level {
                    player.send(&packet);
                }
            }
        }
    }

    // --- weather ------------------------------------------------------------------------------

    /// The weather state.
    pub(crate) fn weather(&self) -> &Weather {
        self.world.level_state.weather()
    }

    /// `/weather clear [duration]` in `level` (`None`: vanilla's random delay; Paper passes
    /// the command source's level). Returns the duration used. Clients see the change as the
    /// levels move on the next ticks (frozen: not at all), like vanilla.
    pub(crate) fn set_weather_clear(&mut self, level: LevelId, duration: Option<i32>) -> i32 {
        self.level_state_mut(level).map_or_else(
            || duration.unwrap_or_default(),
            |state| state.weather_mut().set_clear(duration),
        )
    }

    /// `/weather rain [duration]` in `level`. Returns the duration used.
    pub(crate) fn set_weather_rain(&mut self, level: LevelId, duration: Option<i32>) -> i32 {
        self.level_state_mut(level).map_or_else(
            || duration.unwrap_or_default(),
            |state| state.weather_mut().set_rain(duration),
        )
    }

    /// `/weather thunder [duration]` in `level`. Returns the duration used.
    pub(crate) fn set_weather_thunder(&mut self, level: LevelId, duration: Option<i32>) -> i32 {
        self.level_state_mut(level).map_or_else(
            || duration.unwrap_or_default(),
            |state| state.weather_mut().set_thunder(duration),
        )
    }

    // --- time ---------------------------------------------------------------------------------

    /// The default clock of the overworld (`minecraft:overworld`), the clock `/time`
    /// without `of <clock>` uses for sources in the overworld (Plank's only dimension).
    pub(crate) fn default_clock(&self) -> Option<String> {
        super::level::default_clock(self.world.dimension().name)
    }

    /// The registry clocks (`world_clock` ids) of `level`, in network order.
    pub(crate) fn clock_ids(&self, level: LevelId) -> Vec<&str> {
        self.level_state(level)
            .map_or_else(Vec::new, |state| state.clock_ids())
    }

    /// A clock's total ticks in `level` (`/time query time`;
    /// `commands.time.query.absolute`). `None` for an unknown clock or level. The command
    /// returns [`wrap_time`](super::level::wrap_time).
    pub(crate) fn clock_total_ticks(&self, level: LevelId, clock: &str) -> Option<i64> {
        self.level_state(level)
            .and_then(|state| state.clock(clock))
            .map(|c| c.total_ticks)
    }

    /// A clock's rate and paused flag in `level` (`/time rate`, `/time pause` checks).
    pub(crate) fn clock_rate_and_paused(&self, level: LevelId, clock: &str) -> Option<(f32, bool)> {
        self.level_state(level)
            .and_then(|state| state.clock(clock))
            .map(|c| (c.rate, c.paused))
    }

    /// The game time (`/time query gametime`; `commands.time.query.gametime`).
    pub(crate) fn current_game_time(&self) -> i64 {
        self.world.level_state.game_time()
    }

    /// The game time of `level` (`/time query gametime` from a source in that level).
    pub(crate) fn game_time_in(&self, level: LevelId) -> i64 {
        self.level_state(level).map_or_else(
            || self.current_game_time(),
            super::level::LevelState::game_time,
        )
    }

    /// `/time set <ticks>` in `level` (`setTotalTicks`); that level's players get the
    /// clock's `set_time` (Paper broadcasts a level manager's updates to its own players).
    /// Returns false for an unknown clock or level.
    pub(crate) fn set_clock_total_ticks(
        &mut self,
        level: LevelId,
        clock: &str,
        ticks: i64,
    ) -> bool {
        let update = self
            .level_state_mut(level)
            .and_then(|state| state.set_clock_total_ticks(clock, ticks));
        self.send_clock_update(level, update)
    }

    /// `/time add <ticks>` in `level` (`addTicks`, never below 0); returns the new total.
    pub(crate) fn add_clock_ticks(
        &mut self,
        level: LevelId,
        clock: &str,
        ticks: i32,
    ) -> Option<i64> {
        let update = self
            .level_state_mut(level)
            .and_then(|state| state.add_clock_ticks(clock, ticks));
        self.send_clock_update(level, update)
            .then(|| self.clock_total_ticks(level, clock))
            .flatten()
    }

    /// `/time set <marker>` in `level` (`moveToTimeMarker`); that level's players get the
    /// clock's `set_time` whatever the result, as in vanilla. `None` for an unknown clock.
    pub(crate) fn move_clock_to_time_marker(
        &mut self,
        level: LevelId,
        clock: &str,
        marker: &str,
    ) -> Option<MoveResult> {
        let (result, update) = self
            .level_state_mut(level)?
            .move_clock_to_time_marker(clock, marker)?;
        self.send_to_level(level, &update);
        Some(result)
    }

    /// The markers `/time set` suggests for `clock`.
    #[allow(clippy::unused_self, reason = "one API surface for the commands")]
    pub(crate) fn command_time_markers(&self, clock: &str) -> Vec<&'static str> {
        timelines::command_time_markers(&qualified(clock))
    }

    /// `/time pause` / `/time resume` in `level`; returns false for an unknown clock.
    pub(crate) fn set_clock_paused(&mut self, level: LevelId, clock: &str, paused: bool) -> bool {
        let update = self
            .level_state_mut(level)
            .and_then(|state| state.set_clock_paused(clock, paused));
        self.send_clock_update(level, update)
    }

    /// `/time rate <rate>` in `level`; returns false for an unknown clock.
    pub(crate) fn set_clock_rate(&mut self, level: LevelId, clock: &str, rate: f32) -> bool {
        let update = self
            .level_state_mut(level)
            .and_then(|state| state.set_clock_rate(clock, rate));
        self.send_clock_update(level, update)
    }

    /// `/time query <timeline>` in `level`: the timeline's current tick; `None` for an
    /// unknown timeline. The command checks the timeline's clock first
    /// (`commands.time.wrong_timeline_for_clock`, see [`timelines::timeline`]).
    pub(crate) fn timeline_ticks(&self, level: LevelId, timeline: &str) -> Option<i64> {
        self.level_state(level)
            .and_then(|state| state.timeline_ticks(timeline))
    }

    /// `/time query <timeline> repetition` in `level`.
    pub(crate) fn timeline_repetitions(&self, level: LevelId, timeline: &str) -> Option<i32> {
        self.level_state(level)
            .and_then(|state| state.timeline_repetitions(timeline))
    }

    /// Sends one clock update to the players of `level` (Paper's per-level broadcast).
    fn send_clock_update(&mut self, level: LevelId, update: Option<play::SetTime>) -> bool {
        let Some(update) = update else {
            return false;
        };
        self.send_to_level(level, &update);
        true
    }

    // --- spawn and seed -----------------------------------------------------------------------

    /// The world spawn.
    pub(crate) fn world_spawn(&self) -> SpawnPoint {
        self.world.level_state.spawn()
    }

    /// `/setworldspawn` in `level` (`ServerLevel.setRespawnData` as Paper has it): the spawn
    /// is stored with normalized angles and the level it was set in, and when it changed the
    /// players of that level get `set_default_spawn_position` (the others get it with their
    /// next level info). Returns the stored spawn (its yaw and pitch are what
    /// `commands.setworldspawn.success` shows).
    pub(crate) fn set_world_spawn(
        &mut self,
        level: LevelId,
        pos: BlockPos,
        yaw: f32,
        pitch: f32,
    ) -> SpawnPoint {
        let (spawn, packet) = self.world.level_state.set_spawn(level, pos, yaw, pitch);
        if let Some(packet) = packet {
            for player in self.players.values_mut().filter(|p| p.level() == level) {
                player.send(&packet);
            }
        }
        spawn
    }

    /// The world seed (`/seed`).
    pub(crate) fn seed(&self) -> i64 {
        self.world.level_state.seed()
    }

    // --- tick rate ----------------------------------------------------------------------------

    /// The tick rate manager (`/tick` reads its state).
    pub(crate) fn tick_rate(&self) -> &TickRateManager {
        &self.tick_rate
    }

    /// `/tick query`.
    pub(crate) fn tick_query(&self) -> TickQuery {
        self.tick_rate.query(&self.tick_samples, self.tick_count)
    }

    /// `/plank tps`: the TPS and MSPT windows.
    pub(crate) fn tick_report(&self) -> super::tick_history::TickReport {
        let period = self.tick_rate.period().as_secs_f64();
        let default_tps = if period > 0.0 { 1.0 / period } else { 20.0 };
        self.tick_history.report(default_tps)
    }

    /// `/tick rate <rate>`: every player gets `ticking_state`. The command reports
    /// `commands.tick.rate.success` with [`format_rate`](super::tick_rate::format_rate) of
    /// the requested rate.
    pub(crate) fn set_tick_rate(&mut self, rate: f32) {
        self.tick_rate.set_tick_rate(rate);
        self.flush_tick_rate();
    }

    /// `/tick freeze` (`true`) and `/tick unfreeze` (`false`); freezing stops a sprint (its
    /// report is delivered) and a step first.
    pub(crate) fn tick_freeze(&mut self, freeze: bool) {
        self.tick_rate.freeze_command(freeze);
        self.flush_tick_rate();
    }

    /// `/tick step [ticks]`: false when the game is not frozen (`commands.tick.step.fail`).
    pub(crate) fn tick_step(&mut self, ticks: i32) -> bool {
        let stepped = self.tick_rate.step_game_if_paused(ticks);
        self.flush_tick_rate();
        stepped
    }

    /// `/tick step stop`: false when not stepping (`commands.tick.step.stop.fail`).
    pub(crate) fn tick_stop_stepping(&mut self) -> bool {
        let stopped = self.tick_rate.stop_stepping();
        self.flush_tick_rate();
        stopped
    }

    /// `/tick sprint <ticks>`: returns whether a running sprint was interrupted (the command
    /// then also reports `commands.tick.sprint.stop.success`).
    pub(crate) fn tick_sprint(&mut self, ticks: i32) -> bool {
        let interrupted = self.tick_rate.request_game_to_sprint(ticks);
        self.flush_tick_rate();
        interrupted
    }

    /// `/tick sprint stop`: false when not sprinting (`commands.tick.sprint.stop.fail`).
    pub(crate) fn tick_stop_sprinting(&mut self) -> bool {
        let stopped = self.tick_rate.stop_sprinting();
        self.flush_tick_rate();
        stopped
    }

    // --- the tick -----------------------------------------------------------------------------

    /// `MinecraftServer.forceGameTimeSynchronization`: every [`TIME_SYNC_INTERVAL`] server
    /// ticks every player gets the game time, without clocks. It follows the server's ticks,
    /// not the game's, so it goes on while `/tick freeze` holds the game time and through a
    /// sprint. As Paper has it, each level's players get that level's own game time.
    pub(super) fn sync_game_time(&mut self) {
        if self.tick_count.is_multiple_of(TIME_SYNC_INTERVAL) {
            for level in self.level_ids() {
                let Some(state) = self.level_state(level) else {
                    continue;
                };
                let packet = play::SetTime {
                    game_time: state.game_time(),
                    clocks: Vec::new(),
                };
                self.send_to_level(level, &packet);
            }
        }
    }

    /// The world part of a tick: game time, clocks and weather of every level, only while
    /// the game runs normally (`/tick freeze` stops them). Each level ticks its own state
    /// (Paper's per-level clock managers and weather; in a dimension that can have no
    /// weather the weather stands still), and a level's weather events go to that level's
    /// players only, as Paper sends them.
    pub(super) fn tick_world_state(&mut self) {
        if !self.tick_rate.runs_normally() {
            return;
        }
        self.sync_shared_level_state();
        let mut per_level: Vec<(LevelId, Vec<GameEvent>)> = Vec::new();
        for level in self.level_ids() {
            let can_have_weather = level
                .name()
                .and_then(attributes::dimension)
                .is_some_and(attributes::Dimension::can_have_weather);
            if let Some(state) = self.level_state_mut(level) {
                let events = state.tick(can_have_weather);
                if !events.is_empty() {
                    per_level.push((level, events));
                }
            }
        }
        for (level, events) in &per_level {
            for event in events {
                let Ok(bytes) = encode_packet(event) else {
                    warn!("failed to encode {}", GameEvent::NAME);
                    continue;
                };
                let bytes = Bytes::from(bytes);
                for player in self
                    .players
                    .values_mut()
                    .chain(self.levels.away.values_mut())
                    .filter(|player| player.level() == *level)
                {
                    player.send_bytes(&bytes);
                }
            }
        }
    }
}

fn qualified(id: &str) -> String {
    if id.contains(':') {
        id.to_owned()
    } else {
        format!("minecraft:{id}")
    }
}
