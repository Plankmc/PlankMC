//! The game loop: all mutable game state, ticked at 20 TPS on one thread.
//!
//! Adapters never touch this state. They send [`Inbound`] messages through a channel and
//! receive encoded packets through each player's [`ClientSink`](plank_ports::ClientSink). This
//! is the `SingleThreadDriver` of ADR 0004: messages are handled between ticks, in arrival
//! order, like vanilla's main-thread task queue. Storage completions arrive the same way
//! ([`Inbound::Io`]), so the game thread never waits for the disk while ticking (G10).

mod chunk_packet;
mod chunk_view;
mod chunks;
mod level;
mod player;
mod player_data;
mod update_tags;
mod world;

use std::sync::Arc;
use std::time::{Duration, Instant};

use plank_ports::{ConnectionId, IoCompletion, JoinRequest, WorldStorage};
use plank_protocol::packets::play;
use plank_types::TextComponent;
use rustc_hash::FxHashMap;
use tracing::{debug, error, info, warn};

use crate::{ServerSettings, SharedState, WorldSetup};
use chunks::ChunkCtx;
use player::Player;
use world::World;

pub use chunk_packet::encode_chunk;

/// Vanilla's tick length.
pub const TICK: Duration = Duration::from_millis(50);

/// A message from the outside world to the game loop.
#[derive(Debug)]
pub enum Inbound {
    /// A player finished configuration.
    Join(JoinRequest),
    /// A play packet from a joined player.
    Packet {
        /// The sender.
        connection: ConnectionId,
        /// The packet.
        packet: play::Serverbound,
    },
    /// A connection closed.
    Leave {
        /// The closed connection.
        connection: ConnectionId,
    },
    /// A storage request completed.
    Io(IoCompletion),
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
}

impl GameLoop {
    pub(crate) fn new(
        settings: Arc<ServerSettings>,
        shared: Arc<SharedState>,
        world: WorldSetup,
        inbox: flume::Receiver<Inbound>,
    ) -> Self {
        Self {
            state: ServerState::new(settings, shared, world),
            inbox,
        }
    }

    /// Runs the loop until [`Inbound::Shutdown`] or until every sender is dropped (the
    /// storage completion sink holds only a weak sender, so it never keeps the loop alive).
    /// Both ways end with the shutdown sequence, which saves the world.
    pub fn run(mut self) {
        let mut next_tick = Instant::now() + TICK;
        loop {
            // Handle messages until the next tick is due (vanilla's `waitUntilNextTick`).
            loop {
                match self.inbox.recv_deadline(next_tick) {
                    Ok(Inbound::Shutdown) | Err(flume::RecvTimeoutError::Disconnected) => {
                        self.state.shutdown();
                        return;
                    }
                    Ok(message) => self.state.handle(message, Instant::now()),
                    Err(flume::RecvTimeoutError::Timeout) => break,
                }
            }

            let start = Instant::now();
            self.state.tick(start);
            let elapsed = start.elapsed();
            self.state.tick_times.record(elapsed);

            next_tick += TICK;
            let now = Instant::now();
            if now > next_tick + Duration::from_secs(2) {
                let behind = now - next_tick;
                warn!(
                    "Can't keep up! Is the server overloaded? Running {}ms or {} ticks behind",
                    behind.as_millis(),
                    behind.as_millis() / TICK.as_millis()
                );
                next_tick = now;
            }
        }
    }
}

/// Everything the game owns. Only the game thread touches it.
pub(crate) struct ServerState {
    settings: Arc<ServerSettings>,
    shared: Arc<SharedState>,
    world: World,
    storage: Arc<dyn WorldStorage>,
    players: FxHashMap<ConnectionId, Player>,
    next_entity_id: i32,
    tick_count: u64,
    started: Instant,
    tick_times: TickTimes,
}

impl ServerState {
    fn new(settings: Arc<ServerSettings>, shared: Arc<SharedState>, setup: WorldSetup) -> Self {
        let WorldSetup {
            info,
            generator,
            storage,
        } = setup;
        Self {
            world: World::overworld(info, generator, settings.view_distance, &settings.storage),
            storage,
            settings,
            shared,
            players: FxHashMap::default(),
            next_entity_id: 1,
            tick_count: 0,
            started: Instant::now(),
            tick_times: TickTimes::default(),
        }
    }

    fn handle(&mut self, message: Inbound, now: Instant) {
        match message {
            Inbound::Join(request) => self.join(request, now),
            Inbound::Packet { connection, packet } => {
                if let Some(player) = self.players.get_mut(&connection) {
                    player.handle_packet(packet, &self.world, &self.settings);
                    if let Some(center) = player.take_moved_chunk() {
                        self.world
                            .chunks
                            .move_player(connection, center, self.tick_count);
                    }
                }
            }
            Inbound::Leave { connection } => self.remove(connection),
            Inbound::Io(completion) => self.complete(completion),
            Inbound::Shutdown => {}
        }
    }

