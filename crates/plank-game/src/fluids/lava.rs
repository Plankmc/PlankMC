//! Lava's extras (M9 design D18, D22, FL §1.2, §1.5, §1.11): the fizz (level event 1501), the
//! nether-only fast-lava parameters, the dead ×4 re-tick delay, stone from lava flowing down
//! into water, and lava's random tick.
//!
//! **Fast lava** (D22): where the dimension has `gameplay/fast_lava` (only the nether; Plank
//! loads the overworld only, so this is tested in process), lava ticks every 10 game ticks
//! instead of 30, drops off 1 per block instead of 2 and searches slopes 4 deep instead of 2.
//!
//! **The dead ×4** (`LavaFluid.getSpreadDelay`, SP1): when a flowing lava cell rises (both the
//! old and new state flowing, neither falling, the new one higher), one `nextInt(4)` of the
//! level random decides whether its next tick comes after 4 × the delay. The draw is real (it
//! advances the level random), but the delay never applies: the write's `onPlace` schedules
//! the normal delay first and the ×4 schedule is dropped as a duplicate. It survives only as a
//! stale tick when that `onPlace` converted the lava (water next to it), which then keeps the
//! drawn delay (30 or 120, D23).

use plank_types::BlockPos;

use super::flow::Params;
use super::state::{FluidState, fluid_state, is_liquid_block};
use crate::loot::random::RandomSource;
use crate::world::events::WorldEvent;
use crate::world::flags::UpdateFlags;
use crate::world::random::SimpleRandom;
use crate::world::{BlockWorld, Environment};

/// `LavaFluid.getTickDelay` (overworld and end).
pub const LAVA_TICK_DELAY: i32 = 30;
/// `LavaFluid.getTickDelay` with `gameplay/fast_lava`.
pub const FAST_LAVA_TICK_DELAY: i32 = 10;
/// `LavaFluid.getDropOff`.
pub const LAVA_DROP_OFF: i32 = 2;
/// `LavaFluid.getDropOff` with `gameplay/fast_lava`.
pub const FAST_LAVA_DROP_OFF: i32 = 1;
/// `LavaFluid.getSlopeFindDistance`.
pub const LAVA_SLOPE_DISTANCE: i32 = 2;
/// `LavaFluid.getSlopeFindDistance` with `gameplay/fast_lava`.
pub const FAST_LAVA_SLOPE_DISTANCE: i32 = 4;
/// `LevelEvent.LAVA_FIZZ`: the extinguish sound and smoke.
pub const FIZZ_EVENT: i32 = 1501;

/// Lava's constants in a dimension with `environment` (D22).
pub fn params(environment: Environment) -> Params {
    if environment.fast_lava {
        Params {
            tick_delay: FAST_LAVA_TICK_DELAY,
            drop_off: FAST_LAVA_DROP_OFF,
            slope_distance: FAST_LAVA_SLOPE_DISTANCE,
        }
    } else {
        Params {
            tick_delay: LAVA_TICK_DELAY,
            drop_off: LAVA_DROP_OFF,
            slope_distance: LAVA_SLOPE_DISTANCE,
        }
    }
}

/// `LavaFluid.getSpreadDelay(level, pos, old, new)`: `delay`, or 4 × `delay` when both states
/// hold lava, neither falls, the new one is higher and the level random's `nextInt(4)` is not
/// 0. The random is drawn only when the first conditions hold.
pub fn spread_delay(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    old: FluidState,
    new: FluidState,
    delay: i32,
) -> i32 {
    if !old.is_empty()
        && !new.is_empty()
        && !old.falling
        && !new.falling
        && new.height(world.as_dyn(), pos) > old.height(world.as_dyn(), pos)
        && world.context().random.next_int_bounded(4) != 0
    {
        delay * 4
    } else {
        delay
    }
}

/// The lava override of `spreadTo` for a flow travelling down: when the target `pos` (in
/// `state`) holds water, a water or lava block there becomes stone (flags 3), level event 1501
/// follows in every case, and nothing else happens (returns `true`). `false` when there is no
/// water at `pos`.
pub fn flow_down_into_water(world: &mut dyn BlockWorld, pos: BlockPos, state: u16) -> bool {
    if !fluid_state(world.state(pos)).is_water() {
        return false;
    }
    if is_liquid_block(state) {
        let stone = plank_data::blocks::default_state("minecraft:stone").unwrap_or(1);
        world.set_block_default(pos, stone, UpdateFlags::ALL);
    }
    fizz(world, pos);
    true
}

/// The random tick of a liquid block (`LavaFluid.randomTick`; water does nothing): lava sets
/// fire in M9b, so this does nothing in M9.
pub fn random_tick(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    random: &mut SimpleRandom,
) {
    let _ = (world, state, pos, random);
}

/// `LavaFluid.fizz`: level event 1501 at `pos` (data 0) for the players within 64 blocks.
pub fn fizz(world: &mut dyn BlockWorld, pos: BlockPos) {
    world.context().events.push(WorldEvent::LevelEvent {
        event: FIZZ_EVENT,
        pos,
        data: 0,
        global: false,
        except: None,
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::memory::MemoryWorld;
    use plank_data::blocks::{block, default_state};

    #[test]
    fn params_by_environment() {
        let normal = params(Environment::default());
        assert_eq!(
            (normal.tick_delay, normal.drop_off, normal.slope_distance),
            (30, 2, 2)
        );
        let nether = params(Environment {
            fast_lava: true,
            water_evaporates: true,
            ..Environment::default()
        });
        assert_eq!(
            (nether.tick_delay, nether.drop_off, nether.slope_distance),
            (10, 1, 4)
        );
    }

    #[test]
    fn stone_only_from_liquid_blocks_and_always_a_fizz() {
        let mut world = MemoryWorld::new();
        let pos = BlockPos::new(0, 64, 0);
        let stone = default_state("minecraft:stone").unwrap();
        let fizzes = |world: &mut MemoryWorld| {
            world
                .context()
                .events
                .drain()
                .filter(|e| matches!(e, WorldEvent::LevelEvent { event: 1501, pos: p, .. } if *p == pos))
                .count()
        };
        // Flowing water: stone.
        let flowing = block("minecraft:water")
            .unwrap()
            .state_with(&[("level", "5")])
            .unwrap();
        world.put(pos, flowing);
        assert!(flow_down_into_water(&mut world, pos, flowing));
        assert_eq!(world.state(pos), stone);
        assert_eq!(fizzes(&mut world), 1);
        // A water source in another block (kelp): no stone, still the fizz.
        let kelp = default_state("minecraft:kelp").unwrap();
        world.put(pos, kelp);
        assert!(flow_down_into_water(&mut world, pos, kelp));
        assert_eq!(world.state(pos), kelp);
        assert_eq!(fizzes(&mut world), 1);
        // No water: nothing.
        world.put(pos, 0);
        assert!(!flow_down_into_water(&mut world, pos, 0));
        assert_eq!(fizzes(&mut world), 0);
    }
}
