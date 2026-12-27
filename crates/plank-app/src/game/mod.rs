//! The game loop: all mutable game state, ticked at 20 TPS on one thread.
//!
//! Adapters never touch this state. They send [`Inbound`] messages through a channel and
//! receive encoded packets through each player's [`ClientSink`](plank_ports::ClientSink). This
//! is the `SingleThreadDriver` of ADR 0004: messages are handled between ticks, in arrival
//! order, like vanilla's main-thread task queue. Storage completions arrive the same way
//! ([`Inbound::Io`]), so the game thread never waits for the disk while ticking (G10).
//!
//! Persistence runs through the same loop: a join first loads the player's stored data and
//! only enters the game when the load completes (§6 data flow 3); quits, the rolling player
//! autosave, the level autosave and the shutdown sequence hand their saves to storage, which
//! keeps them in submission order per player (G2).

mod advancements;
mod block_world;
mod boss;
mod broadcast;
mod channels;
mod chat;
mod chunk_packet;
mod chunk_view;
mod chunks;
mod combat;
pub mod command_storage;
mod commands;
mod containers;
mod debug;
mod end;
mod entities;
mod environment;
mod game_events;
mod interaction;
mod inventory;
mod jigsaw_blocks;
mod join_guard;
mod level;
mod level_tick;
mod levels;
pub mod light;
mod lockstep;
mod map;
mod paused;
mod player;
mod player_data;
mod player_packets;
mod portal;
mod query;
mod recipes;
mod riding;
mod scoreboard;
mod secure_chat;
mod spawn_prep;
mod spawning;
mod stats;
mod stopwatches;
mod structure_blocks;
mod tick_history;
// The `/tick` API is called by the W2 world commands.
#[allow(
    dead_code,
    reason = "the /tick command (M6 W2) calls the rest of this API"
)]
mod tick_rate;
mod tracking;
mod update_tags;
mod village;
mod watchdog;
mod workstations;
mod world;
#[allow(dead_code, reason = "the world commands (M6 W2) call this API")]
mod world_state;

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use plank_game::loot::random::RandomSequences;
use plank_ports::{
    ConnectionId, IoCompletion, IoCompletionSink, JoinRequest, LevelId, MapsSave, Outbound,
    PlayerLoadRequest, PlayerLoadResult, SpawnGate, SpawnRequest, WorldStorage,
};
use plank_protocol::encode_packet;
use plank_protocol::packets::play;
use plank_types::{GameProfile, TextComponent, log_line, log_text};
use rustc_hash::FxHashMap;
use tracing::{debug, error, info, warn};
use uuid::Uuid;

use crate::admin::AdminState;
use crate::{AppPorts, ServerSettings, SharedState, WorldSetup};
use chunks::{ChunkCtx, LifecycleStep};
use player::Player;
use player_data::{PlayerSaveSchedule, SpawnContext, SpawnRejection, resolve_spawn};
use tick_rate::{TickRateManager, TickSamples};
use world::World;

pub use chunk_packet::encode_chunk;
pub use spawning::chunk_gen::PregenLevel;
pub(crate) use spawning::chunk_gen::pregenerated_creatures;

/// Vanilla's tick length at the default rate (`/tick rate` changes the loop's period).
pub const TICK: Duration = Duration::from_millis(50);

/// `MinecraftServer.OVERLOADED_THRESHOLD_NANOS`: how far behind (plus 20 ticks) the loop may
/// fall before it warns and skips ticks.
const OVERLOADED_THRESHOLD: Duration = Duration::from_secs(1);

/// `MinecraftServer.OVERLOADED_WARNING_INTERVAL_NANOS` (plus 100 ticks) between warnings.
const OVERLOADED_WARNING_INTERVAL: Duration = Duration::from_secs(10);

/// The smallest interval between the full saves that follow panics while handling a
/// message. The player behind a panic is always kicked and removed (their quit path
/// saves them); only the world-wide save is rate-limited, so repeated panics from
/// reconnecting connections cannot force a full save each time. Paper only kicks the
/// player on a packet-handling exception.
const PANIC_SAVE_INTERVAL: Duration = Duration::from_secs(60);

/// The kick text for a player whose data file exists but cannot be read (R61). It is a
/// literal, not a translation key: no vanilla key says "try again later".
const DATA_UNAVAILABLE_MESSAGE: &str =
    "Your player data could not be read; please try again later.";

/// What a player is told when their data is at a version this server cannot read, or names none.
const DATA_REFUSED_MESSAGE: &str = "This server cannot read your saved player data. Nothing \
     you do in this session is saved; please tell an operator.";

/// A message from the outside world to the game loop.
#[derive(Debug)]
pub enum Inbound {
    /// A client in the configuration phase asks for its spawn to be prepared (M12 SP).
    PrepareSpawn(SpawnRequest),
    /// A login of a profile replaces its sessions (vanilla's
    /// `PlayerList.disconnectAllPlayersWithProfile`): the game disconnects them and answers
    /// on `gate` once they are gone.
    DisconnectDuplicates {
        /// The logging-in profile.
        profile: GameProfile,
        /// Answered when the replaced sessions are removed.
        gate: flume::Sender<()>,
    },
    /// A player finished configuration.
    Join(JoinRequest),
    /// A play packet from a joined player.
    Packet {
        /// The sender.
        connection: ConnectionId,
        /// The packet.
        packet: play::Serverbound,
    },
    /// The network reader asks for a player to be disconnected with `reason` and stops
    /// reading the connection itself (its packet rate is over the limit, or it sent a
    /// packet with an id the protocol has no entry for).
    Kick {
        /// The connection to disconnect.
        connection: ConnectionId,
        /// The disconnect reason.
        reason: TextComponent,
    },
    /// The connection failed; `reason` is what its "lost connection" line shows.
    Lost {
        /// The closed connection.
        connection: ConnectionId,
        /// The reason.
        reason: String,
    },
    /// A connection closed.
    Leave {
        /// The closed connection.
        connection: ConnectionId,
    },
    /// A storage request completed.
    Io(IoCompletion),
    /// A line typed on the server console (without the leading `/`), run as the console
    /// source (M6 D10).
    Console {
        /// The command.
        line: String,
    },
    /// A command received over RCON (M6 D10); its output text goes back through `reply`.
    Rcon {
        /// The RCON request.
        id: commands::RconId,
        /// The command.
        command: String,
        /// Receives the command's output (once).
        reply: flume::Sender<String>,
    },
    /// Stop the server: kick everyone, save, and return from [`GameLoop::run`].
    Shutdown,
}

/// Rolling tick time statistics (Paper's MSPT).
#[derive(Debug, Default)]
pub struct TickTimes {
    samples: Vec<Duration>,
    next: usize,
}

impl TickTimes {
    const WINDOW: usize = 100;

    fn record(&mut self, duration: Duration) {
        if self.samples.len() < Self::WINDOW {
            self.samples.push(duration);
        } else {
            self.samples[self.next] = duration;
        }
        self.next = (self.next + 1) % Self::WINDOW;
    }

    /// Average milliseconds per tick over the last 100 ticks.
    pub fn average_mspt(&self) -> f64 {
        if self.samples.is_empty() {
            return 0.0;
        }
        let total: Duration = self.samples.iter().sum();
        #[allow(clippy::cast_precision_loss)] // at most WINDOW (100) samples
        let count = self.samples.len() as f64;
        total.as_secs_f64() * 1000.0 / count
    }
}

/// All game state plus the inbox; run it with [`GameLoop::run`].
pub struct GameLoop {
    state: ServerState,
    inbox: flume::Receiver<Inbound>,
    /// Hands back the network credit each received packet or join took (see
    /// [`crate::GameInbox`]); never blocks, by the credit invariant.
    credit_tx: flume::Sender<()>,
}

impl GameLoop {
    #[allow(
        clippy::too_many_arguments,
        reason = "one per collaborator of the loop"
    )]
    pub(crate) fn new(
        settings: Arc<ServerSettings>,
        shared: Arc<SharedState>,
        world: WorldSetup,
        admin: AdminState,
        inbox: flume::Receiver<Inbound>,
        credit_tx: flume::Sender<()>,
        io_sink: &Arc<dyn IoCompletionSink>,
        ports: AppPorts,
    ) -> Self {
        let mut state = ServerState::with_admin(settings, shared, world, admin, ports);
        state.io_sink = Some(Arc::clone(io_sink));
        // ADR 0004: slow generators run on workers whose results come back through the inbox.
        state.offload_generation(io_sink);
        Self {
            state,
            inbox,
            credit_tx,
        }
    }

    /// Handles one received message: a network packet or join hands its credit back
    /// first, then the state handles it under a catch so a panic loses only the
    /// player behind it (their quit path saves them) while everything else is saved
    /// (rate-limited) before the loop continues.
    fn handle_message(&mut self, message: Inbound) {
        if matches!(message, Inbound::Packet { .. } | Inbound::Join(_)) {
            let _ = self.credit_tx.try_send(());
        }
        let suspect = match &message {
            Inbound::Packet { connection, .. }
            | Inbound::Kick { connection, .. }
            | Inbound::Leave { connection } => Some(*connection),
            _ => None,
        };
        let handled = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.state.handle(message, Instant::now());
        }));
        if let Err(payload) = handled {
            self.state.recover_from_panic(payload.as_ref(), suspect);
        }
    }

    /// Runs the loop until [`Inbound::Shutdown`] or until every sender is dropped (the
    /// storage completion sink holds only a weak sender, so it never keeps the loop alive).
    /// Both ways end with the shutdown sequence, which saves the world.
    ///
    /// The period comes from the tick rate manager (`/tick rate`). A sprinting tick
    /// (`/tick sprint`) takes no time budget: the loop only handles the messages already
    /// waiting and ticks again at once (vanilla `MinecraftServer.runServer`).
    pub fn run(mut self) {
        let origin = Instant::now();
        let mut next_tick = origin + self.state.tick_rate.period();
        let mut last_warning = Instant::now();
        let mut sprint_work = false;
        let mut last_start: Option<Instant> = None;
        let _unwind = FailOnUnwind::of(&self.state);
        // The watchdog (vanilla's `ServerWatchdog`): it watches the next scheduled tick
        // published below and halts the process when a tick hangs past `max-tick-time`.
        let watchdog = watchdog::Watchdog::new(origin);
        let shared = Arc::clone(&self.state.shared);
        let watchdog_handle = watchdog.spawn(
            self.state.settings.max_tick_time_ms,
            Arc::new(move || {
                if !shared.watchdog_halt.call() {
                    std::process::exit(1);
                }
            }),
        );
        loop {
            let frozen = self.state.tick_rate.is_frozen();
            watchdog.publish(next_tick, self.state.tick_rate.period(), frozen);
            // Handle messages until the next tick is due (vanilla's `waitUntilNextTick`).
            // Past the deadline the messages already waiting are still handled, up to what
            // the network may have queued: vanilla drains its packet queue before every tick
            // (`processQueuedPackets`), so a backlog left by a long tick or command (a
            // keep-alive answer behind a slow save) is not starved until the server catches
            // up; the bound keeps a never-empty inbox from starving the tick. A sprinting
            // tick takes no time budget and only handles the messages already waiting, which
            // the deadline below (already due) produces as an immediate timeout when the
            // inbox is empty.
            let mut overdue = 0;
            loop {
                let behind = !self.state.tick_rate.is_sprinting() && Instant::now() >= next_tick;
                if behind {
                    if overdue >= crate::inbox::NETWORK_CREDITS {
                        break;
                    }
                    overdue += 1;
                } else {
                    overdue = 0;
                }
                let received = self
                    .inbox
                    .recv_deadline(next_tick)
                    .map_err(|error| match error {
                        flume::RecvTimeoutError::Timeout => flume::TryRecvError::Empty,
                        flume::RecvTimeoutError::Disconnected => flume::TryRecvError::Disconnected,
                    });
                match received {
                    Ok(Inbound::Shutdown) | Err(flume::TryRecvError::Disconnected) => {
                        if let Some(handle) = &watchdog_handle {
                            handle.stop();
                        }
                        self.state.shutdown();
                        return;
                    }
                    Ok(message) => self.handle_message(message),
                    Err(flume::TryRecvError::Empty) => break,
                }
            }
            if sprint_work {
                self.state.tick_rate.end_tick_work(Instant::now());
            }

            let now = Instant::now();
            let sprinting = self.state.check_sprint_tick(now);
            let period = if sprinting {
                next_tick = now;
                last_warning = now;
                Duration::ZERO
            } else {
                let period = self.state.tick_rate.period();
                let behind = now.saturating_duration_since(next_tick);
                if behind > OVERLOADED_THRESHOLD + period * 20
                    && next_tick.saturating_duration_since(last_warning)
                        >= OVERLOADED_WARNING_INTERVAL + period * 100
                {
                    let ticks = behind.as_nanos() / period.as_nanos().max(1);
                    warn!(
                        "Can't keep up! Is the server overloaded? Running {}ms or {ticks} ticks behind",
                        behind.as_millis()
                    );
                    next_tick += period * u32::try_from(ticks).unwrap_or(u32::MAX);
                    last_warning = next_tick;
                }
                period
            };
            next_tick += period;
            sprint_work = sprinting;

            let start = Instant::now();
            // A panic in a tick leaves the state half-updated: save everything, then stop.
            let ticked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                self.state.tick(start);
            }));
            if let Err(payload) = ticked {
                if let Some(handle) = &watchdog_handle {
                    handle.stop();
                }
                self.state.stop_after_panic(payload.as_ref());
                return;
            }
            let elapsed = start.elapsed();
            self.state.tick_times.record(elapsed);
            if let Some(previous) = last_start.replace(start) {
                self.state
                    .tick_history
                    .record(start.saturating_duration_since(previous), elapsed);
            }
            self.state
                .tick_samples
                .record(self.state.tick_count, elapsed);
        }
    }
}

