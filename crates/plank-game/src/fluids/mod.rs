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

// The canonical tables are 26.4's, which has one water fluid and one lava fluid: a fluid
// state's level carries what 26.3 kept in separate `flowing_water`/`flowing_lava` entries
// (`FluidState::amount` and `falling`). The `FLOWING_*` names stay as aliases for the code
// that reads "flowing or source" of a kind; they are not separate registry ids.

/// `minecraft:empty` (`minecraft:fluid` id 0).
pub const EMPTY: u32 = 0;
/// `minecraft:water` (`minecraft:fluid` id 1; source or flowing by its state).
pub const WATER: u32 = 1;
/// `minecraft:lava` (`minecraft:fluid` id 2; source or flowing by its state).
pub const LAVA: u32 = 2;
/// The 26.3 client's `minecraft:flowing_water`: 26.4 folded it into [`WATER`].
pub const FLOWING_WATER: u32 = WATER;
/// The 26.3 client's `minecraft:flowing_lava`: 26.4 folded it into [`LAVA`].
pub const FLOWING_LAVA: u32 = LAVA;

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
            (WATER, "minecraft:water"),
            (LAVA, "minecraft:lava"),
        ] {
            assert_eq!(registry.id_of(name), Some(id), "{name}");
        }
        assert_eq!(registry.len(), 3, "26.4 has no flowing fluid entries");
        // 26.3 still has them; the adapter's decision is a water/lava state with a level.
        let old = plank_data::registry::static_registry_for(
            plank_data::GameVersion::V26_3,
            "minecraft:fluid",
        )
        .unwrap();
        let table = plank_data::translation::registry("minecraft:fluid").unwrap();
        assert_eq!(old.len(), 5);
        for name in ["minecraft:flowing_water", "minecraft:flowing_lava"] {
            assert!(old.id_of(name).is_some(), "{name}");
            assert!(table.only_26_3.contains(&name), "{name}");
            assert!(
                plank_data::translation::LEGACY
                    .iter()
                    .any(|entry| entry.registry == "minecraft:fluid" && entry.entry == name),
                "{name} has no adapter decision"
            );
        }
    }
}
