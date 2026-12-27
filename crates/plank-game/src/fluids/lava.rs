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
use crate::fire;
use crate::loot::random::RandomSource;
use crate::world::events::WorldEvent;
use crate::world::flags::UpdateFlags;
use crate::world::random::SimpleRandom;
use crate::world::{BlockWorld, Direction, Environment, can_spread_fire_around, relative};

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
    previous: FluidState,
    incoming: FluidState,
    base_delay: i32,
) -> i32 {
    // Guard order is pinned: a missing or falling flow on either side keeps the plain
    // delay, then the heights are read, and only a rising flow draws from the random.
    if previous.is_empty() || incoming.is_empty() || previous.falling || incoming.falling {
        return base_delay;
    }
    if incoming.height(world.as_dyn(), pos) <= previous.height(world.as_dyn(), pos) {
        return base_delay;
    }
    if world.context().random.next_int_bounded(4) == 0 {
        base_delay
    } else {
        base_delay * 4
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
/// fire (M9b design D21, FL §1.14) with the random tick's random; see [`ignite`].
pub fn random_tick(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    random: &mut SimpleRandom,
) {
    if fluid_state(state).is_lava() {
        ignite(world, pos, random);
    }
}

/// Lava's fire starting at `pos` (`LavaFluid.randomTick`'s body), only where
/// [`can_spread_fire_around`] allows it:
///
/// 1. `passes = nextInt(3)`;
/// 2. passes > 0: `passes` times, the test position moves by (`nextInt(3) − 1`, +1,
///    `nextInt(3) − 1`), x drawn first, from where it was; outside the level or in an unloaded
///    chunk → stop; air with a neighbour that lava ignites → the fire placement state there
///    (flags 3) and stop; a non-air block of `#blocks_lava_fire_spread` → stop;
/// 3. passes = 0: three times, a test position at (`nextInt(3) − 1`, 0, `nextInt(3) − 1`)
///    from the lava; outside the level or unloaded → stop; when the block above it is air and
///    lava ignites the test block, fire goes above it with the placement state judged **for
///    the test position** (vanilla's quirk, kept: soul fire and the side flags one block too
///    low), flags 3.
///
/// A block in an unloaded chunk inside the build height is not ignited by lava.
pub fn ignite(world: &mut dyn BlockWorld, pos: BlockPos, random: &mut dyn RandomSource) {
    if !can_spread_fire_around(world.as_dyn(), pos) {
        return;
    }
    let reachable =
        |world: &dyn BlockWorld, at: BlockPos| world.in_valid_bounds(at) && world.is_loaded(at);
    let climbing_passes = random.next_int_bounded(3);
    if climbing_passes > 0 {
        // The probe climbs from where the last attempt left it. Draw order is pinned: the
        // x offset comes before the z offset in every attempt.
        let mut climbing = pos;
        for _ in 0..climbing_passes {
            let x_step = random.next_int_bounded(3) - 1;
            let z_step = random.next_int_bounded(3) - 1;
            climbing = BlockPos::new(climbing.x + x_step, climbing.y + 1, climbing.z + z_step);
            if !reachable(world.as_dyn(), climbing) {
                return;
            }
            let seen = world.state(climbing);
            if plank_data::blocks::is_air(seen)
                && has_flammable_neighbours(world.as_dyn(), climbing)
            {
                let fire = fire::place::get_state(world.as_dyn(), climbing);
                world.set_block_default(climbing, fire, UpdateFlags::ALL);
                return;
            }
            if !plank_data::blocks::is_air(seen) && fire::blocks_lava_fire_spread(seen) {
                return;
            }
        }
    } else {
        // The flat probes restart from the lava itself each time, x drawn before z.
        for _ in 0..3 {
            let x_step = random.next_int_bounded(3) - 1;
            let z_step = random.next_int_bounded(3) - 1;
            let probe = BlockPos::new(pos.x + x_step, pos.y, pos.z + z_step);
            if !reachable(world.as_dyn(), probe) {
                return;
            }
            let above_probe = relative(probe, Direction::Up);
            if !plank_data::blocks::is_air(world.state(above_probe)) {
                continue;
            }
            if !is_flammable(world.as_dyn(), probe) {
                continue;
            }
            let fire = fire::place::get_state(world.as_dyn(), probe);
            world.set_block_default(above_probe, fire, UpdateFlags::ALL);
        }
    }
}

/// `LavaFluid.hasFlammableNeighbours`: lava ignites one of the six neighbours.
fn has_flammable_neighbours(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    Direction::ALL
        .iter()
        .any(|&direction| is_flammable(world, relative(pos, direction)))
}

/// `LavaFluid.isFlammable`: not in an unloaded chunk inside the build height, and the block is
/// `ignitedByLava`.
fn is_flammable(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    let inside = (0..world.height()).contains(&(pos.y - world.min_y()));
    if inside && !world.is_loaded(pos) {
        return false;
    }
    fire::ignited_by_lava(world.state(pos))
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
    use plank_types::ChunkPos;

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

    /// A random that answers `next_int_bounded` from a script (checking each bound) and
    /// fails on anything else.
    struct Script {
        values: Vec<i32>,
        next: usize,
    }

    impl Script {
        fn new(values: &[i32]) -> Self {
            Self {
                values: values.to_vec(),
                next: 0,
            }
        }

        fn done(&self) -> bool {
            self.next == self.values.len()
        }
    }

    impl RandomSource for Script {
        fn next_long(&mut self) -> i64 {
            unreachable!("nextLong")
        }

        fn next_int(&mut self) -> i32 {
            unreachable!("nextInt()")
        }

        fn next_int_bounded(&mut self, bound: i32) -> i32 {
            let value = *self.values.get(self.next).expect("script exhausted");
            assert!((0..bound).contains(&value), "{value} out of 0..{bound}");
            self.next += 1;
            value
        }

        fn next_float(&mut self) -> f32 {
            unreachable!("nextFloat")
        }

        fn next_double(&mut self) -> f64 {
            unreachable!("nextDouble")
        }
    }

    const L: BlockPos = BlockPos::new(8, 64, 8);

    fn s(name: &str) -> u16 {
        default_state(&format!("minecraft:{name}")).unwrap()
    }

    const fn p(x: i32, y: i32, z: i32) -> BlockPos {
        BlockPos::new(x, y, z)
    }

    /// A world with fire spreading everywhere and a lava source at `L`.
    fn lava_world() -> MemoryWorld {
        let mut world = MemoryWorld::new();
        world.context().rules.fire_spread_radius_around_player = -1;
        world.put(L, s("lava"));
        world
    }

    fn east_fire() -> u16 {
        crate::blocks::families::state::with_bool(fire::fire_default(), "east", true)
    }

    #[test]
    fn lava_ignition_branches() {
        // Rising: the first step (+1, +1, 0) is air beside planks: fire there, and stop.
        let mut world = lava_world();
        world.put(p(10, 65, 8), s("oak_planks"));
        let mut script = Script::new(&[2, 2, 1]);
        ignite(&mut world, L, &mut script);
        assert!(script.done());
        assert_eq!(world.state(p(9, 65, 8)), east_fire());

        // Air with nothing lava ignites beside it goes on, and so does a torch (not in
        // `#blocks_lava_fire_spread`); each step starts where the last one ended.
        let mut world = lava_world();
        world.put(p(8, 66, 9), s("torch"));
        let mut script = Script::new(&[2, 1, 1, 1, 2]);
        ignite(&mut world, L, &mut script);
        assert!(script.done());
        assert_eq!(world.state(p(8, 65, 8)), 0);
        assert_eq!(world.state(p(8, 66, 9)), s("torch"));
        // The second step reaches air below wool: fire there.
        let mut world = lava_world();
        world.put(p(7, 67, 9), s("white_wool"));
        let mut script = Script::new(&[2, 1, 1, 0, 2]);
        ignite(&mut world, L, &mut script);
        assert!(script.done());
        assert_eq!(world.state(p(8, 65, 8)), 0);
        assert!(fire::is_fire(world.state(p(7, 66, 9))));

        // A block of `#blocks_lava_fire_spread` stops the walk: no further draws.
        let mut world = lava_world();
        world.put(p(8, 65, 8), s("stone"));
        world.put(p(8, 67, 8), s("white_wool"));
        let mut script = Script::new(&[2, 1, 1]);
        ignite(&mut world, L, &mut script);
        assert!(script.done());
        assert_eq!(world.state(p(8, 66, 8)), 0);

        // Flat: three probes; fire above a block lava ignites whose top is air, with the
        // state judged for the probed block (its east neighbour burns, so the fire above it
        // gets `east` although nothing burns east of the fire itself).
        let mut world = lava_world();
        world.put(p(9, 64, 8), s("oak_planks"));
        world.put(p(10, 64, 8), s("white_wool"));
        world.put(p(7, 64, 8), s("stone"));
        let mut script = Script::new(&[0, 2, 1, 1, 1, 0, 1]);
        ignite(&mut world, L, &mut script);
        assert!(script.done());
        assert_eq!(world.state(p(9, 65, 8)), east_fire());
        assert_eq!(world.state(p(8, 65, 8)), 0);
        assert_eq!(world.state(p(7, 65, 8)), 0);
        // The soul quirk: planks on soul soil get soul fire above them, which cannot stay.
        let mut world = lava_world();
        world.put(p(9, 63, 8), s("soul_soil"));
        world.put(p(9, 64, 8), s("oak_planks"));
        let mut script = Script::new(&[0, 2, 1, 1, 1, 1, 1]);
        ignite(&mut world, L, &mut script);
        assert!(script.done());
        assert_eq!(world.state(p(9, 65, 8)), 0);
        // The placement is not sent (the block changed under it); the removal is.
        assert_eq!(world.changed(), [p(9, 65, 8)]);
        // Something on top: nothing.
        let mut world = lava_world();
        world.put(p(9, 64, 8), s("oak_planks"));
        world.put(p(9, 65, 8), s("stone"));
        let mut script = Script::new(&[0, 2, 1, 1, 1, 1, 1]);
        ignite(&mut world, L, &mut script);
        assert!(script.done());
        assert_eq!(world.state(p(9, 65, 8)), s("stone"));

        // An unloaded chunk or the top of the world stops at once.
        let mut world = MemoryWorld::new();
        world.context().rules.fire_spread_radius_around_player = -1;
        let edge = p(15, 64, 8);
        world.put(edge, s("lava"));
        world.unload(ChunkPos::new(1, 0));
        let mut script = Script::new(&[0, 2, 1]);
        ignite(&mut world, edge, &mut script);
        assert!(script.done());
        let mut script = Script::new(&[1, 2, 1]);
        ignite(&mut world, edge, &mut script);
        assert!(script.done());
        let top = p(8, 319, 8);
        world.put(top, s("lava"));
        let mut script = Script::new(&[2, 1, 1]);
        ignite(&mut world, top, &mut script);
        assert!(script.done());
        // A block in an unloaded chunk is not ignited by lava.
        assert!(!is_flammable(&world, p(16, 65, 8)));
        assert!(!has_flammable_neighbours(&world, p(15, 65, 8)));

        // Water's random tick does nothing and draws nothing; lava's draws from the random
        // tick's random.
        let mut world = lava_world();
        let water = s("water");
        world.put(L, water);
        let mut random = SimpleRandom::new(5);
        random_tick(&mut world, water, L, &mut random);
        assert_eq!(random, SimpleRandom::new(5));
        let mut world = lava_world();
        let mut random = SimpleRandom::new(5);
        random_tick(&mut world, s("lava"), L, &mut random);
        assert_ne!(random, SimpleRandom::new(5));
    }

    #[test]
    fn lava_ignition_gate() {
        use crate::world::PlayerFacts;
        use plank_types::Vec3;
        let player = |x: f64, spectator: bool| PlayerFacts {
            team: None,
            spectator,
            ..PlayerFacts::standing(1, Vec3::new(x, 64.0, 8.0))
        };
        // Radius 0: nothing is drawn (the empty script would fail on a draw).
        let mut world = lava_world();
        world.context().rules.fire_spread_radius_around_player = 0;
        world.set_players(vec![player(8.0, false)]);
        ignite(&mut world, L, &mut Script::new(&[]));
        // The default 128: nobody near, only a spectator, or a player too far: nothing.
        world.context().rules.fire_spread_radius_around_player = 128;
        world.set_players(Vec::new());
        ignite(&mut world, L, &mut Script::new(&[]));
        world.set_players(vec![player(9.0, true)]);
        ignite(&mut world, L, &mut Script::new(&[]));
        world.set_players(vec![player(8.0 + 128.5, false)]);
        ignite(&mut world, L, &mut Script::new(&[]));
        // A player within 128 of the corner: the draws start.
        world.set_players(vec![player(8.0 + 127.5, false)]);
        let mut script = Script::new(&[1, 1, 1]);
        ignite(&mut world, L, &mut script);
        assert!(script.done());
        // −1: everywhere, with nobody around.
        world.set_players(Vec::new());
        world.context().rules.fire_spread_radius_around_player = -1;
        let mut script = Script::new(&[1, 1, 1]);
        ignite(&mut world, L, &mut script);
        assert!(script.done());
    }

    /// The spread delay's draw is pinned: the level random is not touched unless both flows
    /// are present and level and the new flow is higher; then exactly one bounded draw
    /// decides the plain or quadrupled delay.
    #[test]
    fn spread_delay_draws_only_for_a_rising_flow() {
        use crate::fluids::LAVA;
        use crate::loot::random::LegacyRandom;

        let run = |old: FluidState, new: FluidState, above_lava: bool, seed: i64| {
            let mut world = MemoryWorld::new();
            if above_lava {
                world.put(p(8, 65, 8), s("lava"));
            }
            world.context().random = LegacyRandom::new(seed);
            let result = spread_delay(&mut world, p(8, 64, 8), old, new, 30);
            (result, world.context_ref().random.clone())
        };
        let flowing = |amount: u8, falling: bool| FluidState::flowing(LAVA, amount, falling);
        // Not rising (or not both present and level): plain delay and no draw at all.
        for (old, new, above_lava) in [
            (FluidState::NONE, flowing(8, false), false),
            (flowing(2, false), FluidState::NONE, false),
            (flowing(2, true), flowing(8, false), false),
            (flowing(2, false), flowing(8, true), false),
            (flowing(7, false), flowing(2, false), false),
            (flowing(7, false), flowing(7, false), false),
            // Lava above lifts both heights to full, so amount 8 over amount 2 is not higher.
            (flowing(2, false), flowing(8, false), true),
        ] {
            let (result, random) = run(old, new, above_lava, 42);
            assert_eq!(result, 30, "{old:?} -> {new:?} above={above_lava}");
            assert_eq!(random, LegacyRandom::new(42), "{old:?} -> {new:?}");
        }
        // Rising: exactly one draw, and the delay is quadrupled exactly when it is not zero.
        for wanted_zero in [true, false] {
            let seed = (0..100_000)
                .find(|seed| {
                    LegacyRandom::new(*seed).next_int_bounded(4) == i32::from(!wanted_zero)
                })
                .unwrap();
            let mut expected_random = LegacyRandom::new(seed);
            let drawn = expected_random.next_int_bounded(4);
            assert_eq!(drawn == 0, wanted_zero);
            let (result, random) = run(flowing(2, false), flowing(7, false), false, seed);
            assert_eq!(result, if drawn == 0 { 30 } else { 120 });
            assert_eq!(random, expected_random);
        }
    }
}