/// Ends the process when a panic outside the guarded paths unwinds the game thread: what was
/// queued is written first, then the stop is asked for with a failure.
struct FailOnUnwind {
    shared: Arc<SharedState>,
    storage: Arc<dyn WorldStorage>,
}

impl FailOnUnwind {
    fn of(state: &ServerState) -> Self {
        Self {
            shared: Arc::clone(&state.shared),
            storage: Arc::clone(&state.storage),
        }
    }
}

impl Drop for FailOnUnwind {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let _ = self.storage.shutdown();
            self.shared.fail();
        }
    }
}

/// A join waiting for the player's stored data, then (when it came from the configuration
/// phase) for its spawn area.
struct PendingJoin {
    /// Who joins, and how to reach them.
    joiner: Joiner,
    /// The cached name this UUID had before this join, read at the start of the join path.
    previous_name: Option<String>,
    /// The tick the load was requested, for the timeout.
    since_tick: u64,
    /// Player loads of the same UUID requested before this join's own and still outstanding
    /// (from abandoned or replaced joins). Storage completes loads of one UUID in order, so
    /// the first `skip` completions are stale and must not place this player: one of them
    /// could predate the quit save of a duplicate session (G2).
    skip: u32,
    /// Once the data loaded, the spawn being prepared (`game::spawn_prep`); the load timeout
    /// no longer applies.
    spawn: Option<spawn_prep::Preparation>,
    /// A join from configuration whose data cannot be placed: the gate opened and the client
    /// is kicked with this reason once it finished configuration, in the play state, as
    /// vanilla's `spawnPlayer` failure does.
    refusal: Option<TextComponent>,
}

/// The connection of a join that has not entered the game.
struct Joiner {
    /// The connection.
    connection: ConnectionId,
    /// The player's profile.
    profile: plank_types::GameProfile,
    /// The client's address (the spawn log line, IP bans).
    address: Option<std::net::SocketAddr>,
    /// The play request, once the client finished configuration.
    play: Option<JoinRequest>,
    /// The configuration phase's gate, while the network holds the client there.
    gate: Option<flume::Sender<SpawnGate>>,
}

impl Joiner {
    /// A join from a client that finished configuration.
    fn playing(request: JoinRequest) -> Self {
        Self {
            connection: request.connection,
            profile: request.profile.clone(),
            address: request.address,
            play: Some(request),
            gate: None,
        }
    }

    /// A client in the configuration phase whose spawn is prepared first.
    fn configuring(request: SpawnRequest) -> Self {
        Self {
            connection: request.connection,
            profile: request.profile,
            address: request.address,
            play: None,
            gate: Some(request.gate),
        }
    }

    /// The address for log lines: `local` without one, `IP hidden` when `log-ips` is off.
    fn address_text(&self, log_ips: bool) -> String {
        self.address.map_or_else(
            || "local".to_owned(),
            |address| {
                if log_ips {
                    address.to_string()
                } else {
                    "IP hidden".to_owned()
                }
            },
        )
    }

    /// Disconnects the joiner: a play `Disconnect` once the client is in play, else the
    /// configuration `disconnect` through the gate.
    fn kick(&self, reason: TextComponent) {
        if let Some(request) = &self.play {
            kick_request(request, reason);
        } else if let Some(gate) = &self.gate {
            debug!(
                "refusing {} (connection {}) in configuration: {}",
                log_text(&self.profile.name),
                self.connection,
                log_line(&commands::render_english(&reason))
            );
            let _ = gate.send(SpawnGate::Refused(reason));
        }
    }
}

/// Everything the game owns. Only the game thread touches it.
pub(crate) struct ServerState {
    settings: Arc<ServerSettings>,
    shared: Arc<SharedState>,
    /// The level the game is working on: the overworld, except while a tick phase or a
    /// player's packet runs in another level (`levels`, M12).
    world: World,
    /// The other loaded levels, and the players set aside while the game works on one level.
    levels: levels::Levels,
    /// Set while a level ticks with the other levels' players set aside.
    in_level_tick: bool,
    /// Set while a command's view has every player back (`commands::level_change`).
    command_view: bool,
    /// How many command views were opened (tests).
    #[cfg(test)]
    command_views: u32,
    storage: Arc<dyn WorldStorage>,
    /// The auth adapters (profile-key set and name cache) and the plugin host's hooks.
    ports: AppPorts,
    /// Where off-thread completions go (the game loop's inbox sink), for the
    /// commands that ask a worker: `/fetchprofile`'s lookups. Set by the loop.
    io_sink: Option<Arc<dyn IoCompletionSink>>,
    players: FxHashMap<ConnectionId, Player>,
    /// Joins waiting for their player data, by UUID (at most one per UUID).
    pending: FxHashMap<Uuid, PendingJoin>,
    /// The UUID of each pending join's connection, so a `Leave` finds it.
    pending_by_conn: FxHashMap<ConnectionId, Uuid>,
    /// Player loads requested and not yet completed, per UUID (see [`PendingJoin::skip`]).
    outstanding_loads: FxHashMap<Uuid, u32>,
    /// Respawns waiting for their chunks, with their world spawn walk once begun
    /// (M12 SP, `player::respawn_hold`).
    held_respawns: FxHashMap<ConnectionId, Option<player::HeldWalk>>,
    /// The last computed sleep counts (`SleepStatus`: active, sleeping) the level worked
    /// on last announced from; the status is announced again only when they change.
    sleep_status: (i32, i32),
    /// The rolling player autosave (R66).
    player_saves: PlayerSaveSchedule,
    /// When the last panic-triggered full save ran (`None` before the first panic).
    last_panic_save: Option<Instant>,
    /// Counts players dropping right after joining (`game::join_guard`).
    join_guard: join_guard::JoinLoopGuard,
    /// The tab list latency broadcast timer (D14).
    latency_timer: chat::LatencyTimer,
    /// Players seeing each other and the locator bar (M4 W1-A).
    tracking: tracking::Tracking,
    tick_count: u64,
    /// Consecutive ticks with no player, for `pause-when-empty-seconds`.
    empty_ticks: u64,
    /// The ticks spent paused, which `tick_count` leaves out.
    paused_ticks: u64,
    started: Instant,
    tick_times: TickTimes,
    /// The command registry and its encoded trees (M6 W1-A), shared with running commands.
    commands: Arc<commands::CommandRegistry>,
    /// Per-player command throttles and suggestion queues (M6 D9).
    command_players: FxHashMap<ConnectionId, commands::suggest::PlayerCommandState>,
    /// Commands waiting for an asynchronous completion (M6 D18).
    pending_commands: commands::dispatch::PendingCommands,
    /// The quota of the command execution in progress (vanilla's `ExecutionContext`), shared
    /// by the commands it dispatches and by a pending continuation.
    command_quota: Option<commands::dispatch::CommandQuota>,
    /// Operators, whitelist and bans (M6 W1-C).
    admin: AdminState,
    /// `/tick`: rate, freeze, step and sprint (M6 D16).
    tick_rate: TickRateManager,
    /// The player idle timeout in minutes (`player-idle-timeout`, `/setidletimeout`).
    player_idle_timeout: i32,
    /// The last 100 tick durations for `/tick query`.
    tick_samples: TickSamples,
    /// The tick history for `/plank tps`.
    tick_history: tick_history::TickHistory,
    /// Block changes waiting for the broadcast, the rules' outbox and the acks (M7 D6, D7).
    block_changes: block_world::BlockChanges,
    /// The last snapshot's spawn protections and the facts they were computed from
    /// (`block_world::SpawnProtectionsCache`), reused while they still match.
    spawn_protections_cache: block_world::SpawnProtectionsCache,
    /// Item entity state outside the chunks: the drop limits (M7 D26).
    entities: entities::Entities,
    /// Natural-spawn cadence, nearby-player buckets and cancellation backoff (M11b).
    spawning: spawning::SpawnScheduler,
    /// Digging states and the drop random (M7 D12, D16).
    interaction: interaction::InteractionState,
    /// Open containers: decoded contents, viewers and lids (M7 D22).
    containers: containers::Containers,
    /// Debug subscriptions (M9 D30).
    debug: debug::DebugSubscriptions,
    /// Plugin message channels and the players' registered channels (ADR 0022).
    channels: channels::Channels,
    /// Statistics and advancement triggers queued by the world rules.
    awards: advancements::SharedAwards,
    /// Objectives, scores, display slots and teams (v1 scoreboard).
    scoreboard: scoreboard::ScoreboardState,
    /// A store-score callback hit a read-only objective during the running command
    /// (vanilla's `ScoreAccess.set` throws there; the dispatcher reports it after).
    store_readonly_error: bool,
    /// The server's stopwatches (`/stopwatch`, `execute if stopwatch`).
    stopwatches: stopwatches::Stopwatches,
    /// The command storage (`/data ... storage`).
    command_storage: command_storage::CommandStorage,
    /// Custom boss bars (`/bossbar`), keyed by identifier.
    custom_bossbars:
        std::collections::BTreeMap<String, plank_game::entity::boss_bar::CustomBossBar>,
    /// Lockstep test mode (ADR 0029): `Some` only when `ServerSettings::lockstep` is set.
    lockstep: Option<lockstep::Mode>,
    /// The server-wide map id counter (the `maps/last_id` saved data).
    map_index: plank_game::map::MapIndex,
    /// The structure template manager's cache (`StructureTemplateManager`): templates by
    /// id, `None` for an id no source has (cached, as vanilla caches the miss).
    structure_templates: FxHashMap<String, Option<structure_blocks::TemplateData>>,
    /// The server-wide map store (`maps/<id>` saved data, one store for every level, like
    /// the official server's server-wide `SavedDataStorage`).
    maps: map::Maps,
}

/// The server-wide map store of an opened world: every stored map that decodes, in id order.
fn stored_maps(info: &plank_ports::WorldInfo) -> map::Maps {
    let mut maps = map::Maps::new();
    for (id, stored) in &info.maps {
        match plank_game::map::MapData::from_nbt(stored) {
            Ok(data) => maps.insert(*id, data),
            Err(error) => tracing::warn!("Ignoring map {id}: {error}"),
        }
    }
    maps
}

impl ServerState {
    /// A state with no admin lists (tests).
    #[cfg(test)]
    fn new(
        settings: Arc<ServerSettings>,
        shared: Arc<SharedState>,
        setup: WorldSetup,
        ports: AppPorts,
    ) -> Self {
        let admin = AdminState::new(
            &settings,
            Arc::clone(&shared),
            crate::admin::AdminSetup::default(),
        );
        Self::with_admin(settings, shared, setup, admin, ports)
    }

