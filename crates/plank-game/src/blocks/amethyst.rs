//! Budding amethyst (design D33; package CA; `BuddingAmethystBlock.randomTick`).
//!
//! A random tick passes one time in five (`nextInt(5) == 0` of the random-tick random), then
//! picks one of the six directions (`nextInt(6)`, vanilla's `Direction` order) and looks at the
//! block there:
//!
//! * air, or a water block whose fluid is full (a source, or falling water), becomes a small
//!   bud;
//! * a small bud, medium bud or large bud facing that direction grows to the next size (a
//!   cluster is the last);
//! * anything else is left alone.
//!
//! The new bud faces the direction, is waterlogged when the replaced block's fluid is a water
//! source (a waterlogged bud stays waterlogged; falling water is not a source, so a bud grown
//! into it is dry) and is written with `setBlockAndUpdate` (flags 3). Paper's spread and grow
//! events are not modelled (D2).

use plank_types::BlockPos;

use crate::blocks::families::state::{
    default_of, get_dir, is_air, is_water_source, name, with_bool, with_dir,
};
use crate::world::flags::UpdateFlags;
use crate::world::random::SimpleRandom;
use crate::world::{BlockWorld, Direction, relative};

/// One random tick in this many tries to grow (`nextInt(5) == 0`).
pub const GROWTH_ODDS: i32 = 5;

/// The bud sizes in growth order.
const STAGES: [&str; 4] = [
    "minecraft:small_amethyst_bud",
    "minecraft:medium_amethyst_bud",
    "minecraft:large_amethyst_bud",
    "minecraft:amethyst_cluster",
];

/// The random tick of budding amethyst (see the module documentation).
pub fn random_tick(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    random: &mut SimpleRandom,
) {
    let _ = state;
    if random.next_int_bounded(GROWTH_ODDS) != 0 {
        return;
    }
    let index = usize::try_from(random.next_int_bounded(6)).unwrap_or(0);
    let direction = Direction::ALL[index];
    let grow_pos = relative(pos, direction);
    let relative_state = world.state(grow_pos);
    let Some(next) = next_stage(relative_state, direction) else {
        return;
    };
    let Some(default) = default_of(next) else {
        return;
    };
    let grown = with_bool(
        with_dir(default, "facing", direction),
        "waterlogged",
        is_water_source(relative_state),
    );
    world.set_block_default(grow_pos, grown, UpdateFlags::ALL);
}

/// The block that grows into `state` from a budding amethyst on its `direction` side, if any.
fn next_stage(state: u16, direction: Direction) -> Option<&'static str> {
    if can_cluster_grow_at(state) {
        return Some(STAGES[0]);
    }
    let stage = STAGES[..3].iter().position(|bud| *bud == name(state))?;
    (get_dir(state, "facing") == Some(direction)).then(|| STAGES[stage + 1])
}

/// `BuddingAmethystBlock.canClusterGrowAtState`: air, or the water block with a full fluid
/// (amount 8: a source or falling water).
pub fn can_cluster_grow_at(state: u16) -> bool {
    is_air(state)
        || (name(state) == "minecraft:water"
            && plank_data::physics::state(state).is_some_and(|p| p.fluid_amount == 8))
}

#[cfg(test)]
mod tests {
    use plank_data::blocks::default_state;

    use super::*;
    use crate::blocks::families::state::{get_bool, with};
    use crate::world::memory::MemoryWorld;

    fn s(name: &str) -> u16 {
        default_state(&format!("minecraft:{name}")).unwrap()
    }

    const C: BlockPos = BlockPos::new(8, 64, 8);

    /// A random-tick random whose first draws pass the 1/5 roll and pick `direction`.
    fn script(direction: Direction) -> SimpleRandom {
        (0..1_000_000)
            .map(SimpleRandom::new)
            .find(|random| {
                let mut copy = random.clone();
                copy.next_int_bounded(GROWTH_ODDS) == 0
                    && Direction::ALL[usize::try_from(copy.next_int_bounded(6)).unwrap()]
                        == direction
            })
            .unwrap()
    }

