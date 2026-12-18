//! # plank-world
//!
//! **Layer:** domain (pure: no I/O, no async, no wall clock, no `unsafe`; read-only lookup
//! tables built on first use are allowed).
//!
//! In-memory world storage with the same shape vanilla uses, so behaviour (and the network
//! and disk forms) can match exactly:
//!
//! * [`BitStorage`]: fixed-width values packed into `u64`s without spanning (`SimpleBitStorage`).
//! * [`PalettedContainer`]: block states (4096 per section) or biomes (64 per 26.3 section and
//!   for 26.4's noise biomes, 4096 per 26.4 section) with vanilla's palette strategies, and
//!   their disk form ([`DiskContainer`]).
//! * [`Section`] / [`Chunk`]: a column of sections with block counts, [`Heightmaps`],
//!   [`ChunkLight`], [`BlockEntities`] and [`CarriedData`], and whether it has unsaved changes.
//!   Chunks share their parts copy-on-write, so a clone is a cheap snapshot for saving.
//! * [`ProtoCarry`]: what a stored, unfinished (proto) chunk passes on to its replacement.
//! * [`LightLayer`] / [`LightNibble`]: 2048-byte nibble arrays (`DataLayer`) and the light
//!   states Paper's Starlight engine keeps per section.
//! * [`light`]: the light engine, a port of Starlight ([`light::LightEngine`]).
//! * [`ScheduledTicks`]: a chunk's scheduled block and fluid ticks, recorded but not run.
//! * [`block_flags()`]: per-state facts (air, fluid, heightmap tags) precomputed for hot paths.
//!
//! The wire encoding of these structures lives in the application layer and the NBT encoding
//! in the Anvil adapter; both read them through the accessors here.

#![forbid(unsafe_code)]

mod bit_storage;
mod block_entity;
pub mod block_flags;
mod carried;
mod chunk;
mod heightmap;
pub mod light;
mod palette;
pub mod scheduled_ticks;
pub mod structure_bounds;

pub use bit_storage::{BitStorage, WrongWordCount};
pub use block_entity::{
    BlockEntities, BlockEntity, LocalPos, expected_block_entity, is_valid_for, sends_update_packet,
};
pub use block_flags::block_flags;
pub use carried::{CarriedData, PostProcessing, ProtoCarry};
pub use chunk::{BlockWrite, BlockWriteBatch, Chunk, ChunkError, ChunkParts, DebugBlocks, Section};
pub use heightmap::{HeightmapKind, Heightmaps, WrongLength};
pub use light::{ChunkLight, LAYER_BYTES, LightLayer, LightNibble, LightOrigin};
pub use palette::{ContainerKind, DiskContainer, Palette, PaletteError, PalettedContainer};
pub use scheduled_ticks::{SavedTick, ScheduledTick, ScheduledTicks, TickList};

/// Smallest `n` such that `2^n >= value` (vanilla's `Mth.ceillog2`); 0 for 0 and 1.
pub const fn ceil_log2(value: u32) -> u32 {
    if value <= 1 {
        0
    } else {
        32 - (value - 1).leading_zeros()
    }
}

#[cfg(test)]
mod tests {
    use super::ceil_log2;

    #[test]
    fn ceil_log2_matches_vanilla() {
        assert_eq!(ceil_log2(0), 0);
        assert_eq!(ceil_log2(1), 0);
        assert_eq!(ceil_log2(2), 1);
        assert_eq!(ceil_log2(3), 2);
        assert_eq!(ceil_log2(4), 2);
        assert_eq!(ceil_log2(5), 3);
        assert_eq!(ceil_log2(67), 7);
        assert_eq!(ceil_log2(35_723), 16);
    }
}