    fn with_admin(
        mut settings: Arc<ServerSettings>,
        shared: Arc<SharedState>,
        setup: WorldSetup,
        admin: AdminState,
        ports: AppPorts,
    ) -> Self {
        let WorldSetup {
            info,
            generator,
            other_levels,
            storage,
            features,
        } = setup;
        let tuning = settings.storage;
        let lockstep = settings.lockstep.clone().map(lockstep::Mode::new);
        let world_seed = info.seed;
        // The root `scoreboard.dat` is global, not per level: read it before the world moves
        // the info.
        let scoreboard = scoreboard::ScoreboardState::from_saved(info.scoreboard.as_ref());
        // The stopwatches are global too: timers re-anchor at this start.
        let stopwatches =
            stopwatches::Stopwatches::from_saved(info.stopwatches.as_ref(), monotonic_ms());
        let command_storage = command_storage::CommandStorage::from_saved(&info.command_storage);
        let custom_bossbars = boss::read_custom_boss_bars(info.custom_boss_events.as_ref());
        let max_chained_neighbor_updates = settings.max_chained_neighbor_updates;
        let player_idle_timeout = settings.player_idle_timeout;
        let mut world = World::overworld(&info, generator, settings.view_distance, &tuning);
        // The `[light]` table of `plank.toml` (M8 D34, D36).
        world.chunks.set_light_settings(settings.light);
        // Vanilla's `isDebug` belongs to the world: every level of a debug world is one.
        let debug_blocks = world.generator.debug_blocks();
        world.set_debug(debug_blocks);
        if info.created && debug_blocks.is_some() {
            // Vanilla's `setupDebugLevel`: a new debug world's default game mode is spectator.
            Arc::make_mut(&mut settings).game_mode = plank_types::GameMode::Spectator;
        }
        // ADR 0022: the plugin host's hooks and channels.
        let hooks = Arc::clone(&ports.hooks);
        let channels = channels::Channels::from_host(ports.plugins.as_ref());
        let awards = advancements::SharedAwards::default();
        let mut state = Self {
            world,
            levels: levels::Levels::default(),
            in_level_tick: false,
            command_view: false,
            #[cfg(test)]
            command_views: 0,
            player_saves: PlayerSaveSchedule::new(
                tuning.autosave_period_ticks,
                tuning.max_player_saves_per_tick,
            ),
            last_panic_save: None,
            join_guard: join_guard::JoinLoopGuard::default(),
            storage,
            settings,
            shared,
            ports,
            io_sink: None,
            players: FxHashMap::default(),
            pending: FxHashMap::default(),
            pending_by_conn: FxHashMap::default(),
            outstanding_loads: FxHashMap::default(),
            held_respawns: FxHashMap::default(),
            sleep_status: (0, 0),
            latency_timer: chat::LatencyTimer::default(),
            tracking: tracking::Tracking::default(),
            tick_count: 0,
            empty_ticks: 0,
            paused_ticks: 0,
            started: Instant::now(),
            tick_times: TickTimes::default(),
            commands: Arc::new(commands::CommandRegistry::vanilla_with(lockstep.is_some())),
            command_players: FxHashMap::default(),
            pending_commands: commands::dispatch::PendingCommands::default(),
            command_quota: None,
            admin,
            tick_rate: TickRateManager::default(),
            player_idle_timeout,
            tick_samples: TickSamples::default(),
            tick_history: tick_history::TickHistory::default(),
            // Vanilla seeds the level's randoms from the clock (M9 D12).
            block_changes: {
                let mut changes =
                    block_world::BlockChanges::new(max_chained_neighbor_updates, now_ms());
                if let Some(features) = features {
                    changes.context.features = features;
                }
                changes.context.hooks = hooks;
                // `MinecraftServer.randomSequences`: seeded with the world seed, then handed
                // from level to level (`BlockChanges::hand_over_shared`).
                changes.context.loot_sequences =
                    RandomSequences::from_saved(world_seed, info.random_sequences.as_ref());
                changes.context.award = Box::new(awards.clone());
                changes
            },
            spawn_protections_cache: block_world::SpawnProtectionsCache::default(),
            entities: entities::Entities::default(),
            spawning: spawning::SpawnScheduler::from_saved(info.wandering_trader.as_ref()),
            interaction: interaction::InteractionState::new(world_seed),
            containers: containers::Containers::default(),
            debug: debug::DebugSubscriptions::default(),
            channels,
            awards,
            scoreboard,
            store_readonly_error: false,
            stopwatches,
            command_storage,
            custom_bossbars,
            lockstep,
            map_index: plank_game::map::MapIndex::with_last(info.last_map_id),
            structure_templates: FxHashMap::default(),
            maps: stored_maps(&info),
        };
        state.apply_server_settings();
        state.load_saved_levels(other_levels, &info, &tuning, debug_blocks);
        state
    }

    /// M12: the other levels the world stores, in vanilla's order, then the locator bar
    /// from the stored rule. Split out of [`Self::with_admin`], which only builds the
    /// overworld state.
    fn load_saved_levels(
        &mut self,
        other_levels: Vec<(LevelId, Arc<dyn plank_ports::ChunkGenerator>)>,
        info: &plank_ports::WorldInfo,
        tuning: &crate::StorageTuning,
        debug_blocks: Option<plank_world::DebugBlocks>,
    ) {
        for (level, generator) in other_levels {
            if level == LevelId::OVERWORLD || info.generator_of(level).is_none() {
                warn!("Ignoring a generator for level {level:?}, which the world does not store");
                continue;
            }
            let view_distance = self.settings.view_distance;
            let Some(mut world) = World::new(level, info, generator, view_distance, tuning) else {
                warn!("Level {level:?} has no dimension type; it is not loaded");
                continue;
            };
            world.chunks.set_light_settings(self.settings.light);
            world.set_debug(debug_blocks);
            self.add_level(world);
        }
        let bar = self.world.level_state.rules().get_bool("locator_bar");
        self.tracking.set_locator_bar(bar, &mut self.players);
        // Every level is loaded now: the load computes their monster flag.
        self.update_mob_spawning_flags();
    }

    /// Applies the settings the world setup reads at load: the broadcast range
    /// percentage on the tracker and `max-world-size` as the overworld border's
    /// absolute maximum (Paper applies it to the overworld only).
    fn apply_server_settings(&mut self) {
        self.tracking
            .set_broadcast_range_percentage(self.settings.broadcast_range_percentage());
        self.tracking
            .set_server_view_distance(i32::from(self.settings.view_distance));
        self.world
            .chunks
            .world_border
            .set_absolute_max_size(self.settings.max_world_size);
    }

    /// Starts the generation workers (ADR 0004) when a level's generator is slow
    /// ([`plank_ports::ChunkGenerator::offload`]): one pool for every level, each level with
    /// its own queue (`chunks::generation`).
    fn offload_generation(&mut self, io_sink: &Arc<dyn IoCompletionSink>) {
        let mut worlds = self.worlds_mut();
        worlds.retain(|world| world.generator.offload());
        if worlds.is_empty() {
            return;
        }
        let cpus = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
        let pool = chunks::GenerationPool::new(io_sink, (cpus / 2).clamp(1, 4));
        for world in worlds {
            let queue = pool.queue(&world.generator);
            world.chunks.offload_generation(queue);
        }
    }

    /// The player idle timeout in minutes (`MinecraftServer.playerIdleTimeout`).
    #[cfg(test)]
    pub(crate) fn player_idle_timeout(&self) -> i32 {
        self.player_idle_timeout
    }

    /// `MinecraftServer.setPlayerIdleTimeout`.
    pub(crate) fn set_player_idle_timeout(&mut self, minutes: i32) {
        self.player_idle_timeout = minutes;
    }

    fn handle(&mut self, message: Inbound, now: Instant) {
        match message {
            Inbound::PrepareSpawn(request) => self.prepare_spawn(request),
            Inbound::DisconnectDuplicates { profile, gate } => {
                self.disconnect_duplicates(&profile);
                let _ = gate.send(());
            }
            Inbound::Join(request) => self.join(request, now),
            Inbound::Packet { connection, packet } => self.handle_packet(connection, packet),
            Inbound::Kick { connection, reason } => {
                if let Some(player) = self.players.get_mut(&connection)
                    && !player.is_disconnected()
                {
                    player.kick(reason);
                }
            }
            Inbound::Leave { connection } => self.remove(connection, "Disconnected"),
            Inbound::Lost { connection, reason } => self.remove(connection, &reason),
            Inbound::Io(completion) => self.complete(completion, now),
            Inbound::Console { line } => {
                self.console_command(&line);
                self.flush_players();
            }
            Inbound::Rcon { id, command, reply } => {
                self.rcon_command(id, &command, reply);
                self.flush_players();
            }
            Inbound::Shutdown => {}
        }
    }

    /// Flushes every player's queued packets. A command run between ticks (console, RCON)
    /// reaches the clients at once, as Paper's out-of-tick sends do, not with the next tick's
    /// flush (M10 W5: a client with `immediate_respawn` answers the death before the next
    /// tick).
    fn flush_players(&mut self) {
        for player in self.players.values_mut() {
            player.flush();
        }
    }

    /// Dispatches a play packet in the sender's level (M12, `levels`): chat in no level,
    /// commands in the player's level with every player visible (selectors), movement and the
    /// connection's own packets in the player's level, and every other packet (it touches the
    /// level's blocks, entities or menus) with the other levels' players set aside.
    fn handle_packet(&mut self, connection: ConnectionId, packet: play::Serverbound) {
        use play::Serverbound as S;
        // A kicked connection's reader stops, but packets it already queued are still
        // ahead of the kick here: drop them before any level is parked for them.
        if self
            .players
            .get(&connection)
            .is_some_and(Player::is_disconnected)
        {
            return;
        }
        let Some(level) = self.player_level(connection) else {
            self.handle_packet_in_level(connection, packet);
            return;
        };
        let park = match &packet {
            S::Chat(_) | S::ChatAck(_) | S::ChatSessionUpdate(_) => {
                self.handle_packet_in_level(connection, packet);
                return;
            }
            S::ChatCommand(_)
            | S::ChatCommandSigned(_)
            | S::CommandSuggestion(_)
            | S::AcceptTeleportation(_)
            | S::MovePlayerPos(_)
            | S::MovePlayerPosRot(_)
            | S::MovePlayerRot(_)
            | S::MovePlayerStatusOnly(_)
            | S::ClientTickEnd(_)
            | S::KeepAlive(_)
            | S::ResourcePack(_)
            // A respawn may cross levels (`player::respawn`).
            | S::ClientCommand(_) => false,
            _ => true,
        };
        self.in_level(level, park, |state| {
            state.handle_packet_in_level(connection, packet);
        });
        // Level changes the packet asked for while players were parked.
        self.run_queued_level_work();
    }

