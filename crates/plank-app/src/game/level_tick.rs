//! The tick phases of M9 design D7 that run game rules, between the existing steps of
//! [`ServerState::tick`]:
//!
//! | Step | Work | Gate | Method |
//! |---|---|---|---|
//! | 5a | block ticks, then fluid ticks | runs | `tick_scheduled` |
//! | 5b | post-processing, ticking levels and lifecycle transitions | always | `update_ticking_levels` |
//! | 5c | random ticks, precipitation trigger | runs | `tick_random` |
//! | 6a′ | block events, then outbox drain 2 | runs | `tick_block_events` |
//! | 6b′ | block-entity tickers, then outbox drain 3 | runs | `tick_block_entities` |
//!
//! "Runs" is the tick rate manager's `runs_normally`: `/tick freeze` stops these phases, and
//! `/tick step` and `/tick sprint` run whole ticks (spike S7).
//!
//! # Outbox drains
//!
//! Drain 1 is the existing step 6a: every side effect queued since the last drain 1 (packet
//! handlers between ticks, phases 5a and 5c, step 6b), in push order, then the light updates and
//! the block-change broadcast. Drains 2 and 3 ([`ServerState::drain_phase_outbox`]) send only
//! what their own phase pushed, as D7 lists them: 6a′ sends its sounds and then the
//! `block_event` packets of the block events whose handler returned true (D8: after the
//! broadcast, to the players within 64 blocks of the block's corner); 6b′ sends the tickers'
//! side effects. What step 6b queued (digging aside, which sends its own at once) keeps waiting
//! for the next drain 1, as in M7. Block changes made in 6a′, 6b and 6b′ reach clients with the
//! next tick's broadcast, as in vanilla.
//!
//! # Step 5b
//!
//! First the lifecycle transitions since the last tick (D5, D9): a chunk that became `Ready`
//! registers its two tick containers with the runners and the tickers of the block entities it
//! was loaded with (in the chunk's (y, z, x) order); an unloaded one leaves the runners (its
//! ticks were saved, packed at the game time of the unload) and drops its live block entities
//! and tickers. Then the ticking levels are recomputed ([`super::chunks::ticking`]) with the tick
//! distance `min(simulation-distance, view-distance)`, and a chunk that is block ticking for the
//! first time since it became `Ready` unpacks its saved ticks at the current game time and is
//! indexed again: a saved tick with delay `t` runs `max(t, 1)` ticks later (S8).
//!
//! The scheduled-tick caps (`plank.toml [ticks]`, D4) are applied to the runners at 5a; the
//! rules' snapshot of game rules and dimension is refreshed by the block views (D13,
//! [`super::block_world`]).

use plank_game::world::BlockWorld;
use plank_game::world::events::{Particle, WorldEvent};
use plank_game::world::level;
use plank_types::{BlockPos, ChunkPos};

use super::ServerState;
use super::broadcast;
use super::chunks::ChunkTransition;
use crate::ServerSettings;

impl ServerState {
    /// Step 5a: scheduled block and fluid ticks (D4), at most `plank.toml [ticks]`'s caps per
    /// kind. Block ticks run one at a time and a command block's queued run executes
    /// between them, where vanilla runs it inline in its tick, so a later tick in the
    /// same game tick sees its success count and its block changes.
    pub(super) fn tick_scheduled(&mut self) {
        let context = &mut self.block_changes.context;
        context.block_ticks.set_cap(self.settings.max_block_ticks);
        context.fluid_ticks.set_cap(self.settings.max_fluid_ticks);
        let mut prepared = false;
        loop {
            // A command view stays open only from one command block's tick to the next.
            let view = self.command_view;
            let done =
                {
                    let mut world = self.level_blocks();
                    if !prepared {
                        level::prepare_block_ticks(&mut world);
                        prepared = true;
                    }
                    let mut done = true;
                    loop {
                        if !level::block_tick_step(&mut world) {
                            break;
                        }
                        let queued = world.context_ref().events.entities.events().iter().any(
                            |event| {
                                matches!(
                                    event,
                                    plank_game::entity::events::EntityEvent::CommandBlockRun { .. }
                                )
                            },
                        );
                        if queued || (view && !level::next_block_tick_is_command_block(&mut world))
                        {
                            done = false;
                            break;
                        }
                    }
                    if done {
                        level::finish_block_ticks(&mut world);
                        level::scheduled_fluid_ticks(&mut world);
                    }
                    done
                };
            if done {
                break;
            }
            self.drain_command_block_runs();
            if self.command_view {
                let next = level::next_block_tick_is_command_block(&mut self.level_blocks());
                if !next {
                    self.close_command_view();
                }
            }
        }
        #[cfg(test)]
        self.phase_ran(Phase::Scheduled);
    }

    /// Step 5b: the lifecycle transitions, then the ticking levels and the first unpack of
    /// the chunks that became block ticking (see the module documentation).
    pub(super) fn update_ticking_levels(&mut self) {
        let transitions = self.world.chunks.take_transitions();
        for transition in &transitions {
            match *transition {
                ChunkTransition::Ready(pos) => self.chunk_ready(pos),
                ChunkTransition::Lit(pos) => {
                    for dz in -1..=1 {
                        for dx in -1..=1 {
                            self.generation_spawn(ChunkPos::new(pos.x + dx, pos.z + dz));
                        }
                    }
                }
                ChunkTransition::Unloaded(pos) => self.chunk_unloaded(pos),
            }
        }
        for pos in self.world.chunks.take_post_process_due(&transitions) {
            self.post_process_chunk(pos);
        }
        // Paper's ender-pearl keep-alive tickets follow the live pearls (step 5b, before the
        // levels that read them).
        self.sync_pearl_tickers();
        let distance = tick_distance(&self.settings);
        let players = &self.players;
        let started = self.world.chunks.update_ticking_for(
            distance,
            !transitions.is_empty(),
            &|connection| {
                players
                    .get(&connection)
                    .is_none_or(|player| !player.body_removed())
            },
        );
        let now = self.game_time();
        for pos in started {
            self.unpack_saved_ticks(pos, now);
        }
        #[cfg(test)]
        self.phase_ran(Phase::Levels);
    }

