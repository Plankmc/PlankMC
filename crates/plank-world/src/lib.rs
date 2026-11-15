//! # plank-world
//!
//! **Layer:** domain (pure: no I/O, no async, no wall clock, no `unsafe`).
//!
//! In-memory world storage with the same shape vanilla uses, so behaviour (and the network
//! form) can match exactly:
//!
//! * [`BitStorage`]: fixed-width values packed into `u64`s without spanning (`SimpleBitStorage`).
//! * [`PalettedContainer`]: block states (4096 per section) or biomes (64 per section) with
//!   vanilla's palette strategies.
//! * [`Section`] / [`Chunk`]: a column of sections with block counts, heightmaps and light,
//!   and whether it has unsaved changes.
//! * [`ProtoCarry`]: what a stored, unfinished (proto) chunk passes on to its replacement.
//! * [`LightLayer`]: 2048-byte nibble arrays (`DataLayer`).
//!
//! The wire encoding of these structures lives in the application layer, which reads them
//! through the accessors here.

#![forbid(unsafe_code)]

mod bit_storage;
mod chunk;
mod light;
mod palette;

pub use bit_storage::BitStorage;
pub use chunk::{Chunk, HeightmapKind, ProtoCarry, Section};
pub use light::LightLayer;
pub use palette::{ContainerKind, Palette, PalettedContainer};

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