    /// Dispatches a play packet in the level worked on. Chat reaches every player (and needs
    /// the auth ports), so it is handled here (`game::chat`); everything else goes to the
    /// sender's [`Player`].
    #[allow(
        clippy::too_many_lines,
        reason = "one arm per packet family, each a few lines"
    )]
    fn handle_packet_in_level(&mut self, connection: ConnectionId, packet: play::Serverbound) {
        use play::Serverbound as S;
        // The writer's close stops the adapter's reader, but packets already queued in
        // the inbox still arrive here: never let a kicked connection drive chat, relay,
        // caches or sessions (the reader applies the packet limiter first).
        if self
            .players
            .get(&connection)
            .is_some_and(Player::is_disconnected)
        {
            return;
        }
        // A player whose exit from the end waits for chunks has left the end: nothing it
        // sends acts on the world until it arrives (`player::respawn_hold`).
        if self
            .players
            .get(&connection)
            .is_some_and(Player::awaiting_exit)
            && !passes_while_waiting(&packet)
        {
            // The client predicted its block changes: the acknowledgement takes them back.
            if let Some(sequence) = predicted_sequence(&packet) {
                self.block_changes.ack(connection, sequence);
            }
            return;
        }
        // Paper's `isImmobile` returns: a packet of these kinds from a dead or sleeping
        // player, or from one in the end credits, does nothing at all, with no
        // acknowledgement and no action time.
        if ignored_when_immobile(&packet)
            && self
                .players
                .get(&connection)
                .is_some_and(|player| inventory::player_state(player).immobile)
        {
            return;
        }
        // Paper's all-packets limiter runs on the network readers (play and
        // configuration), the only paths packets reach this loop by, so a packet
        // handled here has already been counted there.
        // `ServerPlayer.resetLastActionTime`: the packet kinds vanilla counts as an
        // action for the idle kick. Chat resets inside `chat::handle_chat`
        // (`tryHandleChat`) and movement inside the player (`handlePlayerKnownMovement`);
        // keep-alives and `handleClientTickEnd` never do.
        if matches!(
            packet,
            S::Attack(_)
                | S::ChatCommand(_)
                | S::ChatCommandSigned(_)
                | S::ClientCommand(_)
                | S::ContainerButtonClick(_)
                | S::ContainerClick(_)
                | S::Interact(_)
                | S::PlaceRecipe(_)
                | S::PlayerAction(_)
                | S::PlayerCommand(_)
                | S::PlayerInput(_)
                | S::Punch(_)
                | S::SetCarriedItem(_)
                | S::SignUpdate(_)
                | S::SpectatorAction(_)
                | S::UseItem(_)
                | S::UseItemOn(_)
        ) && let Some(player) = self.players.get_mut(&connection)
        {
            player.reset_last_action(now_ms());
        }
        match packet {
            S::Chat(chat) => {
                let enforce = self.enforces_secure_chat();
                let scope = self.hook_scope();
                let uuid = self.players.get(&connection).map(Player::uuid);
                let is_op = uuid.is_some_and(|uuid| self.is_op(uuid));
                chat::handle_chat(
                    &mut self.players,
                    connection,
                    &chat,
                    now_ms(),
                    enforce,
                    is_op,
                    self.ports.hooks.as_ref(),
                    scope,
                );
            }
            S::ChatAck(ack) => chat::handle_ack(&mut self.players, connection, &ack),
            // The common listener's pack answer, in play as in configuration: declining a
            // required pack disconnects; every other answer only logs nothing and passes.
            S::ResourcePack(response)
                if response.action.0
                    == plank_protocol::packets::configuration::resource_pack_action::DECLINED
                    && self
                        .settings
                        .resource_pack
                        .as_ref()
                        .is_some_and(|pack| pack.required) =>
            {
                if let Some(player) = self.players.get(&connection) {
                    info!(
                        "Disconnecting {} due to resource pack {} rejection",
                        log_text(player.name()),
                        response.id
                    );
                }
                if let Some(player) = self.players.get_mut(&connection) {
                    player.kick(TextComponent::translatable(
                        "multiplayer.requiredTexturePrompt.disconnect",
                        vec![],
                    ));
                }
            }
            S::ResourcePack(_) => {}
            S::ChatSessionUpdate(update) => {
                let authority = Arc::clone(&self.ports.profile_keys);
                chat::handle_session_update(
                    &mut self.players,
                    connection,
                    &update,
                    authority.as_ref(),
                );
            }
            // M6 W1-A: commands and suggestions; a signed command's acknowledgements are
            // validated by the signed chat state first (M5).
            S::ChatCommand(command) => self.player_command(connection, &command.command.0),
            S::ChatCommandSigned(command) => self.player_signed_command(connection, &command),
            S::CommandSuggestion(request) => {
                self.suggestion_request(connection, request.id.0, request.command.0);
            }
            // M7 W3-I: inventory packets (their drops go to the world outbox).
            S::SetCarriedItem(_)
            | S::SetCreativeModeSlot(_)
            | S::ContainerClick(_)
            | S::ContainerClose(_)
            | S::PickItemFromBlock(_)
            | S::PickItemFromEntity(_)
            | S::BundleItemSelected(_) => {
                inventory::handlers::handle_packet(self, connection, packet);
            }
            // M9b D35: the lectern menu's buttons (other button menus do not exist yet).
            S::ContainerButtonClick(p) => {
                containers::button_click(self, connection, p.container_id.0, p.button_id.0);
            }
            // v1 menus: the anvil's rename field and the beacon's effect selection.
            S::RenameItem(p) => workstations::rename(self, connection, &p.name.0),
            S::SetBeacon(p) => workstations::set_beacon(
                self,
                connection,
                p.primary.map(|id| id.0),
                p.secondary.map(|id| id.0),
            ),
            // M11e ME: the merchant screen's offer selection.
            S::SelectTrade(p) => {
                village::merchant::select_trade(self, connection, p.item.0);
            }
            // The F3+I tag queries (answered to a gamemaster) and the game rules screen.
            S::BlockEntityTagQuery(query) => self.block_entity_tag_query(connection, &query),
            S::EntityTagQuery(query) => self.entity_tag_query(connection, query),
            S::SetGameRule(packet) => self.set_game_rule_packet(connection, &packet),
            S::JigsawGenerate(packet) => {
                jigsaw_blocks::jigsaw_generate(self, connection, &packet);
            }
            S::SetJigsawBlock(packet) => {
                jigsaw_blocks::set_jigsaw_block(self, connection, &packet);
            }
            S::SetStructureBlock(packet) => {
                structure_blocks::set_structure_block(self, connection, &packet);
            }
            // M9 R8: the crafter menu's slot toggles.
            S::ContainerSlotStateChanged(p) => containers::slot_state_changed(
                self,
                connection,
                p.container_id.0,
                p.slot_id.0,
                p.new_state,
            ),
            // M7 W4-N: recipe book packets.
            S::PlaceRecipe(_) | S::RecipeBookChangeSettings(_) | S::RecipeBookSeenRecipe(_) => {
                recipes::handle_packet(self, connection, &packet);
            }
            // The advancement screen's selected tab.
            S::SeenAdvancements(p) => self.seen_advancements(connection, p.action, p.tab.as_ref()),
            S::PlayerAction(ref action)
                if action.action == play::block::PlayerActionKind::SwapItemWithOffhand =>
            {
                inventory::handlers::handle_packet(self, connection, packet);
            }
            // M7 W3-K: drop one item or the whole stack from the hand (`entities::drops`).
            S::PlayerAction(action)
                if matches!(
                    action.action,
                    play::PlayerActionKind::DropItem | play::PlayerActionKind::DropAllItems
                ) =>
            {
                let all = action.action == play::PlayerActionKind::DropAllItems;
                self.drop_from_hand(connection, all);
            }
            // 26.4's CANCEL_USE_ITEM (7): `Player.cancelUsingItem` = `stopUsingItem`, without
            // the item's release. 26.3 has no such action, so its wire can never produce it.
            S::PlayerAction(action) if action.action == play::PlayerActionKind::CancelUseItem => {
                self.stop_using_item(connection);
            }
            // M10 (D29, D32, D35, D36, D38): combat, respawn, releasing the used item and the
            // spear stab.
            ref packet if combat::is_combat_packet(packet) => {
                self.handle_combat_packet(connection, packet);
            }
            // M7 W3-J: digging (the other actions join this dispatch).
            S::PlayerAction(action) => self.handle_player_action(connection, action),
            // M7 W4-L: block use and placement, items used in the air, sign text.
            S::UseItemOn(packet) => self.handle_use_item_on(connection, &packet),
            S::UseItem(packet) => self.handle_use_item(connection, &packet),
            S::SignUpdate(packet) => self.handle_sign_update(connection, &packet),
            S::SetCommandBlock(packet) => self.handle_set_command_block(connection, &packet),
            S::SetCommandMinecart(packet) => self.handle_set_command_minecart(connection, &packet),
            S::EditBook(packet) => self.handle_edit_book(connection, &packet),
            // M9 D30: the `minecraft:debug_subscription` ids a client asks for (kept per
            // connection; only operators receive the events).
            S::DebugSubscriptionRequest(request) => self.request_debug_subscriptions(
                connection,
                request.subscriptions.iter().map(|id| id.0).collect(),
            ),
            // ADR 0022: plugin messages, routed by channel (`channels`).
            S::CustomPayload(packet) => self.custom_payload(connection, packet),
            // Plank never asks for the switch back to the configuration state from play:
            // the official listener throws on the acknowledgement and the connection is
            // closed with the generic internal-exception reason.
            S::ConfigurationAcknowledged(_) => {
                if let Some(player) = self.players.get_mut(&connection) {
                    player.kick(TextComponent::translatable(
                        "disconnect.genericReason",
                        vec![TextComponent::text(
                            "Internal Exception: configuration acknowledgement was not \
                             requested",
                        )],
                    ));
                }
            }
            // No cookie was asked for in play: disconnect with the unexpected-query
            // message, as the official common listener does in both versions.
            S::CookieResponse(_) => {
                if let Some(player) = self.players.get_mut(&connection) {
                    player.kick(TextComponent::translatable(
                        "multiplayer.disconnect.unexpected_query_response",
                        vec![],
                    ));
                }
            }
            // M11d SK-R: the client's vehicle move (validated with Paper's rules).
            S::MoveVehicle(packet) => riding::on_move_vehicle(self, connection, &packet),
            // The controlling rider's paddle report for its boat.
            S::PaddleBoat(packet) => riding::on_paddle_boat(self, connection, &packet),
            // The spectator teleport and the gamemode/difficulty switchers (each with its
            // operator check).
            S::TeleportToEntity(packet) => {
                self.on_teleport_to_entity(connection, &packet);
            }
            S::ChangeGameMode(packet) => {
                self.on_change_game_mode(connection, &packet);
            }
            S::ChangeDifficulty(packet) => {
                self.on_change_difficulty(connection, &packet);
            }
            S::LockDifficulty(packet) => {
                self.on_lock_difficulty(connection, &packet);
            }
            S::PingRequest(packet) => {
                self.on_ping_request(connection, &packet);
            }
            // Leaving a bed: the client's "Leave Bed" button.
            S::PlayerCommand(command)
                if command.action.0 == play::player_command_action::STOP_SLEEPING =>
            {
                self.wake_player(connection, false, true);
            }
            // M11d SK-R: the jump bar's start and stop commands.
            S::PlayerCommand(command)
                if matches!(
                    command.action.0,
                    play::player_command_action::START_RIDING_JUMP
                        | play::player_command_action::STOP_RIDING_JUMP
                ) =>
            {
                riding::on_jump_command(
                    self,
                    connection,
                    command.action.0 == play::player_command_action::START_RIDING_JUMP,
                    command.data.0,
                );
            }
            // M11d HA: the mount screen on the inventory key (`HasCustomInventoryScreen`).
            S::PlayerCommand(command)
                if command.action.0 == play::player_command_action::OPEN_INVENTORY =>
            {
                riding::on_open_inventory(self, connection);
            }
            // Vanilla's server only logs a custom click action
            // (`MinecraftServer.handleCustomClickAction` at debug).
            S::CustomClickAction(action) => {
                debug!(
                    "Received custom click action {} with payload {:?}",
                    action.id,
                    action.payload.as_ref()
                );
            }
            packet => {
                let fall_flying = starts_fall_flying(&packet);
                let client_information = matches!(packet, S::ClientInformation(_));
                let Some(player) = self.players.get_mut(&connection) else {
                    return;
                };
                let hat = player.show_hat();
                // M4 W1-A: what entity tracking needs from the packet, and the position before.
                let input = tracking::PacketInput::of(&packet);
                let before = player.pos();
                player.handle_packet(packet, &self.world, &self.settings);
                if client_information {
                    // The status sample reads the shared list: republish the listing choice.
                    let (uuid, allows) = (player.uuid(), player.allows_listing());
                    if let Ok(mut players) = self.shared.players.lock() {
                        for entry in players.iter_mut() {
                            if entry.1 == uuid {
                                entry.2 = allows;
                            }
                        }
                    }
                }
                if let Some(center) = player.take_moved_chunk() {
                    // `ChunkMap.skipPlayer`: a spectator generates no chunks while the rule
                    // is off.
                    let ignored = player.is_spectator()
                        && !self
                            .world
                            .level_state
                            .rules()
                            .get_bool("spectators_generate_chunks");
                    self.world.chunks.move_player_with(
                        connection,
                        center,
                        self.tick_count,
                        ignored,
                    );
                }
                let hat_changed = player.show_hat() != hat;
                // M4 W1-A: sneaking, sprinting, arm swings and locator bar updates.
                self.tracking
                    .on_packet(connection, input, Some(before), &mut self.players);
                // M10 D25: the fall checks and movement exhaustion of the accepted moves.
                self.after_move_packet(connection);
                if hat_changed {
                    chat::broadcast_hat(&mut self.players, &mut self.levels.away, connection);
                }
                if fall_flying {
                    self.start_fall_flying(connection);
                }
            }
        }
    }

    /// Dispatches a storage completion. Failures were already logged by the adapter, so
    /// nothing is logged again here.
    fn complete(&mut self, completion: IoCompletion, now: Instant) {
        // M12: chunk completions go to their level, worked on or not.
        let now_tick = self.tick_count;
        match completion {
            IoCompletion::ChunkLoaded {
                key,
                result,
                entities,
                poi,
            } => {
                let mob_griefing = self.block_changes.context.rules.mob_griefing;
                if let Some(world) = self.level_world_mut(key.level) {
                    world.chunks.on_loaded_with_records(
                        key.pos,
                        result,
                        entities,
                        poi,
                        now_tick,
                        mob_griefing,
                    );
                }
            }
            IoCompletion::ChunkGenerated {
                key,
                request,
                chunk,
            } => {
                if let Some(world) = self.level_world_mut(key.level) {
                    world.chunks.on_generated(key.pos, request, chunk, now_tick);
                }
            }
            IoCompletion::RetrogenUpscaled {
                key,
                request,
                values,
            } => {
                if let Some(world) = self.level_world_mut(key.level) {
                    world
                        .chunks
                        .on_retrogen_upscaled(key.pos, request, values, now_tick);
                }
            }
            IoCompletion::EntitySaveFailed {
                key,
                request,
                error,
            } => {
                if let Some(world) = self.level_world_mut(key.level) {
                    world.chunks.on_entity_save_failed(key.pos, request, &error);
                }
            }
            IoCompletion::ChunkSaveFailed {
                key,
                request,
                error,
            } => {
                if let Some(world) = self.level_world_mut(key.level) {
                    world.chunks.on_save_failed(key.pos, request, &error);
                }
            }
            IoCompletion::PoiSaveFailed {
                key,
                request,
                error,
            } => {
                if let Some(world) = self.level_world_mut(key.level) {
                    world.chunks.on_poi_save_failed(key.pos, request, &error);
                }
            }
            IoCompletion::PlayerLoaded {
                uuid,
                result,
                at_ms,
            } => self.finish_join(uuid, result, at_ms, now),
            // M6 D18: `/save-all flush` waits for this (the flush token is its pending token).
            IoCompletion::Flushed { token } => {
                self.complete_command(commands::PendingToken(token), Box::new(()));
            }
            // `/fetchprofile` by name or id and the admin commands' offline-name lookup:
            // the lookup finished off-thread.
            IoCompletion::ProfileFetched { token, result } => {
                self.complete_command(commands::PendingToken(token), Box::new(result));
            }
            _ => {}
        }
    }

    /// A join from the network: the client finished configuration. A connection whose spawn
    /// was prepared in configuration ([`ServerState::prepare_spawn`]) is placed at once, after
    /// vanilla's checks at the end of configuration; any other join starts here
    /// ([`ServerState::begin_join`]) and is placed as soon as its data loads.
    fn join(&mut self, request: JoinRequest, now: Instant) {
        let Some(uuid) = self.pending_by_conn.get(&request.connection).copied() else {
            self.begin_join(Joiner::playing(request));
            return;
        };
        let Some(pending) = self.pending.get_mut(&uuid) else {
            self.pending_by_conn.remove(&request.connection);
            kick_request(&request, duplicate_login());
            return;
        };
        pending.joiner.play = Some(request);
        pending.joiner.gate = None;
        // The frontend already kicks joins once stopping is set (G12).
        if self.shared.stopping.load(Ordering::SeqCst) {
            self.refuse_pending(uuid, server_shutdown());
            return;
        }
        // Vanilla `handleConfigurationFinished`: a player with the same profile who came
        // online meanwhile refuses the new session; then `canPlayerLogin` again.
        if self.players.values().any(|player| player.uuid() == uuid) {
            self.refuse_pending(uuid, duplicate_login());
            return;
        }
        if let Some(reason) = self.login_refusal(uuid) {
            self.refuse_pending(uuid, reason);
            return;
        }
        if let Some(reason) = self
            .pending
            .get_mut(&uuid)
            .and_then(|pending| pending.refusal.take())
        {
            if let Some(pending) = self.pending.remove(&uuid) {
                self.pending_by_conn.remove(&pending.joiner.connection);
                pending.joiner.kick(reason);
            }
            return;
        }
        if self
            .pending
            .get(&uuid)
            .and_then(|pending| pending.spawn.as_ref())
            .is_some_and(spawn_prep::Preparation::is_ready)
        {
            self.place_prepared(uuid, now);
        }
    }

    /// `PrepareSpawnTask` (M12 SP): a client in the configuration phase. Its data loads like a
    /// join's, then the join waits for the chunks around its spawn (`game::spawn_prep`) before
    /// the gate lets configuration finish.
    fn prepare_spawn(&mut self, request: SpawnRequest) {
        self.begin_join(Joiner::configuring(request));
    }

    /// The login checks again, with the authoritative lists, for the join of `uuid` (M6 D12):
    /// sessions of the same player do not count towards the player limit; other joins
    /// waiting do.
    fn login_refusal(&mut self, uuid: Uuid) -> Option<TextComponent> {
        let (profile, address) = {
            let joiner = &self.pending.get(&uuid)?.joiner;
            (joiner.profile.clone(), joiner.address.map(|a| a.ip()))
        };
        let online = self.players.values().filter(|p| p.uuid() != uuid).count()
            + self.pending.keys().filter(|id| **id != uuid).count();
        self.admin.check_login(
            &profile,
            address,
            online,
            self.settings.max_players,
            now_ms(),
        )
    }

    /// Kicks a join whose data cannot be placed: at once when the client is in play; a join
    /// still in configuration has its gate opened and is kicked in the play state once it
    /// finished configuration (vanilla's `spawnPlayer` throws after the switch to play).
    fn refuse_after_configuration(
        &mut self,
        uuid: Uuid,
        mut pending: PendingJoin,
        reason: TextComponent,
    ) {
        if pending.joiner.play.is_some() {
            pending.joiner.kick(reason);
            return;
        }
        let opened = pending
            .joiner
            .gate
            .as_ref()
            .is_some_and(|gate| gate.send(SpawnGate::Ready).is_ok());
        if !opened {
            return;
        }
        pending.refusal = Some(reason);
        self.pending_by_conn.insert(pending.joiner.connection, uuid);
        self.pending.insert(uuid, pending);
    }

    /// Refuses the join of `uuid` with `reason` and forgets it.
    fn refuse_pending(&mut self, uuid: Uuid, reason: TextComponent) {
        if let Some(pending) = self.pending.remove(&uuid) {
            self.pending_by_conn.remove(&pending.joiner.connection);
            info!(
                "Disconnecting {} ({}): {}",
                log_text(&pending.joiner.profile.name),
                pending.joiner.address_text(self.settings.log_ips),
                log_line(&commands::render_english(&reason))
            );
            pending.joiner.kick(reason);
        }
    }

    /// `PlayerList.disconnectAllPlayersWithProfile`: kicks every online session of `profile`
    /// (and, in proxy online mode, every session of the same name ignoring case, D9) and
    /// removes it from the world at once.
    fn disconnect_duplicates(&mut self, profile: &GameProfile) {
        let same_name = self.settings.proxy_online_mode;
        let mut duplicates: Vec<ConnectionId> = self
            .players
            .iter()
            .filter(|(_, player)| {
                player.uuid() == profile.id
                    || (same_name && player.name().eq_ignore_ascii_case(&profile.name))
            })
            .map(|(connection, _)| *connection)
            .collect();
        duplicates.sort_unstable();
        for connection in duplicates {
            if let Some(player) = self.players.get_mut(&connection) {
                player.kick(duplicate_login());
            }
            self.remove(connection, "You logged in from another location");
        }
    }

    /// First half of a join (§6 data flow 3): resolve duplicates, then request the player's
    /// data. The player enters the game in [`ServerState::finish_join`].
    fn begin_join(&mut self, joiner: Joiner) {
        // The frontend already kicks joins once stopping is set; this covers a join that was
        // queued just before (G12).
        if self.shared.stopping.load(Ordering::SeqCst) {
            joiner.kick(server_shutdown());
            return;
        }
        let uuid = joiner.profile.id;
        // Read before any duplicate handling: the cache is advisory and only consulted here.
        let previous_name = self.ports.user_cache.previous_name(uuid);

        // M6 D12: the login checks again, with the authoritative lists (vanilla repeats
        // `canPlayerLogin` when configuration finishes: a ban, the whitelist or a full server
        // may have changed since the login). Sessions of the same player are replaced below,
        // so they do not count towards the player limit; joins waiting for their data do. A
        // join still in configuration is checked when it finishes (`join`), as vanilla does.
        let online = self.players.values().filter(|p| p.uuid() != uuid).count()
            + self.pending.keys().filter(|id| **id != uuid).count();
        let address = joiner.address.map(|address| address.ip());
        if joiner.play.is_some()
            && let Some(reason) = self.admin.check_login(
                &joiner.profile,
                address,
                online,
                self.settings.max_players,
                now_ms(),
            )
        {
            info!(
                "Disconnecting {} ({}): {}",
                log_text(&joiner.profile.name),
                joiner.address_text(self.settings.log_ips),
                log_line(&commands::render_english(&reason))
            );
            joiner.kick(reason);
            return;
        }

        // Vanilla `PlayerList.disconnectAllPlayersWithProfile`: an online player with the
        // same profile is kicked (and, in proxy online mode, also one with the same name
        // ignoring case, D9). Its quit save is submitted here, before the new load, so the
        // per-UUID FIFO makes the new session read it (G2).
        self.disconnect_duplicates(&joiner.profile);
        // A join still waiting for its data or its spawn is replaced; its load completes as
        // stale.
        if let Some(old) = self.pending.remove(&uuid) {
            self.pending_by_conn.remove(&old.joiner.connection);
            debug!(
                "{} (connection {}) replaced by a new login before they entered the game",
                log_text(&old.joiner.profile.name),
                old.joiner.connection
            );
            old.joiner.kick(duplicate_login());
        }

        let skip = self.outstanding_loads.get(&uuid).copied().unwrap_or(0);
        self.storage.load_player(PlayerLoadRequest {
            uuid,
            name: joiner.profile.name.clone(),
            online_mode: self.settings.online_mode,
        });
        *self.outstanding_loads.entry(uuid).or_insert(0) += 1;
        self.pending_by_conn.insert(joiner.connection, uuid);
        self.pending.insert(
            uuid,
            PendingJoin {
                joiner,
                previous_name,
                since_tick: self.loop_ticks(),
                skip,
                spawn: None,
                refusal: None,
            },
        );
    }

    /// Second half of a join: place the player from their data (R61-R63) or refuse them. A
    /// join held in configuration first waits for its spawn area (`game::spawn_prep`).
    fn finish_join(&mut self, uuid: Uuid, result: PlayerLoadResult, at_ms: i64, now: Instant) {
        if let Some(count) = self.outstanding_loads.get_mut(&uuid) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                self.outstanding_loads.remove(&uuid);
            }
        }
        let Some(pending) = self.pending.get_mut(&uuid) else {
            debug!("Dropping player data for {uuid}: the join was abandoned");
            return;
        };
        if pending.skip > 0 {
            pending.skip -= 1;
            return;
        }
        if pending.spawn.is_some() || pending.refusal.is_some() {
            debug!("Dropping player data for {uuid}: the join already has its data");
            return;
        }
        let Some(pending) = self.pending.remove(&uuid) else {
            return;
        };
        self.pending_by_conn.remove(&pending.joiner.connection);

        let levels = self
            .level_ids()
            .into_iter()
            .map(|level| (level, self.world_uuid_of(level)))
            .collect();
        let ctx = SpawnContext {
            spawn: self.world.level_state.spawn(),
            levels,
            default_mode: self.settings.game_mode,
            forced_mode: self
                .settings
                .force_gamemode
                .then_some(self.settings.game_mode),
            name: pending.joiner.profile.name.clone(),
        };
        match resolve_spawn(result, at_ms, &ctx) {
            Ok(spawn) => {
                if pending.joiner.play.is_none() {
                    // A join from configuration (`PrepareSpawnTask`): wait for the chunks.
                    self.start_spawn_preparation(uuid, pending, spawn);
                    return;
                }
                let PendingJoin {
                    joiner,
                    previous_name,
                    ..
                } = pending;
                if let Some(request) = joiner.play {
                    // No configuration, so no wait and no search for a first position
                    // (`game::spawn_prep`): only in-memory clients come this way.
                    self.place_player(request, spawn, now, previous_name.as_deref());
                }
            }
            Err(SpawnRejection::InvalidPlayerData(detail)) => {
                // Vanilla `PlayerList.placeNewPlayer` failure path; nothing is saved.
                error!(
                    "Couldn't place player in world: {}: {detail}",
                    log_text(&pending.joiner.profile.name)
                );
                let reason = TextComponent::translatable(
                    "multiplayer.disconnect.invalid_player_data",
                    vec![],
                );
                self.refuse_after_configuration(uuid, pending, reason);
            }
            Err(SpawnRejection::DataUnavailable(_)) => {
                // The adapter logged the I/O error; nothing is written or backed up (R61).
                let reason = TextComponent::text(DATA_UNAVAILABLE_MESSAGE);
                self.refuse_after_configuration(uuid, pending, reason);
            }
        }
    }

    /// Puts a player whose data resolved into the game, in their level: join sequence, join
    /// message and tab list (Paper's order, D12), chunk tickets and the rolling save timer.
    fn place_player(
        &mut self,
        request: JoinRequest,
        mut spawn: player_data::PlayerSpawn,
        now: Instant,
        previous_name: Option<&str>,
    ) {
        if !self.game_data_built(&request) {
            return;
        }
        if !self.has_level(spawn.level) {
            spawn.level = LevelId::OVERWORLD;
        }
        self.in_level(spawn.level, false, |state| {
            state.place_player_in_level(request, spawn, now, previous_name);
        });
    }

    /// Whether the running release's recipes and advancements stand; the first join builds
    /// them, and placing a player needs both. When one cannot be built the data is unusable:
    /// the joining client is told why and the server is asked to stop, so nothing of this
    /// player is loaded or saved.
    fn game_data_built(&mut self, request: &JoinRequest) -> bool {
        let version = plank_data::game_data::current();
        let built = plank_game::recipe::try_manager_of(version)
            .map(drop)
            .and_then(|()| plank_game::advancement::AdvancementManager::try_of(version).map(drop));
        let Err(error) = built else {
            return true;
        };
        error!(
            "Cannot place {}: {error}; stopping the server",
            log_text(&request.profile.name)
        );
        kick_request(
            request,
            TextComponent::text(format!("The server cannot load its game data: {error}")),
        );
        self.request_stop();
        false
    }

    /// `Entity.load`: the file's `Team` takes the player in, under its UUID as Paper's load
    /// names it.
    fn join_saved_team(&mut self, player: &mut Player, id: Uuid) {
        if let Some(team) = player.saved_team().map(str::to_owned)
            && self.scoreboard.board.team(&team).is_some()
        {
            let holder = id.hyphenated().to_string();
            self.scoreboard_change().join_team(&holder, &team);
            self.broadcast_scoreboard(&scoreboard::team_join(&team, &[holder]));
            player.mark_team_joined();
        }
    }

    /// [`Self::place_player`] once the game works on the player's level.
    fn place_player_in_level(
        &mut self,
        request: JoinRequest,
        spawn: player_data::PlayerSpawn,
        now: Instant,
        previous_name: Option<&str>,
    ) {
        // The entity id allocator is shared with the rules' entities (M10 D5).
        let entity_id = self.block_changes.context.entity_ids.next();
        let name = request.profile.name.clone();
        let id = request.profile.id;
        let connection = request.connection;
        let enforces_secure_chat = self.enforces_secure_chat();

        let mut player = Player::new(
            request,
            entity_id,
            spawn,
            now,
            self.tick_count,
            self.settings.chat_spam_threshold_seconds,
        );
        self.wake_loaded_player(&mut player);
        // M6 W1-A: the op level and the command tree for that level (D5).
        let op_level = self.op_level(id);
        let tree = self.commands.tree_packet(op_level);
        let levels = self.level_ids();
        // ADR 0022: the plugin channels go out right after the login packet.
        let channels = self.channels.announcement();
        player.send_join_sequence(
            &self.settings,
            &self.world,
            &levels,
            op_level,
            &tree,
            enforces_secure_chat,
            channels.as_ref(),
        );
        // `placeNewPlayer`'s `sendPostEffects`, for a file that names some.
        if !player.flags().post_effects.is_empty() {
            player.send_post_effects();
        }
        // M4 W1-A: the entity tracker and the locator bar learn about the new player (Paper
        // sends the others' waypoints here, before the tab list entries).
        self.tracking.set_team_colors(&self.scoreboard.board);
        self.tracking.add_player(&mut player, &self.players);
        self.join_saved_team(&mut player, id);
        // The scoreboard's objectives, scores, display slots and teams reach the newcomer.
        self.scoreboard.send_all(&mut player);
        let (pos, address, ticket_chunk) = (player.pos(), player.address(), player.ticket_chunk());
        self.players.insert(connection, player);
        // `onTrackingStart`: the level's sleeping player list learns of the newcomer.
        self.update_sleeping_player_list();
        // Custom boss bars the player's name belongs to show up (and send what they queued).
        self.show_custom_bossbars(connection);
        // M10 D27, D33: the saved effects reach the player.
        self.resend_player_effects(connection);
        // M10b (B22): the player's saved pearls come back.
        self.load_pearls(connection);
        // M11d SK-R3: the saved vehicle stack comes back and the player reattaches to it.
        riding::restore_root_vehicle(self, connection);

        // Join message to everyone (the newcomer included), the newcomer's tab list entry to
        // everyone, then the others' entries to the newcomer. Entity tracking pairs the
        // newcomer with its viewers afterwards (Paper `ChunkSource.addEntity`).
        let scope = self.hook_scope();
        chat::announce_join(
            &mut self.players,
            connection,
            previous_name,
            &self.scoreboard.board,
            self.ports.hooks.as_ref(),
            scope,
        );
        if let Some(player) = self.players.get_mut(&connection) {
            // Only a refused file makes the data read-only: the player is not left to think
            // this is a new character that will be kept.
            if player.persistence() == player_data::PlayerPersistence::ReadOnly {
                player.send(&play::SystemChat {
                    content: TextComponent::text(DATA_REFUSED_MESSAGE),
                    overlay: false,
                });
            }
            // Paper's second `initInventoryMenu` (window 0 again, state ids 3 and 4), after
            // the join message, the tab list and its second level-info burst (M7 W5).
            player.send_inventory_menu();
            player.flush();
        }
        // Record only after the join is accepted (design D12); a failed/abandoned join records
        // nothing.
        self.ports.user_cache.record(&name, id);

        info!(
            "{}",
            chat::spawn_log_line(
                &name,
                address,
                entity_id,
                self.world.name(),
                pos,
                self.settings.log_ips,
            )
        );
        // `ChunkMap.skipPlayer`: a spectator generates no chunks while the rule is off.
        let ignored = self
            .players
            .get(&connection)
            .is_some_and(Player::is_spectator)
            && !self
                .world
                .level_state
                .rules()
                .get_bool("spectators_generate_chunks");
        self.world
            .chunks
            .add_player_with(connection, ticket_chunk, self.tick_count, ignored);
        self.player_saves.joined(connection, self.tick_count);
        let allows_listing = self
            .players
            .get(&connection)
            .is_some_and(Player::allows_listing);
        if let Ok(mut players) = self.shared.players.lock() {
            players.push((name, id, allows_listing));
        }
        let who = plank_game::hooks::PlayerRef {
            entity_id,
            uuid: id.as_u128(),
        };
        let scope = self.hook_scope();
        self.ports
            .hooks
            .tell(scope, || plank_game::hooks::Observed::Joined(who));
    }

    /// The quit path (§6 data flow 7): save the player unless their data is read-only,
    /// release their chunk tickets and update the lists. A connection still waiting for its
    /// data is simply forgotten: nothing was spawned, so nothing is saved.
    fn remove(&mut self, connection: ConnectionId, reason: &str) {
        if let Some(uuid) = self.pending_by_conn.remove(&connection) {
            if let Some(pending) = self.pending.remove(&uuid) {
                debug!(
                    "{} left before they entered the game",
                    log_text(&pending.joiner.profile.name)
                );
            }
            return;
        }
        self.end_exit_wait_for_save(connection);
        // M12: the quit runs in the player's level (their chunk tickets and pearls are there).
        let Some(level) = self.player_level(connection) else {
            return;
        };
        if self
            .in_level(level, false, |state| {
                state.remove_placed(connection, reason);
            })
            .is_none()
        {
            warn!("Connection {connection} left while another level was being ticked");
        }
    }

    /// The quit path of a placed player, once the game works on the player's level.
    fn remove_placed(&mut self, connection: ConnectionId, reason: &str) {
        // `ServerPlayer.disconnect`: a sleeping player leaves its bed first.
        self.wake_player(connection, true, false);
        // M10b (B22): the player's pearls are taken for the save, then leave the level
        // (their `remove_entities` before the player's).
        self.save_pearls(connection);
        self.remove_pearls(connection);
        if let Some(entity_id) = self.players.get(&connection).map(Player::entity_id) {
            self.hide_custom_bossbars(entity_id);
        }
        // `PlayerList.remove`: `leave_game` is awarded before the save that persists it.
        self.award_stat(
            connection,
            plank_game::stat::StatKey::custom(plank_game::stat::custom::LEAVE_GAME),
            1,
        );
        let Some(mut player) = self.players.remove(&connection) else {
            return;
        };
        // The mobs it held drop their leads; a saved mob keeps the UUID and relinks.
        self.leash_holder_gone(player.uuid());
        // `onTrackingEnd`: the level's sleeping player list loses the player.
        self.update_sleeping_player_list();
        // A kick's reason stands: what ends the connection afterwards follows from it.
        let reason = player.kick_reason().unwrap_or(reason);
        info!(
            "{} lost connection: {}",
            log_text(player.name()),
            log_line(reason)
        );
        if let Some(count) = self
            .join_guard
            .left(player.uuid(), player.login_ms(), now_ms())
        {
            warn!(
                "{} disconnected {} times in a row within {} ms of joining; last packets sent: \
                 {}; this looks like a join loop (client crash, proxy or resource-pack problem)",
                log_text(player.name()),
                count,
                join_guard::FAST_LEAVE_MS,
                player.recent_packets().describe()
            );
        }
        self.command_players.remove(&connection);
        self.debug.player_left(connection);
        self.channels.player_left(connection);
        self.forget_raid_viewer(player.uuid().as_u128());
        self.entities.remove_player(connection);
        // Paper closes the open menu and drops the carried stack before the save (M7 D21).
        containers::player_left(self, connection, &mut player);
        let events = &mut self.block_changes.context.events;
        inventory::before_quit_save(events, &mut player);
        // M11d SK-R3: the ridden stack goes into `RootVehicle` and leaves the level.
        riding::save_root_vehicle(self, &mut player);

        save_player(self.storage.as_ref(), self.world.uuid, &player);
        inventory::after_quit_save(&mut self.block_changes.context.events, &mut player);
        self.player_saves.left(connection);
        self.world.chunks.remove_player(connection, self.tick_count);
        // Paper's quit order (D13): entities and waypoints first (M4 W1-A), then the tab list,
        // then the left message.
        self.tracking.remove_player(connection, &mut self.players);
        let scope = self.hook_scope();
        let board = &self.scoreboard.board;
        chat::announce_quit(
            &mut self.players,
            &player,
            board,
            self.ports.hooks.as_ref(),
            scope,
        );
        let who = plank_game::hooks::PlayerRef {
            entity_id: player.entity_id(),
            uuid: player.uuid().as_u128(),
        };
        self.ports
            .hooks
            .tell(scope, || plank_game::hooks::Observed::Quit(who));
        if let Ok(mut players) = self.shared.players.lock() {
            players.retain(|(_, id, _)| *id != player.uuid());
        }
    }

    /// The hooks' scope of the level worked on (ADR 0022).
    fn hook_scope(&self) -> plank_game::hooks::Scope {
        plank_game::hooks::Scope::level(self.world.name())
    }

    /// The effective secure-chat flag (design D6): the property, proxy online mode and a usable
    /// services key set, evaluated at the moment the flag is needed.
    fn enforces_secure_chat(&self) -> bool {
        self.settings.enforce_secure_profile
            && self.settings.proxy_online_mode
            && self.ports.profile_keys.available()
    }

    /// The game time from the level state (stored game time plus the ticks of this session).
    fn game_time(&self) -> i64 {
        self.world.level_state.game_time()
    }

    /// One tick, in the order of §4.2 with M9's phases (design D7; `level_tick`) and M10's
    /// (design D8, D47): 6a″ entity trackers, the 6b entity phase with drain 2b, the Spigot TNT
    /// counter reset after 6b′ and the 6b″ player living ticks.
    ///
    /// M12: steps 4b to 6d run once per loaded level, in vanilla's level order, each with the
    /// players of the other levels set aside (`levels`); a level other than the overworld with
    /// no loaded chunk and no player is skipped, since nothing can happen in it.
    /// `pause-when-empty-seconds`: with the threshold reached and no player online (and
    /// no sprint running), the world pauses (`paused` says what still runs), and entering
    /// the pause autosaves once: players, level data and the chunks of levels with saving on.
    fn paused_for_empty(&mut self) -> bool {
        let threshold = self.settings.pause_when_empty_seconds;
        if threshold <= 0 {
            self.empty_ticks = 0;
            return false;
        }
        if !self.players.is_empty() || self.tick_rate.is_sprinting() {
            self.empty_ticks = 0;
            return false;
        }
        self.empty_ticks += 1;
        let limit = u64::try_from(threshold).unwrap_or(0) * 20;
        if self.empty_ticks >= limit {
            if self.empty_ticks == limit {
                info!("Server empty for {threshold} seconds, pausing");
                commands::builtin::save_as_autosave(self);
            }
            return true;
        }
        false
    }

    /// The connection-side tick work that also runs while paused (`tickConnection`).
    fn tick_connections(&mut self, now: Instant) {
        self.expire_pending_joins();
        self.tick_spawn_preparations(now);
    }

    fn tick(&mut self, now: Instant) {
        if self.paused_for_empty() {
            self.tick_paused(now);
            return;
        }
        // 1. Time: the tick rate manager first, then game time, clocks and weather while the
        // game runs normally (M6 D16).
        self.tick_count += 1;
        self.tick_rate.tick();
        self.sync_team_rules();
        self.world.ticking = self.tick_rate.view();
        // Before the game time advances, as vanilla sends it before the levels tick.
        self.sync_game_time();
        self.tick_world_state();
        // Every level's world border advances, a moving one towards its target, but only
        // while the game runs normally (vanilla `ServerLevel.tick` calls
        // `getWorldBorder().tick()` inside its `runsNormally` gate, so `/tick freeze`
        // stops a moving border where it stands).
        if self.tick_rate.runs_normally() {
            for level in self.level_ids() {
                if let Some(world) = self.level_world_mut(level) {
                    world.chunks.world_border.tick();
                }
            }
        }
        let millis =
            u64::try_from(now.duration_since(self.started).as_millis()).unwrap_or(u64::MAX);

        // 2. Keep-alive and teleports.
        let runs_normally = self.tick_rate.runs_normally();
        for player in self.players.values_mut() {
            player.tick(now, millis, runs_normally);
        }
        // 2b. Command throttles and queued suggestion requests (M6 D9).
        self.tick_commands();

        // 3. Drop players whose connection is gone or who were kicked (the quit path saves).
        let mut gone: Vec<ConnectionId> = self
            .players
            .iter()
            .filter(|(_, p)| p.is_disconnected())
            .map(|(id, _)| *id)
            .collect();
        gone.sort_unstable();
        for connection in gone {
            self.remove(connection, "Disconnected");
        }

        // 4. Joins whose data did not arrive in time, then the joins waiting for their spawn
        // area (M12 SP; the configuration tick of `PrepareSpawnTask`).
        self.tick_connections(now);
        // Respawns waiting for their chunks (M12 SP).
        self.tick_held_respawns();

        // 4b–6d. Every level's phases.
        for level in self.level_ids() {
            // Records that moved or spawned where nothing loads, in an idle level too.
            if self.has_strays(level) {
                self.in_level(level, true, Self::settle_strays);
            }
            let idle = level != LevelId::OVERWORLD
                && self
                    .level_world(level)
                    .is_none_or(|world| world.is_idle(self.has_players_in(level)));
            if idle {
                continue;
            }
            self.in_level(level, true, |state| {
                state.in_level_tick = true;
                state.tick_level(now);
                state.in_level_tick = false;
            });
            // Level changes the level's tick asked for (portals), before the next level.
            self.run_queued_level_work();
        }

        // M12 Q2: the portal journeys, once every level ticked.
        self.tick_portal_journeys();

        // M9 D30: the debug subscriptions advance every tick, frozen or not.
        self.tick_debug_subscriptions();

        // 6c. Tab list latencies every 601 ticks (vanilla `PlayerList.tick`, D14).
        if self.latency_timer.tick() {
            chat::broadcast_latency(&mut self.players);
        }

        // 6d. Idle kicks (`ServerGamePacketListenerImpl.tick`): a player whose last
        // counted action is older than the timeout leaves, except the one watching
        // the end credits.
        if self.player_idle_timeout > 0 {
            let now = now_ms();
            let limit = i64::from(self.player_idle_timeout) * 60_000;
            let idle: Vec<ConnectionId> = self
                .players
                .iter()
                .filter(|(_, player)| {
                    let last = player.last_action_ms();
                    last > 0 && now - last > limit && !player.won_game()
                })
                .map(|(connection, _)| *connection)
                .collect();
            for connection in idle {
                if let Some(player) = self.players.get_mut(&connection) {
                    player.kick(TextComponent::translatable(
                        "multiplayer.disconnect.idling",
                        vec![],
                    ));
                }
            }
        }

        // 7. Rolling player saves (R66), each stamped with its level's world UUID.
        for connection in self.player_saves.due(self.tick_count) {
            self.save_in_place(connection);
        }

        // 8. Level autosave (R76).
        let period = self.settings.storage.autosave_period_ticks;
        if period > 0 && self.tick_count.is_multiple_of(period) {
            self.save_level();
        }

        // 9a. Block change acknowledgements (M7 D7), after everything else of the tick.
        broadcast::send_acks(&mut self.block_changes, &mut self.players);

        // 9. Flush.
        for player in self.players.values_mut() {
            player.flush();
        }
    }

    /// Saves a player who stays in the game: their pearls (M10b B22) and the stack they ride
    /// go with their data.
    pub(crate) fn save_in_place(&mut self, connection: ConnectionId) {
        let Some(level) = self.player_level(connection) else {
            return;
        };
        let world_uuid = self.world_uuid_of(level);
        self.in_level(level, false, |state| {
            state.save_pearls(connection);
            riding::save_player_riding(state, connection, world_uuid);
        });
    }

    /// The players' tracker tick (step 6b's tracking half): team colours first, then
    /// viewers, pairing and changes, with each vehicle's passenger list for the
    /// pairing bundles.
    fn tick_player_tracking(&mut self) {
        let is_26_4 = plank_data::game_data::current() == plank_data::GameVersion::V26_4;
        self.tracking.set_team_colors(&self.scoreboard.board);
        let mob_waypoints = self.mob_waypoint_views();
        let vehicle_passengers = self.vehicle_passenger_lists();
        self.tracking.tick(
            &mut self.players,
            &self.world.chunks,
            &mob_waypoints,
            &vehicle_passengers,
            is_26_4,
        );
    }

    /// Each stored vehicle's passenger list by its entity id, for a rider's pairing
    /// bundle (`sendPairingData` builds the packet from the vehicle).
    pub(super) fn vehicle_passenger_lists(&self) -> rustc_hash::FxHashMap<i32, Vec<i32>> {
        self.block_changes
            .context
            .entities
            .iter()
            .filter(|entity| !entity.base.passenger_ids.is_empty())
            .map(|entity| (entity.base.id, entity.base.passenger_ids.clone()))
            .collect()
    }

    /// Steps 4b to 6d of a tick for the level worked on, with only its players in view.
    #[allow(
        clippy::too_many_lines,
        reason = "the tick sequencer: one call per vanilla phase, in order"
    )]
    fn tick_level(&mut self, now: Instant) {
        // 4b. The rules' per-tick environment snapshot (M9b D4, D41): after the clocks and the
        // weather, before any phase reads it.
        self.refresh_environment();
        // Entities kept for a player's hurt are let go once it has been applied.
        self.block_changes.context.events.entities.forget_departed();
        // The level's sleep check (vanilla at the top of `ServerLevel.tick`): enough players
        // sleeping and deeply asleep skip the night.
        self.tick_level_sleep();
        // M10 D6: the players' proxies in the entity index, after this tick's moves and quits.
        self.file_player_proxies();

        // 5. Unloads, loads, generation and autosave.
        self.lockstep_tick_start();
        self.step_chunks(if self.tick_rate.runs_normally() {
            LifecycleStep::Running
        } else {
            LifecycleStep::Frozen
        });

        // 5a–5c (M9 D7): scheduled block and fluid ticks while the game runs normally, the
        // ticking-level update always, then random ticks.
        let runs = self.tick_rate.runs_normally();
        // A debug level ticks no blocks and no fluids, and has no random ticks.
        let ticks_blocks = runs && !self.world.is_debug();
        if ticks_blocks {
            self.tick_scheduled();
        }
        self.update_ticking_levels();
        // M12 (D3): the end's fight, without the dragon.
        self.tick_end_fight();
        // M11e: the level's raids, only while the game runs normally.
        if runs {
            self.tick_raids();
        }
        if runs {
            let players = self.player_facts();
            // Vanilla applies the 24-block spawn exclusion only in the respawn point's
            // own dimension.
            let spawn = self.world.level_state.spawn();
            let level_spawn = (spawn.level == self.world.level).then_some(spawn.pos);
            let game_time = self.game_time();
            self.spawning.tick(
                &mut self.world.chunks,
                &mut self.block_changes.context,
                &players,
                level_tick::tick_distance(&self.settings),
                level_spawn,
                game_time,
            );
        }
        if ticks_blocks {
            self.tick_random();
        }
        // M10 D8 (S1): the entities the block ticks spawned (falling blocks) pair at once,
        // before the chunk broadcast sends the cells they left.
        self.drain_entity_events();

        // 6a. Outbox drain 1 and the chunk broadcast (M7 D7): the outbox's packet side effects,
        // then the light updates of the holders whose light changed (M8 D35), then each changed
        // chunk's block updates and block entity data. Light work stays in the outbox until
        // step 6d.
        self.prepare_world_outbox();
        let item_events = broadcast::dispatch_events(
            &mut self.block_changes,
            &mut self.players,
            self.world.level,
            false,
            i32::from(self.settings.view_distance) * 16,
        );
        // M7 W3-K: the outbox's item spawns and block drops, after its packets.
        self.spawn_from_events(item_events);
        light::broadcast(&mut self.world.chunks, &mut self.players);
        broadcast::broadcast_block_changes(
            &mut self.block_changes,
            &self.world.chunks,
            &mut self.players,
        );

        // 6a″ (M10 D8). The non-player entity trackers, after the chunk broadcast and before
        // the block events (vanilla's `ChunkMap.tick`).
        self.tick_entity_trackers();

        // 6a′ (M9 D7). Block events, then outbox drain 2.
        if runs {
            let mark = self.outbox_len();
            self.tick_block_events();
            self.drain_phase_outbox(mark);
        }

        // 6b. Digging (M7 D12): its level events and crack stages go out at once, block
        // changes and drops with the next tick's broadcast, like vanilla.
        self.tick_digging(now);
        // 6b. The entity phase (M10 D8): the players' `commonTick` part, the item entities
        // (M7 D7, D26: physics, despawn and pickup), the store's entities, then drain 2b.
        self.tick_entity_phase();
        // A dragon that died in it tells the fight now (`EnderDragon.tickDeath`).
        self.apply_dragon_kills();

        // 6. Chunk batches.
        for player in self.players.values_mut() {
            player.send_chunks(&self.world.chunks);
        }

        // 6b. Entity tracking (M4 W1-A): viewers, pairing, movement relay, synched data. After
        // the chunk batches, so a chunk sent this tick can pair its players at once. The
        // players' effects sync their data first (M10 D27, `updateDataBeforeSync`).
        self.sync_effects_before_tracking();
        self.tick_player_tracking();
        // A joining player's pearls pair after the player (Paper's entity id order).
        self.pair_entities_after_players();
        // 6b. Open menus and equipment changes (M7 D7, D24).
        inventory::tick(self);
        // 6b. The carried compasses' inventory tick (a lost lodestone clears the target).
        inventory::tick_compasses(self);
        // 6b. Maps: the carried decorations, the colour scan of maps in hand and their update
        // packets (vanilla's inventory tick and `synchronizeSpecialItemUpdates`).
        self.tick_maps();
        // Container validity, opener rechecks and lids (M7 D22).
        containers::tick(self);
        // M7 W4-N: recipe unlocks, crafts' awards and crafting table validity.
        recipes::tick(self);
        // Advancement updates and their chat announcements (the first tick sends the tree).
        self.tick_advancements();
        // Item entity removals and trackers (M7 D26).
        self.sync_items();

        // 6b′ (M9 D7). Block-entity tickers, then outbox drain 3 and the entity outbox (an
        // active hopper's pull removes its item entities: `remove_entities` and the records'
        // disk form in this tick).
        if runs {
            let mark = self.outbox_len();
            self.tick_block_entities();
            // `SignBlockEntity.tick`: a sign's editor right dies with its editor's presence.
            self.tick_sign_editors();
            // The trial spawners' omen conversions of players, in the tick they saw them.
            self.drain_omen_updates();
            // A dispenser's equipment onto a player, in the tick it dispensed.
            self.drain_player_equipment_updates();
            self.drain_phase_outbox(mark);
            self.drain_entity_events();
        }
        // 26.4's `sendEntityChanges` (ServerLevel.java:458, after
        // `entityManager.tick`): the deferred sends, before the living ticks.
        self.send_deferred_changes(
            plank_data::game_data::current() == plank_data::GameVersion::V26_4,
        );
        // Spigot's `max-tnt-per-tick` counter (M10 D18).
        self.block_changes.context.entities.reset_tnt_counter();

        // 6b″ (M10 D8, D33). The player living ticks, in connection order:
        // vanilla's `ServerPlayer.doTick` (the living/use tick), after the
        // level tick proper on both versions.
        self.tick_players_living();
        // M10 D42: the server-side travel of every player, after the living ticks.
        self.players_server_travel();

        // 6d. Light pass (M8 D35) over this tick's light work; its light updates go out in the
        // next tick's broadcast.
        let work = self.block_changes.context.events.take_light_work();
        light::pass(&mut self.world.chunks, work);
        self.lockstep_tick_end(runs);
    }

    /// 26.4's `sendEntityChanges` (ServerLevel.java:458, after
    /// `entityManager.tick`): the store entities' and players' deferred
    /// `sendChanges`, before the living ticks.
    fn send_deferred_changes(&mut self, is_26_4: bool) {
        if is_26_4 {
            self.send_store_entity_changes();
            self.tracking.send_player_changes(&mut self.players);
        }
    }

    /// Kicks joins that waited longer than `player_load_timeout_ticks` for their data. Their
    /// load stays outstanding: a later join of the same UUID skips its completion. A join whose
    /// data arrived and that waits for its spawn area does not time out (vanilla's
    /// `PrepareSpawnTask` waits as long as the connection lives).
    fn expire_pending_joins(&mut self) {
        let timeout = self.settings.storage.player_load_timeout_ticks;
        let mut expired: Vec<(ConnectionId, Uuid)> = self
            .pending
            .iter()
            .filter(|(_, p)| {
                p.spawn.is_none()
                    && p.refusal.is_none()
                    && self.loop_ticks().saturating_sub(p.since_tick) >= timeout
            })
            .map(|(uuid, p)| (p.joiner.connection, *uuid))
            .collect();
        expired.sort_unstable();
        for (_, uuid) in expired {
            let Some(pending) = self.pending.remove(&uuid) else {
                continue;
            };
            self.pending_by_conn.remove(&pending.joiner.connection);
            error!(
                "Timed out loading player data for {}",
                log_text(&pending.joiner.profile.name)
            );
            pending
                .joiner
                .kick(TextComponent::translatable("disconnect.timeout", vec![]));
        }
    }

    /// `/waypoint modify` on a player: every receiver's link to them is
    /// remade with the new icon (`ServerWaypointManager.remakeConnections`
    /// after the untrack/track of the mutate).
    pub(crate) fn remake_player_waypoint(&mut self, connection: ConnectionId) {
        self.tracking.set_team_colors(&self.scoreboard.board);
        self.tracking.remake_waypoint(connection, &mut self.players);
    }

    /// Hands the level values to storage (R54); `GameType` is the server's default mode.
    ///
    /// M12: every loaded level is saved, in vanilla's order: the overworld with the server's
    /// level data, each other level with what Paper keeps per level (`level_overrides`).
    fn save_level(&mut self) {
        // The root `scoreboard.dat` is global: taken before the world is borrowed and carried
        // by the overworld's save only.
        let mut scoreboard = self.scoreboard.take_changes().map(Box::new);
        // The root `stopwatches` saved data is global, like the scoreboard.
        let mut stopwatches = self.stopwatches.take_changes(monotonic_ms()).map(Box::new);
        let command_storage = self.command_storage.take_changes();
        // The loot random sequences are global too, held by the level worked on.
        let mut random_sequences = self
            .block_changes
            .context
            .loot_sequences
            .take_changes()
            .map(Box::new);
        // Maps are their own saved-data files in one server-wide store, with the id counter.
        self.storage.save_maps(MapsSave {
            maps: self
                .maps
                .take_dirty()
                .into_iter()
                .map(|(id, data)| (id, data.to_nbt()))
                .collect(),
            last_map_id: Some(self.map_index.last()),
        });
        for level in self.level_ids() {
            let Some(level_state) = self.level_world(level).map(|world| &world.level_state) else {
                continue;
            };
            let mut save = if level == LevelId::OVERWORLD {
                level_state.save_request(self.settings.game_mode)
            } else {
                level_state.derived_save_request(level, self.settings.game_mode)
            };
            // The end's fight goes along when it changed (`SavedData` is saved when dirty).
            save.end_fight = self
                .level_world(level)
                .and_then(|world| world.end_fight.as_ref())
                .and_then(end::EndFight::take_changes);
            save.raids = self
                .level_world(level)
                .and_then(|world| world.raids.take_changes())
                .map(Box::new);
            // The root `scoreboard.dat` is global: only the overworld's save carries it.
            if level == LevelId::OVERWORLD {
                save.scoreboard = scoreboard.take();
                save.stopwatches = stopwatches.take();
                save.random_sequences = random_sequences.take();
                save.command_storage.clone_from(&command_storage);
                save.wandering_trader = self
                    .spawning
                    .custom
                    .wandering_trader
                    .take_changes()
                    .map(Box::new);
                save.custom_boss_events = Some(Box::new(boss::write_custom_boss_bars(
                    &self.custom_bossbars,
                )));
            }
            // M12 Q3: the persistent `portal` tickets (`chunk_tickets`, dirty every tick).
            save.portal_tickets = self
                .level_world(level)
                .map(|world| world.chunks.stored_portal_tickets());
            // The `/forceload` tickets and the level's world border.
            save.forced_chunks = self
                .level_world(level)
                .map(|world| world.chunks.stored_forced_chunks());
            save.border = self
                .level_world(level)
                .map(|world| crate::game::world::border_settings(&world.border()));
            // The one-time POI repair record, when it ran in this level this session.
            save.poi_ticket_repair_done = self
                .level_world(level)
                .and_then(|world| world.chunks.poi_repair_done_pending().then_some(true));
            self.storage.save_level(save);
        }
    }

    /// The shutdown sequence (§4.2, vanilla log texts): save the players, kick everyone,
    /// hand every dirty chunk to storage, save the level, then shut storage down, which
    /// blocks until every accepted write is on disk or reported (G6). The composition root
    /// has already stopped accepting connections and set `stopping`, so nobody can join
    /// meanwhile (G12).
    fn shutdown(&mut self) {
        info!("Stopping server");

        // Players first, so their saves precede the chunk saves (R77).
        info!("Saving players");
        let mut connections: Vec<ConnectionId> = self.players.keys().copied().collect();
        connections.sort_unstable();
        for connection in &connections {
            let Some(level) = self.player_level(*connection) else {
                continue;
            };
            let world_uuid = self.world_uuid_of(level);
            self.end_exit_wait_for_save(*connection);
            let saved = self.in_level(level, false, |state| {
                state.save_pearls(*connection);
                // M10b (B22): the pearls leave the level with their owner (vanilla's
                // `removeAll` goes through the normal remove), so the chunk save below does not
                // keep a copy.
                state.remove_pearls(*connection);
                // Paper disconnects every player after saving them, before the chunk save:
                // an open menu's contents drop as entities now and are saved with the chunks.
                inventory::before_shutdown_save(state, *connection);
                // The ridden stack goes into `RootVehicle` before the save and leaves the
                // level, as vanilla's `saveAll` (which writes it through
                // `saveParentVehicle`) followed by the shutdown disconnects (which take the
                // stack out before the chunk saves) leave it on disk: the player remounts at
                // the next join instead of finding the vehicle kept in the chunk records.
                if let Some(mut player) = state.players.remove(connection) {
                    riding::save_root_vehicle(state, &mut player);
                    save_player(state.storage.as_ref(), world_uuid, &player);
                    state.players.insert(*connection, player);
                    true
                } else {
                    false
                }
            });
            if saved != Some(true)
                && let Some(player) = self.players.get_mut(connection)
            {
                save_player(self.storage.as_ref(), world_uuid, player);
            }
        }

        // Everyone leaves, including joins still waiting for their data. They were saved
        // above, so the quit path (which would save again) is not used.
        let reason = server_shutdown();
        for player in self.players.values_mut() {
            player.kick(reason.clone());
        }
        let mut leaving: Vec<&Player> = self.players.values().collect();
        leaving.sort_by_key(|player| player.entity_id());
        for player in leaving {
            info!(
                "{} lost connection: {}",
                log_text(player.name()),
                log_line(player.kick_reason().unwrap_or("Disconnected"))
            );
        }
        self.players.clear();
        self.command_players.clear();
        for (_, pending) in self.pending.drain() {
            pending.joiner.kick(reason.clone());
        }
        self.pending_by_conn.clear();
        for connection in connections {
            self.player_saves.left(connection);
        }
        if let Ok(mut players) = self.shared.players.lock() {
            players.clear();
        }

        info!("Saving worlds");
        let storage = Arc::clone(&self.storage);
        let game_time = self.game_time();
        let mut saved = 0;
        for (world, entities) in self.worlds_with_entities_mut() {
            info!(
                "Saving chunks for level 'ServerLevel[{}]'/{}",
                world.level_name(),
                world.name()
            );
            debug!(
                "{} chunk holders at shutdown in {}",
                world.chunks.loaded_count(),
                world.name()
            );
            let ctx = ChunkCtx {
                storage: storage.as_ref(),
                generator: world.generator.as_ref(),
                game_time,
                entities: Some(entities),
            };
            saved += world.chunks.save_all(&ctx);
        }
        self.save_level();

        let report = self.storage.shutdown();
        if report.failures == 0 && report.lost_writes == 0 {
            info!(
                "ThreadedAnvilChunkStorage ({}): All chunks are saved",
                self.world.level_name()
            );
            // Neither vanilla nor Paper 26.3 prints "All dimensions are saved";
            // Plank reports the chunks this shutdown saved instead (the storage
            // counter would also include autosaves and pregeneration).
            info!("Saved {saved} chunks");
        } else {
            error!("Saving finished with {} failures", report.failures);
            if report.lost_writes > 0 {
                error!("{} writes were lost", report.lost_writes);
            }
        }
        info!(
            "Server stopped after {} ticks (average {:.2} mspt)",
            self.tick_count,
            self.tick_times.average_mspt()
        );
    }

    /// The level and player state a panic may have left half way: every player back, the
    /// overworld worked on, no level tick or command view open.
    fn restore_after_panic(&mut self) {
        self.in_level_tick = false;
        self.command_view = false;
        self.restore_levels_after_panic();
    }

    /// Recovers after a panic while handling one inbound message: the player behind it is
    /// disconnected (their quit path saves them) and everything is saved, so the loop can
    /// continue. The full save runs at most once per [`PANIC_SAVE_INTERVAL`]; a panic
    /// inside the interval still kicks its player but saves nothing again. A second panic
    /// during the recovery is logged, never propagated.
    fn recover_from_panic(
        &mut self,
        payload: &(dyn std::any::Any + Send),
        suspect: Option<ConnectionId>,
    ) {
        error!(
            "The game thread panicked while handling a message: {}",
            panic_text(payload)
        );
        let recovered = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.restore_after_panic();
            if let Some(connection) = suspect {
                if let Some(player) = self.players.get_mut(&connection) {
                    warn!("Disconnecting {} after the panic", log_text(player.name()));
                    player.kick(TextComponent::text("Internal server error"));
                }
                self.remove(connection, "Internal error");
            }
            let now = Instant::now();
            let due = self
                .last_panic_save
                .is_none_or(|last| now.saturating_duration_since(last) >= PANIC_SAVE_INTERVAL);
            if due {
                self.last_panic_save = Some(now);
                commands::builtin::save_everything(self);
            } else {
                warn!("Skipping the panic save: the last one is less than a minute old");
            }
        }));
        if recovered.is_err() {
            // The recovery itself may have panicked inside a level (the quit path).
            self.restore_after_panic();
            error!(
                "The recovery after the panic failed as well; the shutdown sequence will save \
                 what it can"
            );
        }
    }

    /// After a panic in a tick the state may be half-updated, so ticking on is not safe: save
    /// everything through the normal shutdown sequence (which also reports lost writes) and
    /// let the loop return.
    fn stop_after_panic(&mut self, payload: &(dyn std::any::Any + Send)) {
        error!(
            "The game thread panicked during a tick: {}; saving the world and stopping",
            panic_text(payload)
        );
        let stopped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.restore_after_panic();
            self.shutdown();
        }));
        if stopped.is_err() {
            error!("The shutdown after the panic failed as well; storage reports what was lost");
            // What was queued before that reaches the disk before the process ends.
            let _ = self.storage.shutdown();
        }
        // Nothing ticks any more: the process ends, so a supervisor can restart it.
        self.shared.fail();
    }
}

