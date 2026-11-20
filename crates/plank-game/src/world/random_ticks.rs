//! Random ticks and the precipitation trigger over the entity-ticking chunks (M9 design D10,
//! D11; Paper's per-section model, TK §1.6.2, §1.7).
//!
//! Per chunk in list order: the precipitation trigger ([`super::precipitation`]), then, while
//! `random_tick_speed > 0`, per section bottom to top that lists randomly ticking positions,
//! `random_tick_speed` draws of `next_int() & 4095` from the context's
//! [`SimpleRandom`](super::random::SimpleRandom); an index below the list length ticks that
//! position through [`BlockBehaviour::random_tick`](crate::blocks::BlockBehaviour::random_tick).
//!
//! W0 stub (package K2): does nothing.

use plank_types::ChunkPos;

use super::BlockWorld;

/// Random ticks of one entity-ticking chunk (the precipitation trigger first).
pub fn tick_chunk(world: &mut dyn BlockWorld, chunk: ChunkPos) {
    let _ = (world, chunk);
}