    /// Vanilla's `LevelChunk.postProcessGeneration`: revisits the positions generation marked
    /// (fluids that must flow, bubble columns, shapes that depend on later writes), once, when
    /// the chunk and its 8 neighbours are full and lit, before the chunk is sent and before its
    /// saved ticks unpack. See [`plank_game::world::post_process`].
    fn post_process_chunk(&mut self, pos: ChunkPos) {
        let Some(chunk) = self.world.chunks.get_mut(pos) else {
            return;
        };
        let min_section = chunk.min_section_y();
        let marks = chunk.take_post_processing();
        let mut positions = Vec::new();
        for (index, list) in marks.sections().iter().enumerate() {
            let base_y = (min_section + i32::try_from(index).unwrap_or(0)) * 16;
            for &packed in list {
                positions.push(BlockPos::new(
                    pos.x * 16 + i32::from(packed & 15),
                    base_y + i32::from((packed >> 4) & 15),
                    pos.z * 16 + i32::from((packed >> 8) & 15),
                ));
            }
        }
        if positions.is_empty() {
            return;
        }
        let mut world = self.level_blocks();
        level::post_process_chunk(&mut world, &positions);
    }

    /// The creature pass of a newly generated chunk, once, when it and its neighbours are
    /// ready and lit (asked whenever a chunk of its 3×3 is lit; vanilla's `SPAWN` status, see [`super::spawning::chunk_gen`]); generators without one skip it.
    fn generation_spawn(&mut self, pos: ChunkPos) {
        if !self.world.chunks.take_generation_spawn(pos) {
            return;
        }
        let Some(region) = self.world.generator.creature_spawn_random(pos) else {
            return;
        };
        let seed = self.world.level_state.seed();
        let mut world = self.level_blocks();
        let _ = super::spawning::chunk_gen::spawn_new_chunk(&mut world, pos, seed, region);
    }

    /// A chunk became `Ready` (Plank's FULL): its tick containers join the runners and the
    /// block entities it was loaded with that tick get their tickers.
    fn chunk_ready(&mut self, pos: ChunkPos) {
        let Some(chunk) = self.world.chunks.get_mut(pos) else {
            return;
        };
        // Before the tickers: Paper's packed block entities tick like the others.
        plank_game::block_entity::promote_pending(chunk);
        let context = &mut self.block_changes.context;
        let ticks = chunk.scheduled_ticks();
        context.block_ticks.register_chunk(pos, &ticks.blocks);
        context.fluid_ticks.register_chunk(pos, &ticks.fluids);
        context.tickers.add_chunk(chunk, &context.environment);
        // M11e BR: the level's POI index sees the chunk's blocks.
        self.world.chunks.reconcile_poi(pos);
    }

    /// A `Ready` chunk unloaded: it leaves the runners and takes its live block entities and
    /// tickers with it.
    fn chunk_unloaded(&mut self, pos: ChunkPos) {
        let context = &mut self.block_changes.context;
        context.block_ticks.unregister_chunk(pos);
        context.fluid_ticks.unregister_chunk(pos);
        context.block_entities.unload_chunk(pos);
        context.tickers.unload_chunk(pos);
        // A reloaded gateway is a fresh block entity in vanilla: its transient cooldown
        // does not survive the unload.
        context
            .gateway_cooldowns
            .retain(|gateway, _| gateway.chunk() != pos);
        context.game_events.unregister_block_entities_in(pos);
        self.world.chunks.ticking.forget(pos);
    }

    /// A chunk is block ticking for the first time since it became `Ready`: its saved ticks
    /// become runnable at game time `now` and the runners index it again (their index reads
    /// the new heads). The unpack counts as a save of the tick lists at `now`, even without
    /// saved ticks (Paper's save rule: the chunk needs no save at `now` for it, only once the
    /// game time moves on with ticks queued).
    fn unpack_saved_ticks(&mut self, pos: ChunkPos, now: i64) {
        let Some(chunk) = self.world.chunks.get_mut(pos) else {
            return;
        };
        let held = chunk.scheduled_ticks();
        let had_saved = !(held.blocks.loaded().is_empty() && held.fluids.loaded().is_empty());
        let ticks = chunk.scheduled_ticks_mut();
        ticks.unpack(now);
        if had_saved {
            let context = &mut self.block_changes.context;
            context.block_ticks.register_chunk(pos, &ticks.blocks);
            context.fluid_ticks.register_chunk(pos, &ticks.fluids);
        }
    }

    /// Step 5c: random ticks and the precipitation trigger over the entity-ticking chunks, in
    /// list order (D10, D11).
    pub(super) fn tick_random(&mut self) {
        let chunks = self.world.chunks.ticking.entity_ticking().to_vec();
        let mut world = self.level_blocks();
        level::random_ticks(&mut world, &chunks);
        #[cfg(test)]
        self.phase_ran(Phase::Random);
    }

    /// Step 6a′: the queued block events (D8). Their side effects go out in drain 2.
    pub(super) fn tick_block_events(&mut self) {
        let mut world = self.level_blocks();
        level::block_events(&mut world);
        #[cfg(test)]
        self.phase_ran(Phase::BlockEvents);
    }