/// The text of a panic payload as a log line carries it.
fn panic_text(payload: &(dyn std::any::Any + Send)) -> String {
    let text = payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("unknown panic");
    plank_types::log_text(text).into_owned()
}

/// The server clock in milliseconds since the Unix epoch (chat timestamps).
fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// `Util.getMillis`: milliseconds on a monotonic clock (based on
/// `nanoTime`), unaffected by system-clock steps — the stopwatch clock.
pub(crate) fn monotonic_ms() -> i64 {
    static EPOCH: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    let start = EPOCH.get_or_init(Instant::now);
    i64::try_from(start.elapsed().as_millis()).unwrap_or(i64::MAX)
}

/// Whether `packet` is handled for a player whose exit from the end waits: the connection,
/// the confirmations, the client's own settings, chat and commands, and closing a menu. Moves
/// are handled and ignored.
fn passes_while_waiting(packet: &play::Serverbound) -> bool {
    use play::Serverbound as S;
    matches!(
        packet,
        S::KeepAlive(_)
            | S::PingRequest(_)
            | S::AcceptTeleportation(_)
            | S::ChunkBatchReceived(_)
            | S::PlayerLoaded(_)
            | S::ClientTickEnd(_)
            | S::ClientInformation(_)
            | S::ClientCommand(_)
            | S::ConfigurationAcknowledged(_)
            | S::CookieResponse(_)
            | S::CustomPayload(_)
            | S::CustomClickAction(_)
            | S::ResourcePack(_)
            | S::SeenAdvancements(_)
            | S::RecipeBookChangeSettings(_)
            | S::RecipeBookSeenRecipe(_)
            | S::Chat(_)
            | S::ChatAck(_)
            | S::ChatSessionUpdate(_)
            | S::ChatCommand(_)
            | S::ChatCommandSigned(_)
            | S::CommandSuggestion(_)
            | S::MovePlayerPos(_)
            | S::MovePlayerPosRot(_)
            | S::MovePlayerRot(_)
            | S::MovePlayerStatusOnly(_)
            | S::PlayerInput(_)
            | S::SetCarriedItem(_)
            | S::ContainerClose(_)
    )
}

