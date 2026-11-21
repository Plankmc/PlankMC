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
//! The engine (package FE) is complete; [`block`], [`bubble`] and [`sponge`] are package FB's.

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

/// A stand-in for package FB's liquid-block hooks in this package's tick-by-tick tests (until
/// W3 fills [`block`]): the server behaviour, except that water and lava blocks schedule their
/// own fluid tick on `onPlace` and `neighborChanged`, and on shape updates when they or the
/// neighbour hold a source (`LiquidBlock`, FL §1.12, without the lava–water conversions and
/// bubble columns, which these tests never set up).
#[cfg(test)]
pub(crate) mod test_hooks {
    use plank_types::BlockPos;
    use plank_world::BlockEntity;

    use super::state::fluid_state;
    use crate::blocks::families::FamiliesBehaviour;
    use crate::blocks::reactor::{Reactor, reactor};
    use crate::blocks::{BlockBehaviour, ShapeUpdate};
    use crate::interaction::place_context::Placer;
    use crate::world::flags::UpdateFlags;
    use crate::world::memory::MemoryWorld;
    use crate::world::precipitation::Precipitation;
    use crate::world::random::SimpleRandom;
    use crate::world::ticks::{self, TickKind, TickPriority};
    use crate::world::{BlockWorld, Direction};

    /// The behaviour; `on_place: false` leaves `onPlace` without a schedule (what a lava cell
    /// that `onPlace` converts gets).
    #[derive(Debug)]
    pub(crate) struct LiquidHooks {
        on_place: bool,
    }

    static WITH_ON_PLACE: LiquidHooks = LiquidHooks { on_place: true };
    static WITHOUT_ON_PLACE: LiquidHooks = LiquidHooks { on_place: false };

    /// A memory world with the stand-in hooks.
    pub(crate) fn world() -> MemoryWorld {
        MemoryWorld::with_behaviour(&WITH_ON_PLACE)
    }

    /// A memory world whose liquids schedule nothing on `onPlace`.
    pub(crate) fn world_without_on_place() -> MemoryWorld {
        MemoryWorld::with_behaviour(&WITHOUT_ON_PLACE)
    }

    fn schedule_own(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
        let fluid = fluid_state(state).fluid;
        let delay = super::flow::tick_delay(world.as_dyn(), fluid);
        ticks::schedule_tick(
            world,
            TickKind::Fluid,
            pos,
            fluid,
            delay,
            TickPriority::Normal,
        );
    }

    impl BlockBehaviour for LiquidHooks {
        fn update_shape(&self, world: &mut dyn BlockWorld, update: &ShapeUpdate) -> u16 {
            if reactor(update.state) != Reactor::Liquid {
                return FamiliesBehaviour.update_shape(world, update);
            }
            if fluid_state(update.state).is_source()
                || fluid_state(update.neighbor_state).is_source()
            {
                schedule_own(world, update.state, update.pos);
            }
            update.state
        }

        fn neighbor_changed(
            &self,
            world: &mut dyn BlockWorld,
            state: u16,
            pos: BlockPos,
            source_block: u32,
            moved_by_piston: bool,
        ) {
            if reactor(state) == Reactor::Liquid {
                schedule_own(world, state, pos);
            } else {
                FamiliesBehaviour.neighbor_changed(
                    world,
                    state,
                    pos,
                    source_block,
                    moved_by_piston,
                );
            }
        }

        fn on_place(
            &self,
            world: &mut dyn BlockWorld,
            state: u16,
            pos: BlockPos,
            old_state: u16,
            moved_by_piston: bool,
        ) {
            if reactor(state) == Reactor::Liquid {
                if self.on_place {
                    schedule_own(world, state, pos);
                }
            } else {
                FamiliesBehaviour.on_place(world, state, pos, old_state, moved_by_piston);
            }
        }

        fn affect_neighbors_after_removal(
            &self,
            world: &mut dyn BlockWorld,
            old_state: u16,
            pos: BlockPos,
            moved_by_piston: bool,
        ) {
            FamiliesBehaviour.affect_neighbors_after_removal(
                world,
                old_state,
                pos,
                moved_by_piston,
            );
        }

        fn pre_remove_side_effects(
            &self,
            world: &mut dyn BlockWorld,
            pos: BlockPos,
            old_state: u16,
            block_entity: &BlockEntity,
        ) {
            FamiliesBehaviour.pre_remove_side_effects(world, pos, old_state, block_entity);
        }

        fn update_indirect_neighbour_shapes(
            &self,
            world: &mut dyn BlockWorld,
            state: u16,
            pos: BlockPos,
            flags: UpdateFlags,
            limit: i32,
        ) {
            FamiliesBehaviour.update_indirect_neighbour_shapes(world, state, pos, flags, limit);
        }

        fn tick(&self, world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
            FamiliesBehaviour.tick(world, state, pos);
        }

        fn random_tick(
            &self,
            world: &mut dyn BlockWorld,
            state: u16,
            pos: BlockPos,
            random: &mut SimpleRandom,
        ) {
            FamiliesBehaviour.random_tick(world, state, pos, random);
        }

        fn fluid_tick(&self, world: &mut dyn BlockWorld, pos: BlockPos, state: u16, fluid: u32) {
            FamiliesBehaviour.fluid_tick(world, pos, state, fluid);
        }

        fn trigger_event(
            &self,
            world: &mut dyn BlockWorld,
            state: u16,
            pos: BlockPos,
            b0: i32,
            b1: i32,
        ) -> bool {
            FamiliesBehaviour.trigger_event(world, state, pos, b0, b1)
        }

        fn handle_precipitation(
            &self,
            world: &mut dyn BlockWorld,
            state: u16,
            pos: BlockPos,
            kind: Precipitation,
        ) {
            FamiliesBehaviour.handle_precipitation(world, state, pos, kind);
        }

        fn set_placed_by(
            &self,
            world: &mut dyn BlockWorld,
            state: u16,
            pos: BlockPos,
            placer: Option<&Placer>,
        ) {
            FamiliesBehaviour.set_placed_by(world, state, pos, placer);
        }

        fn attack(&self, world: &mut dyn BlockWorld, state: u16, pos: BlockPos, player: i32) {
            FamiliesBehaviour.attack(world, state, pos, player);
        }

        fn is_signal_source(&self, state: u16) -> bool {
            FamiliesBehaviour.is_signal_source(state)
        }

        fn signal(
            &self,
            world: &dyn BlockWorld,
            state: u16,
            pos: BlockPos,
            direction: Direction,
        ) -> i32 {
            FamiliesBehaviour.signal(world, state, pos, direction)
        }

        fn direct_signal(
            &self,
            world: &dyn BlockWorld,
            state: u16,
            pos: BlockPos,
            direction: Direction,
        ) -> i32 {
            FamiliesBehaviour.direct_signal(world, state, pos, direction)
        }

        fn has_analog_output(&self, state: u16) -> bool {
            FamiliesBehaviour.has_analog_output(state)
        }

        fn analog_output(&self, world: &mut dyn BlockWorld, state: u16, pos: BlockPos) -> i32 {
            FamiliesBehaviour.analog_output(world, state, pos)
        }

        fn is_conductor(&self, world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
            FamiliesBehaviour.is_conductor(world, state, pos)
        }

        fn wire_connects(&self, state: u16, direction: Option<Direction>) -> bool {
            FamiliesBehaviour.wire_connects(state, direction)
        }
    }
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
