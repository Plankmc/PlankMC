//! The tick phase driver (M9 design D38): the four game-loop phases that run game rules over
//! any [`BlockWorld`]. The application calls them at D7's steps 5a, 5c, 6a′ and 6b′ (only
//! while the game runs normally); [`MemoryWorld::step`](super::memory::MemoryWorld::step)
//! runs them in that order for the in-process tests.
//!
//! `handling_tick` is set at the start of [`scheduled_ticks`] and cleared at the end of
//! [`block_events`] (pistons read it).
//!
//! W0 stubs (package K2): only the `handling_tick` flag is maintained.

use plank_types::ChunkPos;

use super::BlockWorld;

/// Step 5a: block ticks, then fluid ticks (D4).
pub fn scheduled_ticks(world: &mut dyn BlockWorld) {
    world.context().handling_tick = true;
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
    world.context().handling_tick = false;
}

/// Step 6b′: the block-entity tickers (D9).
pub fn block_entities(world: &mut dyn BlockWorld) {
    let _ = world;
}