/// The packets whose handler Paper starts with `if (player.isImmobile()) return;`. Movement
/// and vehicle movement check it further in (`player::movement`).
fn ignored_when_immobile(packet: &play::Serverbound) -> bool {
    use play::Serverbound as S;
    matches!(
        packet,
        S::PlayerAction(_)
            | S::UseItemOn(_)
            | S::UseItem(_)
            | S::SetCarriedItem(_)
            | S::Punch(_)
            | S::Attack(_)
            | S::Interact(_)
            | S::ContainerClose(_)
            | S::ContainerClick(_)
            | S::ContainerButtonClick(_)
            | S::SignUpdate(_)
    )
}

/// The block prediction sequence of `packet`.
fn predicted_sequence(packet: &play::Serverbound) -> Option<i32> {
    use play::Serverbound as S;
    let sequence = match packet {
        S::PlayerAction(action) => action.sequence.0,
        S::UseItem(used) => used.sequence.0,
        S::UseItemOn(used) => used.sequence.0,
        _ => return None,
    };
    (sequence >= 0).then_some(sequence)
}

/// Whether `packet` is `player_command` `START_FALL_FLYING` (M10b B31: it runs after the
/// player and the trackers saw the packet).
fn starts_fall_flying(packet: &play::Serverbound) -> bool {
    matches!(
        packet,
        play::Serverbound::PlayerCommand(command)
            if command.action.0 == play::player_command_action::START_FALL_FLYING
    )
}