    /// Step 6b′: the block-entity tickers (D9). Their side effects go out in drain 3.
    pub(super) fn tick_block_entities(&mut self) {
        let mut world = self.level_blocks();
        level::block_entities(&mut world);
        // M11c2 SC: the vibration particles a listener sent become level particle events,
        // which drain 3 sends to the players around them.
        let particles: Vec<_> = std::mem::take(&mut world.context().vibration_particles);
        for particle in particles {
            world.context().events.push(WorldEvent::Particles {
                particle: Particle::Vibration {
                    destination: particle.destination,
                    arrival_ticks: particle.arrival_ticks,
                },
                override_limiter: false,
                always_show: false,
                pos: [particle.pos.x, particle.pos.y, particle.pos.z],
                dist: [0.0; 3],
                max_speed: [0.0; 3],
                count: 1,
            });
        }
        // M11c2 SC: the shriekers' warden tracker changes reach their players.
        let tracker_updates = std::mem::take(&mut world.context().warden_tracker_updates);
        drop(world);
        for (id, tracker) in tracker_updates {
            if let Some(player) = self.players.values_mut().find(|p| p.entity_id() == id) {
                player.set_warden_tracker(tracker);
            }
        }
        #[cfg(test)]
        self.phase_ran(Phase::BlockEntities);
    }

    /// How many side effects the outbox holds (the mark a phase's drain starts from).
    pub(super) fn outbox_len(&self) -> usize {
        self.block_changes.context.events.events().len()
    }

    /// Outbox drains 2 and 3: the side effects pushed since the outbox held `mark` entries
    /// (sounds and level events, then `block_event` packets, in push order), their drops and
    /// item spawns. Earlier side effects stay queued, in front, for the next drain 1.
    pub(super) fn drain_phase_outbox(&mut self, mark: usize) {
        if self.outbox_len() <= mark {
            return;
        }
        let earlier = self.block_changes.context.events.split_off_front(mark);
        self.prepare_world_outbox();
        let items = broadcast::dispatch_events(
            &mut self.block_changes,
            &mut self.players,
            self.world.level,
            false,
            i32::from(self.settings.view_distance) * 16,
        );
        self.spawn_from_events(items);
        self.block_changes.context.events.prepend(earlier);
    }

    /// The player living tick's drain of what its own tick pushed since `mark`.
    ///
    /// One event at a time, spawning each item where it was pushed: in the
    /// official server a just-dropped item pairs at once (`addFreshEntity`
    /// into `ChunkMap.addEntity`, whose `updatePlayers` pairing sends are
    /// immediate on both versions), so a completion's item and its data go
    /// out before the level event the same completion fires after the drop.
    pub(super) fn drain_living_outbox(&mut self, mark: usize) {
        if self.outbox_len() <= mark {
            return;
        }
        let earlier = self.block_changes.context.events.split_off_front(mark);
        let segment: Vec<plank_game::world::events::WorldEvent> =
            self.block_changes.context.events.drain().collect();
        self.prepare_world_outbox();
        for event in segment {
            match event {
                item @ (plank_game::world::events::WorldEvent::SpawnItem { .. }
                | plank_game::world::events::WorldEvent::DropResources { .. }
                | plank_game::world::events::WorldEvent::AwardExperience { .. }) => {
                    self.spawn_from_events(vec![item]);
                }
                packet => {
                    self.block_changes.context.events.push(packet);
                    // One event at a time, so no late sounds to defer.
                    let items = broadcast::dispatch_events(
                        &mut self.block_changes,
                        &mut self.players,
                        self.world.level,
                        false,
                        i32::from(self.settings.view_distance) * 16,
                    );
                    self.spawn_from_events(items);
                }
            }
        }
        self.block_changes.context.events.prepend(earlier);
    }

    /// Test bookkeeping: `phase` ran; the side effects a test queued for it are pushed now, as
    /// if the phase's rules had pushed them.
    #[cfg(test)]
    fn phase_ran(&mut self, phase: Phase) {
        let probe = &mut self.block_changes.probe;
        probe.phases.push(phase);
        let (now, later): (Vec<_>, Vec<_>) = std::mem::take(&mut probe.inject)
            .into_iter()
            .partition(|(p, _)| *p == phase);
        probe.inject = later;
        for (_, event) in now {
            self.block_changes.context.events.push(event);
        }
    }
}

/// The tick distance `T = min(simulation-distance, view-distance)` of D5.
pub(super) fn tick_distance(settings: &ServerSettings) -> i32 {
    i32::from(settings.simulation_distance.min(settings.view_distance))
}

/// A phase of this module (test bookkeeping).
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Phase {
    /// 5a.
    Scheduled,
    /// 5b.
    Levels,
    /// 5c.
    Random,
    /// 6a′.
    BlockEvents,
    /// 6b′.
    BlockEntities,
}

/// What the phases did, and side effects tests push into them (the `probe` of
/// [`BlockChanges`](super::block_world::BlockChanges)).
#[cfg(test)]
#[derive(Debug, Default)]
pub(crate) struct TickProbe {
    /// The phases that ran, in order.
    pub phases: Vec<Phase>,
    /// Side effects to push when a phase runs, as if its rules had pushed them.
    pub inject: Vec<(Phase, plank_game::world::events::WorldEvent)>,
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Instant;

