//! Debug subscriptions (M9 design D30, spike S1): the `minecraft:neighbor_updates` order oracle
//! served to operators.
//!
//! * A player's `debug_subscription_request` replaces their requested set; an empty one cancels
//!   it. Ids other than `neighbor_updates` are kept and ignored. A request is *effective* while
//!   the player is an operator: it survives a deop and serves again after a re-op without a new
//!   request.
//! * The neighbour updater's listener follows vanilla's staged copies, advanced at the end of
//!   every tick, frozen or not ([`ServerState::tick_debug_subscriptions`]): the server's set takes
//!   the effective subscribers, the level's set takes the server's set of the tick before, and the
//!   listener is on exactly while the level's set held someone at the end of the previous tick.
//!   A request handled between ticks N − 1 and N turns the listener on at the end of tick N + 2:
//!   handler work is traced from the gap after that tick on, tick work from tick N + 3 on (S1:
//!   the end of the third tick after the request).
//! * Each reported position is a `WorldEvent::NeighborUpdate` in the outbox, so it leaves in push
//!   order with the other side effects of its handler or phase (a lever click's cascade before
//!   its click sound; tick work at its phase's drain), as one `debug/event` (`VarInt 14` and the
//!   packed position) to every effective subscriber the chunk was sent to, in connection order
//!   ([`NeighborUpdateAudience`]). The audience is refreshed by each request and at the end of
//!   every tick, so an `/op` or `/deop` between ticks counts from the end of the next tick
//!   (vanilla checks it at each send).

use bytes::Bytes;
use plank_game::world::updater::UpdateListener;
use plank_ports::ConnectionId;
use plank_protocol::encode_packet;
use plank_protocol::packets::play::DebugEvent;
use plank_protocol::packets::play::debug::debug_subscription;
use plank_types::BlockPos;
use rustc_hash::FxHashMap;
use tracing::warn;

use super::ServerState;
use super::player::Player;

/// The `minecraft:debug_subscription` registry id of `minecraft:neighbor_updates`.
pub(crate) const NEIGHBOR_UPDATES: i32 = debug_subscription::NEIGHBOR_UPDATES;

/// Every player's requested debug subscriptions and the staged copies that switch the
/// neighbour updater's listener (see the module documentation).
#[derive(Debug, Default)]
pub(crate) struct DebugSubscriptions {
    requested: FxHashMap<ConnectionId, Vec<i32>>,
    /// The server's set (vanilla's `ServerDebugSubscribers`): the effective subscribers at the
    /// end of the last tick.
    server: Vec<ConnectionId>,
    /// The level's copy: the server's set as of the end of the tick before the last.
    level: Vec<ConnectionId>,
    /// Whether the listener is on until the end of the next tick.
    listening: bool,
}

impl DebugSubscriptions {
    /// Stores the set a player requested (`debug_subscription_request` replaces it; an empty
    /// set cancels it).
    pub fn request(&mut self, connection: ConnectionId, mut subscriptions: Vec<i32>) {
        subscriptions.sort_unstable();
        subscriptions.dedup();
        if subscriptions.is_empty() {
            self.requested.remove(&connection);
        } else {
            self.requested.insert(connection, subscriptions);
        }
    }

    /// The set a player requested, in id order.
    pub fn requested(&self, connection: ConnectionId) -> &[i32] {
        self.requested.get(&connection).map_or(&[], Vec::as_slice)
    }

    /// Whether a player asked for `minecraft:neighbor_updates` (operator or not).
    pub fn wants_neighbor_updates(&self, connection: ConnectionId) -> bool {
        self.requested(connection).contains(&NEIGHBOR_UPDATES)
    }

    /// Forgets a player who left.
    pub fn player_left(&mut self, connection: ConnectionId) {
        self.requested.remove(&connection);
    }

    /// The end of a tick, given the effective subscribers now: the listener is decided from
    /// the level's copy, the level copies the server's set, the server takes `effective`.
    /// Returns whether the listener is on until the end of the next tick.
    pub fn advance(&mut self, effective: &[ConnectionId]) -> bool {
        self.listening = !self.level.is_empty();
        self.level = std::mem::replace(&mut self.server, effective.to_vec());
        self.listening
    }

    /// Whether the listener is on.
    #[cfg(test)]
    pub fn is_listening(&self) -> bool {
        self.listening
    }
}

/// The players who receive `minecraft:neighbor_updates` events: the effective subscribers,
/// by connection id.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct NeighborUpdateAudience {
    connections: Vec<ConnectionId>,
}