/// Submits a player's save unless their data is read-only (R61, R64).
fn save_player(storage: &dyn WorldStorage, world_uuid: Option<Uuid>, player: &Player) {
    if let Some(save) = player.save_request(world_uuid) {
        storage.save_player(player.uuid(), save);
    }
}

/// Disconnects a connection that never became a [`Player`] (a pending or refused join):
/// a play `Disconnect`, then close.
fn kick_request(request: &JoinRequest, reason: TextComponent) {
    debug!(
        "kicking {} (connection {}): {}",
        log_text(&request.profile.name),
        request.connection,
        log_line(&commands::render_english(&reason))
    );
    match encode_packet(&play::Disconnect { reason }) {
        Ok(packet) => {
            let _ = request.sink.send(Outbound::Packet(Bytes::from(packet)));
        }
        Err(e) => warn!("failed to encode a disconnect packet: {e}"),
    }
    let _ = request.sink.send(Outbound::Close);
}

/// Vanilla's reason for players kicked because the server is stopping.
fn server_shutdown() -> TextComponent {
    TextComponent::translatable("multiplayer.disconnect.server_shutdown", vec![])
}

/// Vanilla's `PlayerList.DUPLICATE_LOGIN_DISCONNECT_MESSAGE`.
fn duplicate_login() -> TextComponent {
    TextComponent::translatable("multiplayer.disconnect.duplicate_login", vec![])
}

#[cfg(test)]
mod tests;