    fn bud(stage: &str, facing: &str, waterlogged: bool) -> u16 {
        with_bool(with(s(stage), "facing", facing), "waterlogged", waterlogged)
    }

    /// Runs one random tick of a budding amethyst at `C` with `target` on its `direction`
    /// side; returns the block there afterwards.
    fn grow(direction: Direction, target: u16) -> (MemoryWorld, u16) {
        let mut world = MemoryWorld::new();
        world.put(C, s("budding_amethyst"));
        let at = relative(C, direction);
        world.put(at, target);
        random_tick(&mut world, s("budding_amethyst"), C, &mut script(direction));
        let after = world.state(at);
        (world, after)
    }

    #[test]
    fn amethyst_stages_waterlogged() {
        // Air and water sources start a small bud facing away; only the source waterlogs it.
        let (world, after) = grow(Direction::Up, s("air"));
        assert_eq!(after, bud("small_amethyst_bud", "up", false));
        assert_eq!(world.changed(), &[relative(C, Direction::Up)], "flags 3");
        let (_, after) = grow(Direction::Down, s("cave_air"));
        assert_eq!(after, bud("small_amethyst_bud", "down", false));
        let (_, after) = grow(Direction::North, s("water"));
        assert_eq!(after, bud("small_amethyst_bud", "north", true));
        // Falling water is full but not a source: a dry bud. Flowing water is not full.
        let (_, after) = grow(Direction::East, with(s("water"), "level", "8"));
        assert_eq!(after, bud("small_amethyst_bud", "east", false));
        let (_, after) = grow(Direction::East, with(s("water"), "level", "2"));
        assert_eq!(after, with(s("water"), "level", "2"));

        // Each bud facing the right way grows a size and keeps its water.
        for (from, to) in [
            ("small_amethyst_bud", "medium_amethyst_bud"),
            ("medium_amethyst_bud", "large_amethyst_bud"),
            ("large_amethyst_bud", "amethyst_cluster"),
        ] {
            for waterlogged in [false, true] {
                let (_, after) = grow(Direction::South, bud(from, "south", waterlogged));
                assert_eq!(after, bud(to, "south", waterlogged), "{from} {waterlogged}");
            }
            // Facing another way: nothing.
            let other = bud(from, "west", false);
            let (world, after) = grow(Direction::South, other);
            assert_eq!(after, other);
            assert!(world.changed().is_empty());
        }
        // Clusters and other blocks stay.
        for other in [
            bud("amethyst_cluster", "west", false),
            s("stone"),
            s("lava"),
        ] {
            let (_, after) = grow(Direction::West, other);
            assert_eq!(after, other);
        }

        // A failed 1/5 roll draws one int and nothing else.
        let mut random = (0..1_000)
            .map(SimpleRandom::new)
            .find(|r| r.clone().next_int_bounded(GROWTH_ODDS) != 0)
            .unwrap();
        let mut expected = random.clone();
        expected.next_int_bounded(GROWTH_ODDS);
        let mut world = MemoryWorld::new();
        world.put(C, s("budding_amethyst"));
        random_tick(&mut world, s("budding_amethyst"), C, &mut random);
        assert_eq!(random, expected);
        assert!(world.changed().is_empty());
        assert!(!get_bool(world.state(C), "waterlogged"));
    }

    /// The random tick reaches the block through the behaviour's dispatch.
    #[test]
    fn amethyst_through_dispatch() {
        let mut world = MemoryWorld::new();
        world.put(C, s("budding_amethyst"));
        let state = world.state(C);
        world
            .behaviour()
            .random_tick(&mut world, state, C, &mut script(Direction::Up));
        assert_eq!(
            world.state(relative(C, Direction::Up)),
            bud("small_amethyst_bud", "up", false)
        );
    }
}