impl NeighborUpdateAudience {
    /// The audience of these connections (sorted).
    pub fn new(mut connections: Vec<ConnectionId>) -> Self {
        connections.sort_unstable();
        connections.dedup();
        Self { connections }
    }

    /// The connections, in order.
    #[cfg(test)]
    pub fn connections(&self) -> &[ConnectionId] {
        &self.connections
    }

    /// One `debug/event` for `pos` to every member the chunk of `pos` was sent to
    /// (`broadcastEventToTracking`), in connection order.
    pub fn send(&self, players: &mut FxHashMap<ConnectionId, Player>, pos: BlockPos) {
        if self.connections.is_empty() {
            return;
        }
        let chunk = pos.chunk();
        let mut packet: Option<Bytes> = None;
        for id in &self.connections {
            let Some(player) = players.get_mut(id) else {
                continue;
            };
            if !player.is_chunk_sent(chunk) {
                continue;
            }
            if packet.is_none() {
                match encode_packet(&DebugEvent::neighbor_update(pos)) {
                    Ok(bytes) => packet = Some(Bytes::from(bytes)),
                    Err(e) => {
                        warn!("failed to encode a neighbor_updates debug event: {e}");
                        return;
                    }
                }
            }
            if let Some(bytes) = &packet {
                player.send_bytes(bytes);
            }
        }
    }
}

impl ServerState {
    /// `debug_subscription_request`: stores the set and refreshes the audience at once (an
    /// empty request stops the events before the next tick).
    pub(super) fn request_debug_subscriptions(&mut self, connection: ConnectionId, ids: Vec<i32>) {
        self.debug.request(connection, ids);
        self.block_changes.debug_audience =
            NeighborUpdateAudience::new(self.neighbor_update_subscribers());
    }

    /// The end of every tick, frozen or not: the staged copies advance, the audience is
    /// refreshed and every level's updater listener is switched (see the module
    /// documentation). A collecting listener (tests) is left alone. Runs once per tick, after
    /// the levels' phases (the audience moves with the level worked on, `game::levels`).
    pub(super) fn tick_debug_subscriptions(&mut self) {
        let effective = self.neighbor_update_subscribers();
        let listening = self.debug.advance(&effective);
        self.block_changes.debug_audience = NeighborUpdateAudience::new(effective);
        for changes in self.all_block_changes_mut() {
            let updater = &mut changes.context.updater;
            match (listening, updater.listener()) {
                (true, UpdateListener::Off) => updater.set_listener(UpdateListener::Outbox),
                (false, UpdateListener::Outbox) => updater.set_listener(UpdateListener::Off),
                _ => {}
            }
        }
    }