    /// Dispatches a storage completion. Failures were already logged by the adapter, so
    /// nothing is logged again here.
    fn complete(&mut self, completion: IoCompletion) {
        match completion {
            IoCompletion::ChunkLoaded { key, result } if key.level == self.world.level => {
                self.world
                    .chunks
                    .on_loaded(key.pos, result, self.tick_count);
            }
            IoCompletion::ChunkSaveFailed { key, error } if key.level == self.world.level => {
                self.world.chunks.on_save_failed(key.pos, &error);
            }
            _ => {}
        }
    }

    fn join(&mut self, request: JoinRequest, now: Instant) {
        let entity_id = self.next_entity_id;
        self.next_entity_id += 1;
        let name = request.profile.name.clone();
        let id = request.profile.id;
        let connection = request.connection;

        let mut player = Player::new(request, entity_id, &self.world, now);
        let existing: Vec<&Player> = self.players.values().collect();
        player.send_join_sequence(&self.settings, &self.world, &existing, self.game_time());

        // Everyone, including the new player, learns about the new player.
        let info = player.info_packet();
        player.send_bytes(&info);
        for other in self.players.values_mut() {
            other.send_bytes(&info);
        }
        player.flush();

        info!(
            "{name}[/{connection}] logged in with entity id {entity_id} at ({:.1}, {:.1}, {:.1})",
            player.pos().x,
            player.pos().y,
            player.pos().z
        );
        info!("{name} joined the game");
        self.world
            .chunks
            .add_player(connection, player.ticket_chunk(), self.tick_count);
        self.players.insert(connection, player);
        if let Ok(mut players) = self.shared.players.lock() {
            players.push((name, id));
        }
    }

    fn remove(&mut self, connection: ConnectionId) {
        let Some(player) = self.players.remove(&connection) else {
            return;
        };
        self.world.chunks.remove_player(connection, self.tick_count);
        info!("{} lost connection: Disconnected", player.name());
        info!("{} left the game", player.name());
        let removal = player.info_remove_packet();
        for other in self.players.values_mut() {
            other.send_bytes(&removal);
        }
        if let Ok(mut players) = self.shared.players.lock() {
            players.retain(|(_, id)| *id != player.uuid());
        }
    }

    /// The game time. The level state (stored game time and clocks) is not wired yet, so it
    /// is the tick count of this session.
    fn game_time(&self) -> i64 {
        i64::try_from(self.tick_count).unwrap_or(i64::MAX)
    }

    /// One tick, in the order of §4.2 (the player and level persistence steps are not wired
    /// yet).
    fn tick(&mut self, now: Instant) {
        self.tick_count += 1;
        let millis =
            u64::try_from(now.duration_since(self.started).as_millis()).unwrap_or(u64::MAX);

        // Keep-alive and teleports.
        for player in self.players.values_mut() {
            player.tick(now, millis);
        }

        // Drop players whose connection is gone or who were kicked during the tick.
        let gone: Vec<ConnectionId> = self
            .players
            .iter()
            .filter(|(_, p)| p.is_disconnected())
            .map(|(id, _)| *id)
            .collect();
        for connection in gone {
            self.remove(connection);
        }

        // Unloads, loads, generation and autosave.
        let ctx = ChunkCtx {
            storage: self.storage.as_ref(),
            generator: self.world.generator.as_ref(),
            game_time: self.game_time(),
        };
        self.world.chunks.tick(self.tick_count, &ctx);

        for player in self.players.values_mut() {
            player.send_chunks(&self.world.chunks);
        }

        for player in self.players.values_mut() {
            player.flush();
        }
    }

    /// The shutdown sequence (§4.2, vanilla log texts): kick everyone, hand every dirty chunk
    /// to storage, then shut storage down, which blocks until every accepted write is on disk
    /// or reported (G6). The composition root has already stopped accepting connections and
    /// set `stopping`, so nobody can join meanwhile (G12).
    fn shutdown(&mut self) {
        info!("Stopping server");
        let reason = TextComponent::translatable("multiplayer.disconnect.server_shutdown", vec![]);
        for player in self.players.values_mut() {
            player.kick(reason.clone());
        }
        self.players.clear();
        if let Ok(mut players) = self.shared.players.lock() {
            players.clear();
        }

        info!("Saving worlds");
        info!(
            "Saving chunks for level 'ServerLevel[{}]'/{}",
            self.world.level_name(),
            self.world.name()
        );
        debug!(
            "{} chunk holders at shutdown",
            self.world.chunks.loaded_count()
        );
        let ctx = ChunkCtx {
            storage: self.storage.as_ref(),
            generator: self.world.generator.as_ref(),
            game_time: self.game_time(),
        };
        self.world.chunks.save_all(&ctx);

        let report = self.storage.shutdown();
        if report.failures == 0 && report.lost_writes == 0 {
            info!(
                "ThreadedAnvilChunkStorage ({}): All chunks are saved",
                self.world.level_name()
            );
            // Neither vanilla nor Paper 26.3 prints "All dimensions are saved" (lead
            // amendment 7); Plank reports what it wrote instead.
            info!("Saved {} chunks", report.chunks_written);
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
}

#[cfg(test)]
mod tests;
