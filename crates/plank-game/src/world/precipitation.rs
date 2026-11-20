//! The precipitation hook (M9 design D11; filled by M9b): a hit of the precipitation trigger
//! picks a column and calls [`tick_column`], which freezes water, piles snow and fills
//! cauldrons in M9b through
//! [`BlockBehaviour::handle_precipitation`](crate::blocks::BlockBehaviour::handle_precipitation).

use super::BlockWorld;

/// The precipitation at a position (`Biome.Precipitation`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Precipitation {
    /// No precipitation.
    #[default]
    None,
    /// Rain.
    Rain,
    /// Snow.
    Snow,
}

/// `ServerLevel.tickPrecipitation` for the column at block `x`, `z`. Returns at once in M9.
pub fn tick_column(world: &mut dyn BlockWorld, x: i32, z: i32) {
    let _ = (world, x, z);
}