    /// The effective `neighbor_updates` subscribers: online operators who asked for it, in
    /// connection order.
    fn neighbor_update_subscribers(&self) -> Vec<ConnectionId> {
        let admin = self.admin.snapshot();
        let mut ids: Vec<ConnectionId> = self
            .players
            .iter()
            .filter(|(id, player)| {
                self.debug.wants_neighbor_updates(**id) && admin.is_op(player.uuid())
            })
            .map(|(id, _)| *id)
            .collect();
        ids.sort_unstable();
        ids
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Instant;

    use plank_data::blocks::default_state;
    use plank_game::world::events::{SoundSource, WorldEvent};
    use plank_game::world::flags::UpdateFlags;
    use plank_game::world::{BlockWorld, Direction, UPDATE_ORDER, UPDATE_SHAPE_ORDER, relative};
    use plank_ports::testing::MemoryStorage;
    use plank_ports::{JoinRequest, NameAndId, Outbound, SpawnPoint, WorldInfo};
    use plank_protocol::Decode;
    use plank_protocol::ids::play::clientbound as cb;
    use plank_protocol::packets::play::{self, ChunkBatchReceived, DebugSubscriptionRequest};
    use plank_protocol::types::VarInt;
    use plank_types::{BlockPos, ChunkPos, Difficulty, GameProfile};

    use super::super::tests::{Channel, Recorder, pump, state_full, test_ports};
    use super::super::{Inbound, broadcast};
    use super::*;

    const ALEX: ConnectionId = 1;
    const BRAVO: ConnectionId = 2;

    /// Where the tests change blocks: chunk (0, 0), sent to both players.
    const AT: BlockPos = BlockPos::new(3, -60, 4);

    fn info() -> WorldInfo {
        plank_mojang::testing::install_registries().expect("official server jar");
        WorldInfo::transient(
            "world",
            5,
            SpawnPoint {
                pos: BlockPos::new(0, -60, 0),
                yaw: 0.0,
                pitch: 0.0,
                ..Default::default()
            },
            Difficulty::Easy,
            false,
        )
    }

    fn stone() -> u16 {
        default_state("minecraft:stone").unwrap()
    }

    /// A server at view distance 2 with Alex (an operator, connection 1) and Bravo
    /// (connection 2) at the origin, every chunk of their views sent.
    struct Game {
        state: ServerState,
        storage: Arc<MemoryStorage>,
        channel: Channel,
        recorders: Vec<(ConnectionId, Recorder)>,
    }

    impl Game {
        fn new() -> Self {
            let (state, storage, channel) = state_full(2, |_| {}, info(), |_| {}, test_ports());
            let mut game = Self {
                state,
                storage,
                channel,
                recorders: Vec::new(),
            };
            for (connection, name) in [(ALEX, "Alex"), (BRAVO, "Bravo")] {
                let recorder = Recorder::default();
                game.state.handle(
                    Inbound::Join(JoinRequest {
                        connection,
                        profile: GameProfile::offline(name),
                        client_info: None,
                        latency_ms: 0,
                        address: None,
                        sink: Box::new(recorder.clone()),
                    }),
                    Instant::now(),
                );
                game.recorders.push((connection, recorder));
            }
            game.pump();
            assert!(
                game.state
                    .admin
                    .op(NameAndId::of(&GameProfile::offline("Alex")))
            );
            for _ in 0..30 {
                game.tick();
                if game.all_sent() {
                    break;
                }
            }
            assert!(game.all_sent());
            game.clear();
            game
        }

        fn all_sent(&self) -> bool {
            self.state
                .players
                .values()
                .all(|player| player.view().chunks().all(|pos| player.is_chunk_sent(pos)))
        }

        fn pump(&mut self) {
            pump(&mut self.state, &self.storage, &self.channel);
        }

        /// One tick, then storage and the chunk batch acknowledgements.
        fn tick(&mut self) {
            self.state.tick(Instant::now());
            self.pump();
            for connection in [ALEX, BRAVO] {
                self.packet(
                    connection,
                    play::Serverbound::ChunkBatchReceived(ChunkBatchReceived {
                        desired_chunks_per_tick: 64.0,
                    }),
                );
            }
        }

        fn packet(&mut self, connection: ConnectionId, packet: play::Serverbound) {
            self.state
                .handle(Inbound::Packet { connection, packet }, Instant::now());
        }

        fn subscribe(&mut self, connection: ConnectionId, ids: &[i32]) {
            self.packet(
                connection,
                play::Serverbound::DebugSubscriptionRequest(DebugSubscriptionRequest::new(ids)),
            );
        }

        fn clear(&self) {
            for (_, recorder) in &self.recorders {
                recorder.0.lock().unwrap().clear();
            }
        }

        /// The packets `connection` received since the last clear whose id is in `ids`.
        fn sent(&self, connection: ConnectionId, ids: &[i32]) -> Vec<(i32, Vec<u8>)> {
            let recorder = &self
                .recorders
                .iter()
                .find(|(c, _)| *c == connection)
                .unwrap()
                .1;
            recorder
                .0
                .lock()
                .unwrap()
                .iter()
                .filter_map(|m| match m {
                    Outbound::Packet(bytes) => {
                        let mut body: &[u8] = bytes;
                        let id = VarInt::decode(&mut body).ok()?.0;
                        ids.contains(&id).then(|| (id, body.to_vec()))
                    }
                    _ => None,
                })
                .collect()
        }

        /// The `neighbor_updates` positions `connection` received since the last clear.
        fn updates(&self, connection: ConnectionId) -> Vec<BlockPos> {
            self.sent(connection, &[cb::DEBUG_EVENT])
                .iter()
                .map(|(_, body)| {
                    let mut input = body.as_slice();
                    DebugEvent::decode(&mut input)
                        .unwrap()
                        .neighbor_update_pos()
                        .unwrap()
                })
                .collect()
        }

        /// A packet handler's cascade between ticks: `AT` toggles between stone and air with
        /// flags 3, and the outbox is dispatched at once (as the block-use handler does).
        fn cascade(&mut self) {
            let mut world = self.state.level_blocks();
            let next = if world.state(AT) == 0 { stone() } else { 0 };
            assert!(world.set_block_default(AT, next, UpdateFlags::ALL));
            broadcast::dispatch_events(
                &mut self.state.block_changes,
                &mut self.state.players,
                self.state.world.level,
                false,
                i32::from(self.state.settings.view_distance) * 16,
            );
        }

        /// How many events each of `connections` got from one [`Game::cascade`].
        fn cascade_counts(&mut self, connections: &[ConnectionId]) -> Vec<usize> {
            self.clear();
            self.cascade();
            let counts = connections.iter().map(|c| self.updates(*c).len()).collect();
            self.clear();
            counts
        }
    }

    /// What a flags-3 change at `pos` reports: the six-neighbour update (W E D U N S), then
    /// one shape update per neighbour, each its own run (W E N S D U).
    fn set_block_trace(pos: BlockPos) -> Vec<BlockPos> {
        let multi = UPDATE_ORDER.iter().map(|d| relative(pos, *d));
        let shapes = UPDATE_SHAPE_ORDER.iter().map(|d| relative(pos, *d));
        multi.chain(shapes).collect()
    }

    /// S1: the listener is on from the end of the third tick after the request: a handler's
    /// cascade is traced from the third gap on; frozen ticks count.
    #[test]
    fn subscription_effective_per_tick() {
        for frozen in [false, true] {
            let mut game = Game::new();
            if frozen {
                game.state.tick_rate.freeze_command(true);
            }
            game.subscribe(ALEX, &[NEIGHBOR_UPDATES]);
            let mut counts = Vec::new();
            let mut listening = Vec::new();
            for _gap in 0..5 {
                counts.push(game.cascade_counts(&[ALEX])[0]);
                game.tick();
                listening.push(game.state.block_changes.context.updater.is_listening());
            }
            assert_eq!(counts, [0, 0, 0, 12, 12], "frozen {frozen}");
            assert_eq!(
                listening,
                [false, false, true, true, true],
                "frozen {frozen}"
            );
        }
    }

    /// S1: tick work is traced from the fourth tick after the request, and its events leave
    /// with the tick's outbox drain, before the block-change broadcast.
    #[test]
    fn tick_work_traced_from_the_fourth_tick() {
        let mut game = Game::new();
        game.subscribe(ALEX, &[NEIGHBOR_UPDATES]);
        let farmland = default_state("minecraft:farmland").unwrap();
        let mut traced = Vec::new();
        for _tick in 1..=5 {
            // Farmland under stone: its tick (the next tick's 5a) turns it into dirt (flags 3).
            let mut world = game.state.level_blocks();
            world.set_block_default(AT, farmland, UpdateFlags::CLIENTS);
            world.set_block_default(relative(AT, Direction::Up), 0, UpdateFlags::CLIENTS);
            world.set_block_default(relative(AT, Direction::Up), stone(), UpdateFlags::ALL);
            broadcast::dispatch_events(
                &mut game.state.block_changes,
                &mut game.state.players,
                game.state.world.level,
                false,
                i32::from(game.state.settings.view_distance) * 16,
            );
            game.clear();
            game.tick();
            let sent = game.sent(
                ALEX,
                &[cb::DEBUG_EVENT, cb::BLOCK_UPDATE, cb::SECTION_BLOCKS_UPDATE],
            );
            let events = sent.iter().filter(|(id, _)| *id == cb::DEBUG_EVENT).count();
            if events > 0 {
                // The tick's events come before its broadcast.
                assert_eq!(sent[0].0, cb::DEBUG_EVENT);
                assert_eq!(game.updates(ALEX), set_block_trace(AT));
            }
            traced.push(events);
        }
        // The request came before tick 1: ticks 1 to 3 untraced, 4 and 5 traced.
        assert_eq!(traced, [0, 0, 0, 12, 12]);
    }

    /// S1: only operators receive the events; a deop stops them (from the next tick), a re-op
    /// serves the kept request again, an empty request cancels at once; other subscriptions
    /// are accepted and ignored.
    #[test]
    fn only_ops_get_neighbor_updates() {
        let mut game = Game::new();
        game.subscribe(ALEX, &[NEIGHBOR_UPDATES, debug_subscription::GAME_EVENTS]);
        game.subscribe(BRAVO, &[NEIGHBOR_UPDATES]);
        for _ in 0..3 {
            game.tick();
        }
        assert_eq!(game.cascade_counts(&[ALEX, BRAVO]), [12, 0]);
        assert_eq!(
            game.state.debug.requested(ALEX),
            [NEIGHBOR_UPDATES, debug_subscription::GAME_EVENTS]
        );

        let alex = GameProfile::offline("Alex").id;
        let _ = game.state.admin.deop(alex, &[]);
        game.tick();
        assert_eq!(game.cascade_counts(&[ALEX, BRAVO]), [0, 0]);
        for _ in 0..3 {
            game.tick();
        }
        assert!(!game.state.block_changes.context.updater.is_listening());

        // Op again, no new request.
        assert!(
            game.state
                .admin
                .op(NameAndId::of(&GameProfile::offline("Alex")))
        );
        for _ in 0..3 {
            game.tick();
        }
        assert_eq!(game.cascade_counts(&[ALEX, BRAVO]), [12, 0]);

        // An empty request cancels before the next tick.
        game.subscribe(ALEX, &[]);
        assert_eq!(game.cascade_counts(&[ALEX, BRAVO]), [0, 0]);
        assert!(game.state.debug.requested(ALEX).is_empty());

        // Another subscription alone serves nothing.
        game.subscribe(ALEX, &[debug_subscription::GAME_EVENTS]);
        for _ in 0..4 {
            game.tick();
        }
        assert_eq!(game.cascade_counts(&[ALEX, BRAVO]), [0, 0]);
        assert!(!game.state.block_changes.context.updater.is_listening());
    }

    /// D30: one event per reported position, in push order with the other side effects of the
    /// same drain, only to subscribers the chunk was sent to.
    #[test]
    fn events_to_trackers_in_order() {
        let mut game = Game::new();
        game.subscribe(ALEX, &[NEIGHBOR_UPDATES]);
        for _ in 0..3 {
            game.tick();
        }
        let sound = |x: f64| WorldEvent::Sound {
            sound: 1,
            source: SoundSource::Blocks,
            pos: [x, -60.0, 0.0],
            volume: 1.0,
            pitch: 1.0,
            except: None,
        };
        game.clear();
        game.state.block_changes.context.events.push(sound(1.5));
        game.cascade_with_sound_after(sound(2.5));
        let kinds: Vec<i32> = game
            .sent(ALEX, &[cb::SOUND, cb::DEBUG_EVENT])
            .iter()
            .map(|(id, _)| *id)
            .collect();
        let mut expected = vec![cb::SOUND];
        expected.extend([cb::DEBUG_EVENT; 12]);
        expected.push(cb::SOUND);
        assert_eq!(kinds, expected);
        assert_eq!(game.updates(ALEX), set_block_trace(AT));
        assert!(game.updates(BRAVO).is_empty());

        // A position in a chunk Alex was not sent: nothing.
        game.clear();
        let far = BlockPos::new(16 * 40, -60, 0);
        assert!(!game.state.players[&ALEX].is_chunk_sent(far.chunk()));
        assert!(game.state.players[&ALEX].is_chunk_sent(ChunkPos::new(0, 0)));
        let audience = game.state.block_changes.debug_audience.clone();
        assert_eq!(audience.connections(), [ALEX]);
        audience.send(&mut game.state.players, far);
        assert!(game.updates(ALEX).is_empty());
        audience.send(&mut game.state.players, AT);
        assert_eq!(game.updates(ALEX), [AT]);
    }

    impl Game {
        /// [`Game::cascade`] with `after` pushed after the cascade's own side effects.
        fn cascade_with_sound_after(&mut self, after: WorldEvent) {
            let mut world = self.state.level_blocks();
            assert!(world.set_block_default(AT, stone(), UpdateFlags::ALL));
            self.state.block_changes.context.events.push(after);
            broadcast::dispatch_events(
                &mut self.state.block_changes,
                &mut self.state.players,
                self.state.world.level,
                false,
                i32::from(self.state.settings.view_distance) * 16,
            );
        }
    }

    /// The staged copies on their own: on at the end of the third tick, off two ticks after
    /// the last subscriber goes.
    #[test]
    fn debug_stages_advance_per_tick() {
        let mut debug = DebugSubscriptions::default();
        debug.request(5, vec![NEIGHBOR_UPDATES, NEIGHBOR_UPDATES]);
        assert_eq!(debug.requested(5), [NEIGHBOR_UPDATES]);
        let on: Vec<bool> = (0..4).map(|_| debug.advance(&[5])).collect();
        assert_eq!(on, [false, false, true, true]);
        let off: Vec<bool> = (0..4).map(|_| debug.advance(&[])).collect();
        assert_eq!(off, [true, true, false, false]);
        debug.player_left(5);
        assert!(!debug.wants_neighbor_updates(5));
        assert!(!debug.is_listening());
    }
}
