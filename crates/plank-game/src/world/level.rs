//! The tick phase driver (M9 design D38): the game-loop phases that run game rules over any
//! [`BlockWorld`]. The application calls them at D7's steps 5a, 5c, 6a′, 6b (the entity phase,
//! M10 design D8) and 6b′ (only while the game runs normally, after the game time advanced);
//! [`MemoryWorld::step`] runs them in that order for the in-process tests.
//!
//! `handling_tick` is set at the start of [`scheduled_ticks`] and cleared at the end of
//! [`block_events`] (pistons read it).
//!
//! [`MemoryWorld::step`]: super::memory::MemoryWorld::step

use plank_types::ChunkPos;

use crate::entity::players::PlayerPort;

use super::BlockWorld;
use super::ticks::{TickKind, level as runner};

/// Step 5a: block ticks, then fluid ticks (D4), at the world's game time.
pub fn scheduled_ticks(world: &mut dyn BlockWorld) {
    world.context().handling_tick = true;
    runner::run(world, TickKind::Block);
    runner::run(world, TickKind::Fluid);
}

/// The block-tick half of step 5a, driven one tick at a time by the application so that
/// a command block's run happens inline, between the scheduled ticks around it (vanilla
/// `CommandBlock.tick` executes in its tick). [`prepare_block_ticks`] collects the due
/// block ticks, [`block_tick_step`] runs the next one, [`finish_block_ticks`] cleans up.
pub fn prepare_block_ticks(world: &mut dyn BlockWorld) {
    world.context().handling_tick = true;
    runner::begin(world, TickKind::Block);
}

/// Runs the next due block tick; `false` when none is left.
pub fn block_tick_step(world: &mut dyn BlockWorld) -> bool {
    runner::step(world, TickKind::Block)
}

/// Whether the next [`block_tick_step`] ticks a command block.
pub fn next_block_tick_is_command_block(world: &mut dyn BlockWorld) -> bool {
    runner::next_is_command_block(world)
}

/// Forgets the block run list after the last [`block_tick_step`].
pub fn finish_block_ticks(world: &mut dyn BlockWorld) {
    runner::finish(world, TickKind::Block);
}

/// The fluid-tick half of step 5a (D4), at the world's game time.
pub fn scheduled_fluid_ticks(world: &mut dyn BlockWorld) {
    runner::run(world, TickKind::Fluid);
}

/// Step 5c: random ticks and the precipitation trigger over the entity-ticking chunks, in
/// list order (D10, D11).
pub fn random_ticks(world: &mut dyn BlockWorld, entity_ticking: &[ChunkPos]) {
    for &chunk in entity_ticking {
        super::random_ticks::tick_chunk(world, chunk);
    }
}

/// Step 6a′: the queued block events (D8); clears `handling_tick`.
pub fn block_events(world: &mut dyn BlockWorld) {
    super::block_events::run(world);
    world.context().handling_tick = false;
}

/// Step 6b (M10 design D8): the domain part of the entity phase
/// ([`crate::entity::tick_entities`]); the players' `commonTick` part runs before it and the
/// entity outbox is drained after it (drain 2b). `players` is the port to the players the
/// projectile ticks hurt and change at once (M10b B9).
pub fn entities(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort) {
    crate::entity::tick_entities(world, players);
}

/// Step 6b while the game is frozen: the vehicles that carry players and their passengers
/// ([`crate::entity::tick_ridden_entities`]).
pub fn ridden_entities(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    riders: &[(i32, i32)],
) -> std::collections::BTreeSet<i32> {
    crate::entity::tick_ridden_entities(world, players, riders)
}

/// Step 6b′: the block-entity tickers (D9).
pub fn block_entities(world: &mut dyn BlockWorld) {
    super::be_tickers::run(world);
}

/// Chunk post-processing (`LevelChunk.postProcessGeneration`): see
/// [`post_process`](super::post_process).
pub fn post_process_chunk(world: &mut dyn BlockWorld, positions: &[plank_types::BlockPos]) {
    super::post_process::post_process(world, positions);
}