    use plank_data::blocks::default_state;
    use plank_data::dimension::{DimensionType, dimension_type};
    use plank_data::registry::static_registry;
    use plank_game::entity::item::SpawnSpec;
    use plank_game::world::events::{SoundSource, WorldEvent};
    use plank_game::world::flags::UpdateFlags;
    use plank_game::world::{BlockWorld, block_id};
    use plank_items::{ItemId, ItemStack};
    use plank_nbt::{Compound, Tag};
    use plank_ports::testing::MemoryStorage;
    use plank_ports::{ChunkKey, ChunkLoadResult, JoinRequest, Outbound, SpawnPoint, WorldInfo};
    use plank_protocol::Decode;
    use plank_protocol::ids::play::clientbound as cb;
    use plank_protocol::packets::play::{
        self, BlockEvent, BlockUpdate, ChunkBatchReceived, LevelEvent,
    };
    use plank_protocol::types::VarInt;
    use plank_types::{BlockPos, Difficulty, GameProfile};
    use plank_world::{BlockEntity, Chunk, LocalPos, SavedTick, ScheduledTicks, TickList};

    use super::super::tests::{Channel, Recorder, pump, state_full, test_ports};
    use super::super::{Inbound, ServerState};
    use super::*;
    use crate::StorageTuning;

    const ALL: [Phase; 5] = [
        Phase::Scheduled,
        Phase::Levels,
        Phase::Random,
        Phase::BlockEvents,
        Phase::BlockEntities,
    ];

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

