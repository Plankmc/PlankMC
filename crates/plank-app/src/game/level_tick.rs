//! The tick phases of M9 design D7 that run game rules, between the existing steps of
//! [`ServerState::tick`]:
//!
//! | Step | Work | Gate | Method |
//! |---|---|---|---|
//! | 5a | block ticks, then fluid ticks | runs | `tick_scheduled` |
//! | 5b | ticking levels and lifecycle transitions | always | `update_ticking_levels` |
//! | 5c | random ticks, precipitation trigger | runs | `tick_random` |
//! | 6a′ | block events, then outbox drain 2 | runs | `tick_block_events` |
//! | 6b′ | block-entity tickers, then outbox drain 3 | runs | `tick_block_entities` |
//!
//! "Runs" is the tick rate manager's `runs_normally` (`/tick freeze` stops these phases; step
//! and sprint run whole ticks). Outbox drain 1 is the existing step 6a. Drains 2 and 3
//! ([`ServerState::drain_phase_outbox`]) send only what their phase pushed: side effects
//! pushed before the phase (6b's) keep waiting for the next drain 1, as in M7.
//!
//! W0 skeleton: the phases call the domain's phase driver (`plank_game::world::level`), whose
//! bodies are stubs; package K3 owns this file.

use plank_game::world::level;

use super::ServerState;
use super::broadcast;
use super::chunks::ChunkTransition;

impl ServerState {
    /// Step 5a: scheduled block and fluid ticks (D4).
    pub(super) fn tick_scheduled(&mut self) {
        let mut world = self.level_blocks();
        level::scheduled_ticks(&mut world);
    }

    /// Step 5b: the lifecycle transitions since the last tick (D5): a chunk that became Ready
    /// registers its tick containers with the runners, an unloaded one leaves them and drops
    /// its live block entities and tickers. W0: the ticking levels themselves are K3's.
    pub(super) fn update_ticking_levels(&mut self) {
        for transition in self.world.chunks.take_transitions() {
            let context = &mut self.block_changes.context;
            match transition {
                ChunkTransition::Ready(pos) => {
                    if let Some(chunk) = self.world.chunks.get(pos) {
                        let ticks = chunk.scheduled_ticks();
                        context.block_ticks.register_chunk(pos, &ticks.blocks);
                        context.fluid_ticks.register_chunk(pos, &ticks.fluids);
                    }
                }
                ChunkTransition::Lit(_) => {}
                ChunkTransition::Unloaded(pos) => {
                    context.block_ticks.unregister_chunk(pos);
                    context.fluid_ticks.unregister_chunk(pos);
                    context.block_entities.unload_chunk(pos);
                    context.tickers.unload_chunk(pos);
                }
            }
        }
    }

    /// Step 5c: random ticks and the precipitation trigger over the entity-ticking chunks
    /// (D10, D11).
    pub(super) fn tick_random(&mut self) {
        let chunks = self.world.chunks.ticking.entity_ticking().to_vec();
        let mut world = self.level_blocks();
        level::random_ticks(&mut world, &chunks);
    }

    /// Step 6a′: the queued block events (D8).
    pub(super) fn tick_block_events(&mut self) {
        let mut world = self.level_blocks();
        level::block_events(&mut world);
    }

    /// Step 6b′: the block-entity tickers (D9).
    pub(super) fn tick_block_entities(&mut self) {
        let mut world = self.level_blocks();
        level::block_entities(&mut world);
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
        let items = broadcast::dispatch_events(&mut self.block_changes, &mut self.players);
        self.spawn_from_events(items);
        self.block_changes.context.events.prepend(earlier);
    }
}
