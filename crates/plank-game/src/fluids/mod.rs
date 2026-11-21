//! Fluids (M9 design D18–D23, FL): the flow engine, liquid blocks, bubble columns and sponges.
//!
//! * [`state`]: the fluid state derived from a block state (never stored), heights,
//!   `canBeReplacedWith` and the way back to a block (`createLegacyBlock`);
//! * [`wall`], [`hold`]: the wall test between two cells (exact on collision box lists) and
//!   which blocks hold which fluid (`#washed_away_by_fluids` and the container table,
//!   `placeLiquid`);
//! * [`flow`], [`lava`]: `FlowingFluid` (the tick, `getNewLiquid`, spread, the slope search,
//!   `spreadTo`) and lava's extras (fast lava, the dead ×4 delay, stone, the fizz);
//! * [`block`], [`bubble`], [`sponge`]: the liquid, bubble column and sponge blocks.
//!
//! Fluid tick types are `minecraft:fluid` registry ids ([`WATER`], [`FLOWING_WATER`], ...).
//! The engine is package FE's; [`block`], [`bubble`] and [`sponge`] are package FB's.

pub mod block;
pub mod bubble;
pub mod flow;
pub mod hold;
pub mod lava;
pub mod sponge;
pub mod state;
pub mod wall;

use plank_types::BlockPos;

use crate::world::BlockWorld;

/// `minecraft:empty` (`minecraft:fluid` id 0).
pub const EMPTY: u32 = 0;
/// `minecraft:flowing_water` (`minecraft:fluid` id 1).
pub const FLOWING_WATER: u32 = 1;
/// `minecraft:water` (`minecraft:fluid` id 2).
pub const WATER: u32 = 2;
/// `minecraft:flowing_lava` (`minecraft:fluid` id 3).
pub const FLOWING_LAVA: u32 = 3;
/// `minecraft:lava` (`minecraft:fluid` id 4).
pub const LAVA: u32 = 4;

/// The fluid tick of `fluid` at `pos` (in block state `state`), dispatched by the runner when
/// the position's fluid type is exactly `fluid` ([`BlockBehaviour::fluid_tick`]): water and
/// lava, sources and flowing, waterlogged blocks and submerged plants included, run
/// `FlowingFluid.tick` ([`flow::tick`]).
///
/// [`BlockBehaviour::fluid_tick`]: crate::blocks::BlockBehaviour::fluid_tick
pub fn tick(world: &mut dyn BlockWorld, pos: BlockPos, state: u16, fluid: u32) {
    flow::tick(world, pos, state, fluid);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fluid_ids_match_the_registry() {
        let registry = plank_data::registry::static_registry("minecraft:fluid").unwrap();
        for (id, name) in [
            (EMPTY, "minecraft:empty"),
            (FLOWING_WATER, "minecraft:flowing_water"),
            (WATER, "minecraft:water"),
            (FLOWING_LAVA, "minecraft:flowing_lava"),
            (LAVA, "minecraft:lava"),
        ] {
            assert_eq!(registry.id_of(name), Some(id), "{name}");
        }
    }
}