    fn overworld() -> &'static DimensionType {
        dimension_type("minecraft:overworld").unwrap()
    }

    /// A server at view distance 2 with one player (connection 1) at the origin who received
    /// every chunk of their view.
    struct Game {
        state: ServerState,
        storage: Arc<MemoryStorage>,
        channel: Channel,
        recorder: Recorder,
    }

    impl Game {
        /// `simulation` is the simulation distance; `tune` edits the storage tuning;
        /// `prepare` scripts storage before the join.
        fn new(
            simulation: u8,
            tune: impl FnOnce(&mut StorageTuning),
            prepare: impl FnOnce(&MemoryStorage),
        ) -> Self {
            let (state, storage, channel) = state_full(
                2,
                tune,
                info(),
                |settings| settings.simulation_distance = simulation,
                test_ports(),
            );
            prepare(&storage);
            let recorder = Recorder::default();
            let mut game = Self {
                state,
                storage,
                channel,
                recorder,
            };
            game.state.handle(
                Inbound::Join(JoinRequest {
                    connection: 1,
                    profile: GameProfile::offline("Alex"),
                    client_info: None,
                    latency_ms: 0,
                    address: None,
                    sink: Box::new(game.recorder.clone()),
                }),
                Instant::now(),
            );
            game.pump();
            for _ in 0..30 {
                game.tick();
                if game.all_sent() {
                    break;
                }
            }
            assert!(game.all_sent());
            game.clear();
            game.state.block_changes.probe.phases.clear();
            game
        }

        fn all_sent(&self) -> bool {
            let player = &self.state.players[&1];
            player.view().chunks().all(|pos| player.is_chunk_sent(pos))
        }

        fn pump(&mut self) {
            pump(&mut self.state, &self.storage, &self.channel);
        }

        /// One tick, then storage and the chunk batch acknowledgement.
        fn tick(&mut self) {
            self.state.tick(Instant::now());
            self.pump();
            self.state.handle(
                Inbound::Packet {
                    connection: 1,
                    packet: play::Serverbound::ChunkBatchReceived(ChunkBatchReceived {
                        desired_chunks_per_tick: 64.0,
                    }),
                },
                Instant::now(),
            );
        }

        fn clear(&self) {
            self.recorder.0.lock().unwrap().clear();
        }

        /// Packets sent since the last clear whose id is in `ids`, as (id, body).
        fn sent(&self, ids: &[i32]) -> Vec<(i32, Vec<u8>)> {
            self.recorder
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

        fn inject(&mut self, phase: Phase, event: WorldEvent) {
            self.state.block_changes.probe.inject.push((phase, event));
        }

        fn phases(&mut self) -> Vec<Phase> {
            std::mem::take(&mut self.state.block_changes.probe.phases)
        }

        /// Moves the player's tickets (the centre of their ticking levels) to `center`, then
        /// ticks once.
        fn move_tickets(&mut self, center: ChunkPos) {
            let tick = self.state.tick_count;
            self.state.world.chunks.move_player(1, center, tick);
            self.state.tick(Instant::now());
        }
    }

    fn decode<P: Decode>(body: &[u8]) -> P {
        let mut input = body;
        P::decode(&mut input).unwrap()
    }

    fn kinds(sent: &[(i32, Vec<u8>)]) -> Vec<i32> {
        sent.iter().map(|(id, _)| *id).collect()
    }

    fn level_event(event: i32, pos: BlockPos) -> WorldEvent {
        WorldEvent::LevelEvent {
            event,
            pos,
            data: 0,
            global: false,
            except: None,
        }
    }

    fn sound(pos: BlockPos) -> WorldEvent {
        WorldEvent::Sound {
            sound: 1,
            source: SoundSource::Records,
            pos: [f64::from(pos.x), f64::from(pos.y), f64::from(pos.z)],
            volume: 3.0,
            pitch: 1.0,
            except: None,
        }
    }

    fn block_event(pos: BlockPos, b1: u8) -> WorldEvent {
        WorldEvent::BlockEvent {
            pos,
            block: block_id(default_state("minecraft:note_block").unwrap()),
            b0: 0,
            b1,
        }
    }

    fn stone() -> u16 {
        default_state("minecraft:stone").unwrap()
    }

    /// A stored chunk (saved, so a clean load) with `edit` applied.
    fn stored(pos: ChunkPos, edit: impl FnOnce(&mut Chunk)) -> ChunkLoadResult {
        let mut chunk = Chunk::empty(pos, overworld(), 0);
        edit(&mut chunk);
        chunk.mark_saved();
        ChunkLoadResult::Loaded(Box::new(chunk))
    }

    /// D7: `/tick freeze` stops 5a, 5c, 6a′ and 6b′ (5b always runs); a step and a sprint run
    /// whole ticks.
    #[test]
    fn phases_skip_when_frozen_and_step() {
        let mut game = Game::new(10, |_| {}, |_| {});
        game.state.tick(Instant::now());
        assert_eq!(game.phases(), ALL);

        game.state.tick_rate.freeze_command(true);
        let frozen_at = game.state.game_time();
        for _ in 0..2 {
            game.state.tick(Instant::now());
            assert_eq!(game.phases(), [Phase::Levels]);
        }
        assert_eq!(game.state.game_time(), frozen_at);

        assert!(game.state.tick_rate.step_game_if_paused(2));
        for _ in 0..2 {
            game.state.tick(Instant::now());
            assert_eq!(game.phases(), ALL);
        }
        game.state.tick(Instant::now());
        assert_eq!(game.phases(), [Phase::Levels]);
        assert_eq!(game.state.game_time(), frozen_at + 2);

        game.state.tick_rate.request_game_to_sprint(1);
        game.state.tick(Instant::now());
        assert_eq!(game.phases(), ALL);
    }

    /// D8 (app side): `block_event` packets follow the block-change broadcast, after the
    /// block events' own sounds, and reach only players within 64 blocks; while frozen they
    /// wait for the next step.
    #[test]
    fn block_event_after_block_updates() {
        let mut game = Game::new(10, |_| {}, |_| {});
        let changed = BlockPos::new(3, -60, 4);
        assert!(
            game.state
                .level_blocks()
                .set_block_default(changed, stone(), UpdateFlags::ALL)
        );
        let near = BlockPos::new(0, -60, 10);
        let far = BlockPos::new(0, -60, 70);
        game.inject(Phase::Random, level_event(2001, near));
        game.inject(Phase::BlockEvents, sound(near));
        game.inject(Phase::BlockEvents, block_event(near, 7));
        game.inject(Phase::BlockEvents, block_event(far, 8));
        game.tick();
        let sent = game.sent(&[
            cb::LEVEL_EVENT,
            cb::BLOCK_UPDATE,
            cb::SECTION_BLOCKS_UPDATE,
            cb::SOUND,
            cb::BLOCK_EVENT,
        ]);
        assert_eq!(
            kinds(&sent),
            [
                cb::LEVEL_EVENT,
                cb::BLOCK_UPDATE,
                cb::SOUND,
                cb::BLOCK_EVENT
            ]
        );
        assert_eq!(decode::<BlockUpdate>(&sent[1].1).pos, changed);
        let event: BlockEvent = decode(&sent[3].1);
        assert_eq!((event.pos, event.b0, event.b1), (near, 0, 7));

        // Frozen: the phase does not run, so its block events wait for the step.
        game.clear();
        game.state.tick_rate.freeze_command(true);
        game.inject(Phase::BlockEvents, block_event(near, 9));
        game.tick();
        assert!(game.sent(&[cb::BLOCK_EVENT]).is_empty());
        assert!(game.state.tick_rate.step_game_if_paused(1));
        game.tick();
        let sent = game.sent(&[cb::BLOCK_EVENT]);
        assert_eq!(sent.len(), 1);
        assert_eq!(decode::<BlockEvent>(&sent[0].1).b1, 9);
    }

    /// D7: drain 1 sends 5a's (and 5c's) side effects before the broadcast; drains 2 and 3
    /// send only what 6a′ and 6b′ pushed; anything queued before a phase waits for the next
    /// drain 1.
    #[test]
    fn drains_per_phase() {
        let mut game = Game::new(10, |_| {}, |_| {});
        let near = BlockPos::new(2, -60, 2);
        assert!(game.state.level_blocks().set_block_default(
            BlockPos::new(5, -60, 5),
            stone(),
            UpdateFlags::ALL
        ));
        game.inject(Phase::Scheduled, level_event(1000, near));
        game.inject(Phase::BlockEvents, sound(near));
        game.inject(Phase::BlockEntities, level_event(1001, near));
        game.tick();
        let sent = game.sent(&[cb::LEVEL_EVENT, cb::BLOCK_UPDATE, cb::SOUND]);
        assert_eq!(
            kinds(&sent),
            [
                cb::LEVEL_EVENT,
                cb::BLOCK_UPDATE,
                cb::SOUND,
                cb::LEVEL_EVENT
            ]
        );
        assert_eq!(decode::<LevelEvent>(&sent[0].1).event, 1000);
        assert_eq!(decode::<LevelEvent>(&sent[3].1).event, 1001);

        // A phase drain leaves what was queued before its mark.
        game.clear();
        let events = &mut game.state.block_changes.context.events;
        events.push(level_event(1002, near));
        let mark = game.state.outbox_len();
        let events = &mut game.state.block_changes.context.events;
        events.push(level_event(1003, near));
        game.state.drain_phase_outbox(mark);
        let sent = game.sent(&[cb::LEVEL_EVENT]);
        assert_eq!(sent.len(), 1);
        assert_eq!(decode::<LevelEvent>(&sent[0].1).event, 1003);
        assert_eq!(game.state.outbox_len(), 1);
        // Nothing queued since the mark: nothing is sent.
        game.state.drain_phase_outbox(1);
        assert_eq!(game.sent(&[cb::LEVEL_EVENT]).len(), 1);
        game.clear();
        game.tick();
        let sent = game.sent(&[cb::LEVEL_EVENT]);
        assert_eq!(sent.len(), 1);
        assert_eq!(decode::<LevelEvent>(&sent[0].1).event, 1002);
    }

    /// D6 dropped (S2): a change in a chunk the player has but that is not block ticking is
    /// still sent.
    #[test]
    fn changes_outside_block_ticking_still_sent() {
        // Simulation distance 1: block ticking reaches Chebyshev 2; the view (radius 2, with
        // its two-chunk buffer) holds (3, 0).
        let mut game = Game::new(1, |_| {}, |_| {});
        let chunk = ChunkPos::new(3, 0);
        assert!(game.state.players[&1].is_chunk_sent(chunk));
        assert!(!game.state.world.chunks.is_block_ticking(chunk));
        assert!(
            game.state
                .world
                .chunks
                .is_block_ticking(ChunkPos::new(2, 2))
        );
        let pos = BlockPos::new(50, -60, 3);
        assert!(
            game.state
                .level_blocks()
                .set_block_default(pos, stone(), UpdateFlags::ALL)
        );
        game.tick();
        let sent = game.sent(&[cb::BLOCK_UPDATE]);
        assert_eq!(sent.len(), 1);
        assert_eq!(decode::<BlockUpdate>(&sent[0].1).pos, pos);
    }

    /// D5, D9: a chunk registers its tick containers (and the tickers of its block entities)
    /// when it becomes Ready, and leaves the runners when it unloads.
    #[test]
    fn register_ready_unregister_unload() {
        let piston = ChunkPos::new(1, 0);
        let at = BlockPos::new(20, -60, 3);
        let kind = static_registry("minecraft:block_entity_type")
            .and_then(|registry| registry.id_of("minecraft:piston"))
            .unwrap();
        let mut game = Game::new(
            10,
            |tuning| tuning.chunk_unload_delay_ticks = 1,
            |storage| {
                storage.script_chunk(
                    ChunkKey::overworld(piston),
                    stored(piston, |chunk| {
                        let moving = default_state("minecraft:moving_piston").unwrap();
                        chunk.set_block_state(4, at.y, 3, moving);
                        let entity = BlockEntity::new_at(kind, at.x, at.y, at.z).unwrap();
                        chunk
                            .block_entities_mut()
                            .insert(LocalPos::from_block(at.x, at.y, at.z), entity);
                    }),
                );
            },
        );
        let loaded: Vec<ChunkPos> = (-4..=4)
            .flat_map(|x| (-4..=4).map(move |z| ChunkPos::new(x, z)))
            .collect();
        let context = &game.state.block_changes.context;
        for pos in &loaded {
            assert!(context.block_ticks.is_registered(*pos), "{pos}");
            assert!(context.fluid_ticks.is_registered(*pos), "{pos}");
        }
        assert!(!context.block_ticks.is_registered(ChunkPos::new(5, 0)));
        let tickers: Vec<(BlockPos, u32)> = context
            .tickers
            .tickers()
            .iter()
            .map(|t| (t.pos, t.kind))
            .collect();
        assert_eq!(tickers, [(at, kind)]);

        // The player's tickets move far away: every chunk unloads (at least 50 per tick).
        for _ in 0..4 {
            game.move_tickets(ChunkPos::new(100, 0));
        }
        let context = &game.state.block_changes.context;
        for pos in &loaded {
            assert!(game.state.world.chunks.get(*pos).is_none(), "{pos}");
            assert!(!context.block_ticks.is_registered(*pos), "{pos}");
            assert!(!context.fluid_ticks.is_registered(*pos), "{pos}");
        }
        assert!(context.tickers.is_empty());
    }

    /// Chunk post-processing: positions generation marked are revisited once, before the chunk
    /// is sent (its neighbours are full and lit): a water source over air flows, its fluid
    /// ticks are scheduled, the list is cleared and the chunk needs a save.
    #[test]
    fn post_processing_runs_once_before_the_chunk_is_sent() {
        let origin = ChunkPos::new(0, 0);
        let water = default_state("minecraft:water").unwrap();
        let mut game = Game::new(
            2,
            |_| {},
            |storage| {
                storage.script_chunk(
                    ChunkKey::overworld(origin),
                    stored(origin, |chunk| {
                        chunk.set_block(5, 70, 5, water);
                        chunk.mark_post_processing(5, 70, 5);
                        // Two marks on stone: they change nothing.
                        chunk.mark_post_processing(0, 70, 0);
                        chunk.mark_post_processing(0, 70, 0);
                        chunk.mark_saved();
                    }),
                );
            },
        );
        let below = BlockPos::new(5, 69, 5);
        let flowing = game.state.level_blocks().state(below);
        assert_ne!(flowing, 0, "the water flowed down");
        assert_eq!(
            plank_game::fluids::state::fluid_type(flowing),
            plank_game::fluids::FLOWING_WATER
        );
        let chunk = game.state.world.chunks.get(origin).unwrap();
        assert!(chunk.post_processing().is_empty());
        assert!(chunk.is_unsaved());
        let holder = &game.state.world.chunks.holders[&origin];
        assert!(holder.post_processed);

        // Ticking on does not process it again: the water that settled stays settled.
        let after = game.state.level_blocks().state(below);
        for _ in 0..3 {
            game.state.tick(Instant::now());
        }
        assert_eq!(
            plank_game::fluids::state::fluid_type(game.state.level_blocks().state(below)),
            plank_game::fluids::state::fluid_type(after)
        );
    }

    /// D5, S8: saved ticks stay pending while the chunk is only Ready; the first time it is
    /// block ticking they unpack at the current game time, and never again.
    #[test]
    fn unpack_on_first_block_ticking_only() {
        let with_ticks = ChunkPos::new(3, 0);
        let without = ChunkPos::new(3, 1);
        let farmland = block_id(default_state("minecraft:farmland").unwrap());
        let mut game = Game::new(
            1,
            |_| {},
            |storage| {
                storage.script_chunk(
                    ChunkKey::overworld(with_ticks),
                    stored(with_ticks, |chunk| {
                        *chunk.scheduled_ticks_mut() = ScheduledTicks {
                            blocks: TickList::from_saved(vec![SavedTick {
                                kind: farmland,
                                pos: BlockPos::new(49, -61, 1),
                                delay: 100,
                                priority: 0,
                                flowing: false,
                            }]),
                            fluids: TickList::from_saved(vec![SavedTick {
                                kind: 2,
                                pos: BlockPos::new(50, -60, 1),
                                delay: 50,
                                priority: 0,
                                flowing: false,
                            }]),
                        };
                    }),
                );
                storage.script_chunk(ChunkKey::overworld(without), stored(without, |_| {}));
            },
        );
        // Lighting changed their light; as if they were saved since.
        for pos in [with_ticks, without] {
            game.state.world.chunks.get_mut(pos).unwrap().mark_saved();
        }
        let chunks = &game.state.world.chunks;
        // Ready, lit and sent, not block ticking (Chebyshev 3 > 1 + 1): pending, not runnable.
        assert!(!chunks.is_block_ticking(with_ticks));
        let chunk = chunks.get(with_ticks).unwrap();
        assert!(chunk.scheduled_ticks().blocks.peek().is_none());
        assert!(chunk.scheduled_ticks().fluids.peek().is_none());
        assert!(!chunk.is_unsaved());
        // Registered, with nothing indexed yet.
        let context = &game.state.block_changes.context;
        assert!(context.block_ticks.is_registered(with_ticks));
        assert_eq!(context.block_ticks.next_trigger(with_ticks), None);
        assert_eq!(context.fluid_ticks.next_trigger(with_ticks), None);

        // The tickets move one chunk east: (3, 0) and (3, 1) are block ticking.
        game.move_tickets(ChunkPos::new(1, 0));
        let now = game.state.game_time();
        let chunks = &game.state.world.chunks;
        assert!(chunks.is_block_ticking(with_ticks));
        let chunk = chunks.get(with_ticks).unwrap();
        let ticks = chunk.scheduled_ticks();
        assert_eq!(ticks.blocks.peek().unwrap().trigger_tick, now + 100);
        assert_eq!(ticks.fluids.peek().unwrap().trigger_tick, now + 50);
        assert_eq!(ticks.blocks.pack(now + 1)[0].delay, 99);
        // Unpacking counts as a save of the tick lists at `now` (Paper's rule): nothing to
        // write at `now` (a frozen server rewrites nothing), but the queued delays are stale
        // one game tick later. The chunk's own flag is untouched.
        assert!(!chunk.is_unsaved());
        assert!(!chunk.is_unsaved_at(now));
        assert!(chunk.is_unsaved_at(now + 1));
        // The runners index the new heads.
        let context = &game.state.block_changes.context;
        assert_eq!(
            context.block_ticks.next_trigger(with_ticks),
            Some(now + 100)
        );
        assert_eq!(context.fluid_ticks.next_trigger(with_ticks), Some(now + 50));
        // A chunk without ticks has nothing queued: it never needs a save for its ticks.
        assert!(chunks.is_block_ticking(without));
        let chunk = chunks.get(without).unwrap();
        assert!(!chunk.is_unsaved());
        assert!(!chunk.is_unsaved_at(now));
        assert!(!chunk.is_unsaved_at(now + 1));

        // Saved, then out of block ticking and back in: no second unpack (a second one would
        // re-base nothing, but would count as a save at the new game time).
        let chunk = game.state.world.chunks.get_mut(with_ticks).unwrap();
        chunk.mark_saved_at(now);
        assert!(!chunk.is_unsaved_at(now));
        game.move_tickets(ChunkPos::new(0, 0));
        assert!(!game.state.world.chunks.is_block_ticking(with_ticks));
        game.move_tickets(ChunkPos::new(1, 0));
        let later = game.state.game_time();
        assert!(later > now);
        let chunks = &game.state.world.chunks;
        assert!(chunks.is_block_ticking(with_ticks));
        let chunk = chunks.get(with_ticks).unwrap();
        assert_eq!(
            chunk.scheduled_ticks().blocks.peek().unwrap().trigger_tick,
            now + 100
        );
        assert!(!chunk.is_unsaved());
        assert!(
            chunk.is_unsaved_at(later),
            "queued ticks and a later game time"
        );
    }

    /// D5: item entities tick only in entity-ticking chunks (M7's "3×3 Ready" rule is gone).
    #[test]
    fn items_tick_only_in_entity_ticking_chunks() {
        // Simulation distance 1: entity ticking is Chebyshev ≤ 1.
        let mut game = Game::new(1, |_| {}, |_| {});
        let spawn = |x: f64| SpawnSpec {
            pos: [x, -50.0, 0.5],
            motion: [0.0; 3],
            pickup_delay: 10,
            thrower: None,
        };
        let stack = ItemStack::of(ItemId::from_name("minecraft:stone").unwrap(), 1);
        let inside = game.state.spawn_item(stack.clone(), &spawn(16.5)).unwrap();
        let outside = game.state.spawn_item(stack, &spawn(32.5)).unwrap();
        game.state.tick(Instant::now());
        assert!(
            game.state.item_mut(inside).unwrap().0.pos.y < -50.0,
            "falls"
        );
        let still = game.state.item_mut(outside).unwrap().0.pos.y;
        assert!((still - -50.0).abs() < f64::EPSILON, "does not move");
    }

    /// A scattered item's constructor draws its motion from the entity random before the
    /// container's motion replaces it (`Containers.dropItemStack`).
    #[test]
    fn a_replaced_item_motion_is_still_drawn() {
        let mut game = Game::new(1, |_| {}, |_| {});
        let spawn = SpawnSpec {
            pos: [16.5, -50.0, 0.5],
            motion: [0.0, 0.1, 0.0],
            pickup_delay: 0,
            thrower: None,
        };
        let stack = ItemStack::of(ItemId::from_name("minecraft:stone").unwrap(), 1);
        let mut expected = game.state.block_changes.context.entity_random.clone();
        // Both kinds of source, as they come out of the outbox.
        for motion_drawn in [false, true] {
            game.state
                .spawn_from_events(vec![plank_game::world::events::WorldEvent::SpawnItem {
                    pos: spawn.pos,
                    stack: stack.clone(),
                    motion: Some(spawn.motion),
                    pickup_delay: 0,
                    thrower: None,
                    owner: None,
                    motion_drawn,
                }]);
            let _ = plank_game::util::uuid::insecure_uuid(&mut expected);
            let _ = plank_game::entity::item::constructor_yaw(&mut expected);
            if !motion_drawn {
                let _ = plank_game::entity::item::default_motion(&mut expected);
            }
            assert_eq!(game.state.block_changes.context.entity_random, expected);
        }
    }

    /// D4: the runners' caps come from the settings (`plank.toml [ticks]`), at least 1.
    #[test]
    fn caps_from_settings_reach_the_runners() {
        let (mut state, _storage, _channel) = state_full(
            2,
            |_| {},
            info(),
            |settings| {
                settings.max_block_ticks = 7;
                settings.max_fluid_ticks = 0;
            },
            test_ports(),
        );
        state.tick(Instant::now());
        let context = &state.block_changes.context;
        assert_eq!(context.block_ticks.cap(), 7);
        assert_eq!(context.fluid_ticks.cap(), 1);
    }

    fn retrogen_chunk(pos: ChunkPos, edit: impl FnOnce(&mut Chunk)) -> Chunk {
        use plank_data::GameVersion;
        let plains = plank_data::registry::synced_registry("minecraft:worldgen/biome")
            .unwrap()
            .id_of("minecraft:plains")
            .unwrap();
        let mut chunk = Chunk::empty_for(GameVersion::V26_4, pos, overworld(), plains);
        chunk
            .carried_mut()
            .insert_root("status", "minecraft:noise_biomes");
        chunk.carried_mut().insert_root(
            "retrogen",
            Compound::new()
                .with("target_status", "minecraft:full")
                .with(
                    "statuses_to_rerun",
                    Tag::List(vec![Tag::from("minecraft:biomes")]),
                ),
        );
        edit(&mut chunk);
        chunk.mark_saved();
        chunk
    }

    /// T8: a stored 26.4 chunk that owes the biomes step starts its scheduled ticks once it
    /// is ready.
    #[test]
    fn a_retrogen_chunk_starts_its_scheduled_ticks() {
        plank_mojang::testing::install_registries().expect("official server jar");
        plank_data::game_data::install(plank_data::GameVersion::V26_4);
        let origin = ChunkPos::new(0, 0);
        let sand = default_state("minecraft:sand").unwrap();
        let at = BlockPos::new(8, 0, 8);
        let chunk = retrogen_chunk(origin, |chunk| {
            chunk.set_block(8, 0, 8, sand);
            *chunk.scheduled_ticks_mut() = ScheduledTicks {
                blocks: TickList::from_saved(vec![SavedTick {
                    kind: block_id(sand),
                    pos: at,
                    delay: 1,
                    priority: 0,
                    flowing: false,
                }]),
                fluids: TickList::new(),
            };
        });
        let mut game = Game::new(
            10,
            |_| {},
            |storage| {
                storage.script_chunk(
                    ChunkKey::overworld(origin),
                    ChunkLoadResult::Loaded(Box::new(chunk)),
                );
            },
        );
        for _ in 0..5 {
            game.tick();
        }
        assert_ne!(
            game.state.level_blocks().state(at),
            sand,
            "the stored tick fired and the sand fell"
        );
    }

    /// T8: a stored 26.4 chunk that owes the biomes step registers and starts the ticker of
    /// the block entity it was loaded with.
    #[test]
    fn a_retrogen_chunk_starts_its_block_entity_tickers() {
        plank_mojang::testing::install_registries().expect("official server jar");
        plank_data::game_data::install(plank_data::GameVersion::V26_4);
        let origin = ChunkPos::new(0, 0);
        let moving = default_state("minecraft:moving_piston").unwrap();
        let piston = static_registry("minecraft:block_entity_type")
            .and_then(|registry| registry.id_of("minecraft:piston"))
            .unwrap();
        let at = BlockPos::new(4, 0, 4);
        let chunk = retrogen_chunk(origin, |chunk| {
            chunk.set_block(4, 0, 4, moving);
            let mut entity = BlockEntity::new_at(piston, at.x, at.y, at.z).unwrap();
            entity.nbt.insert("progress", 1.0f32);
            chunk
                .block_entities_mut()
                .insert(LocalPos::from_block(at.x, at.y, at.z), entity);
        });
        let mut game = Game::new(
            10,
            |_| {},
            |storage| {
                storage.script_chunk(
                    ChunkKey::overworld(origin),
                    ChunkLoadResult::Loaded(Box::new(chunk)),
                );
            },
        );
        for _ in 0..5 {
            game.tick();
        }
        assert_ne!(
            game.state.level_blocks().state(at),
            moving,
            "the ticker ran and landed the moving piston"
        );
    }

    #[test]
    fn tick_distance_is_the_smaller_distance() {
        let settings = |view_distance, simulation_distance| ServerSettings {
            view_distance,
            simulation_distance,
            ..ServerSettings::default()
        };
        assert_eq!(tick_distance(&settings(10, 4)), 4);
        assert_eq!(tick_distance(&settings(6, 12)), 6);
        assert_eq!(tick_distance(&settings(2, 2)), 2);
    }
}
