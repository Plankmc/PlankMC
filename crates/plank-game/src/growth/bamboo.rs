//! Bamboo growth (design D12; package PL, GR §1.4).
//!
//! Both bamboo and its sapling grow on a random tick that passes Spigot's roll
//! (`next_float() < 1/3`, `growth.bamboo-modifier` 100), with air above and raw light above of
//! 9 or more (no sky darkening).
//!
//! * The **sapling** places bamboo with small leaves above (`setBlockAndUpdate`); the
//!   sapling turns into bamboo through its own shape update ([`crate::blocks::families`]).
//! * A **stalk** grows only at `stage` 0 (the probe's random-tick flag already skips stage 1)
//!   and while the stalks below it (counted up to Paper's `max-growth-height.bamboo.max`, 16)
//!   plus itself stay below 16. The new top gets small leaves on a leafless or non-bamboo
//!   block, large leaves on a leafy stalk, in which case, with bamboo two below, the stalk
//!   below takes small leaves and the one two below loses its leaves; its `age` is 1 when the
//!   growing stalk is thick or bamboo stands two below; its `stage` is 1 at height 15
//!   (Paper's maximum minus one), or from height 11 (`bamboo.min`) when a
//!   `next_float() < 0.25` passes (drawn only from that height). Paper writes the new top
//!   first and only then the two leaf changes below (vanilla does the leaves first), each
//!   with `UPDATE_ALL`.

use plank_types::BlockPos;

use crate::blocks::families::state::{get, get_int, is_air, name, with, with_int};
use crate::loot::random::RandomSource;
use crate::world::flags::UpdateFlags;
use crate::world::light::raw_brightness;
use crate::world::random::SimpleRandom;
use crate::world::{BlockWorld, Direction, relative};

/// Spigot's `growth.bamboo-modifier` (default 100).
const BAMBOO_MODIFIER: f32 = 100.0;
/// The growth roll: `next_float() < modifier / (100 · 3)`.
const GROWTH_CHANCE: f32 = BAMBOO_MODIFIER / (100.0 * 3.0);
/// Paper's `max-growth-height.bamboo.max` (default 16).
pub const MAX_BAMBOO_HEIGHT: i32 = 16;
/// Paper's `max-growth-height.bamboo.min` (default 11): from this height a new top may end
/// the stalk.
pub const MIN_BAMBOO_HEIGHT: i32 = 11;
/// The chance of a new top at `MIN_BAMBOO_HEIGHT` or more being the last (`stage` 1).
const LAST_STAGE_CHANCE: f32 = 0.25;
/// The raw light above (no darkening) bamboo needs to grow.
const MIN_LIGHT: i32 = 9;

const BAMBOO: &str = "minecraft:bamboo";
const BAMBOO_SAPLING: &str = "minecraft:bamboo_sapling";

/// The random tick of bamboo and the bamboo sapling; see the module documentation.
pub fn random_tick(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    random: &mut SimpleRandom,
) {
    match name(state) {
        BAMBOO if get_int(state, "stage") == Some(0) => {
            if can_grow(world, pos, random) {
                let height = height_below(world, pos) + 1;
                if height < MAX_BAMBOO_HEIGHT {
                    grow(world, state, pos, random, height);
                }
            }
        }
        BAMBOO_SAPLING => {
            if can_grow(world, pos, random)
                && let Some(bamboo) = plank_data::default_state!(BAMBOO)
            {
                let above = relative(pos, Direction::Up);
                world.set_block_default(above, with(bamboo, "leaves", "small"), UpdateFlags::ALL);
            }
        }
        _ => {}
    }
}

/// The roll (drawn first), air above and the raw light above.
fn can_grow(world: &dyn BlockWorld, pos: BlockPos, random: &mut SimpleRandom) -> bool {
    let above = relative(pos, Direction::Up);
    random.next_float() < GROWTH_CHANCE
        && is_air(world.state(above))
        && raw_brightness(world, above, 0) >= MIN_LIGHT
}

fn is_bamboo(state: u16) -> bool {
    name(state) == BAMBOO
}

/// `getHeightBelowUpToMax`: bamboo blocks right below `pos`, at most Paper's maximum.
fn height_below(world: &dyn BlockWorld, pos: BlockPos) -> i32 {
    let mut height = 0;
    while height < MAX_BAMBOO_HEIGHT
        && is_bamboo(world.state(BlockPos::new(pos.x, pos.y - height - 1, pos.z)))
    {
        height += 1;
    }
    height
}

/// `growBamboo` in Paper's order: the new top above `pos`, then the leaves below.
fn grow(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    random: &mut dyn RandomSource,
    height: i32,
) {
    let below_pos = relative(pos, Direction::Down);
    let below = world.state(below_pos);
    let two_below_pos = relative(below_pos, Direction::Down);
    let two_below = world.state(two_below_pos);
    let mut leaves = "none";
    let mut releaf_below = false;
    if height >= 1 {
        if !is_bamboo(below) || get(below, "leaves") == Some("none") {
            leaves = "small";
        } else {
            leaves = "large";
            releaf_below = is_bamboo(two_below);
        }
    }
    let thick = get_int(state, "age") == Some(1) || is_bamboo(two_below);
    let last = height == MAX_BAMBOO_HEIGHT - 1
        || (height >= MIN_BAMBOO_HEIGHT && random.next_float() < LAST_STAGE_CHANCE);
    let Some(bamboo) = plank_data::default_state!(BAMBOO) else {
        return;
    };
    let top = with_int(bamboo, "age", i32::from(thick));
    let top = with(top, "leaves", leaves);
    let top = with_int(top, "stage", i32::from(last));
    world.set_block_default(relative(pos, Direction::Up), top, UpdateFlags::ALL);
    if releaf_below {
        world.set_block_default(below_pos, with(below, "leaves", "small"), UpdateFlags::ALL);
        world.set_block_default(
            two_below_pos,
            with(two_below, "leaves", "none"),
            UpdateFlags::ALL,
        );
    }
}

// --- Bone meal (M9b design D34; package BM) ----------------------------------------------

/// Whether `y` is inside the build height (`isInsideBuildHeight`).
fn inside_build_height(world: &dyn BlockWorld, y: i32) -> bool {
    (world.min_y()..world.min_y() + world.height()).contains(&y)
}

/// `getHeightAboveUpToMax`: bamboo blocks right above `pos`, at most Paper's maximum.
fn height_above(world: &dyn BlockWorld, pos: BlockPos) -> i32 {
    let mut height = 0;
    while height < MAX_BAMBOO_HEIGHT
        && is_bamboo(world.state(BlockPos::new(pos.x, pos.y + height + 1, pos.z)))
    {
        height += 1;
    }
    height
}

/// `isValidBonemealTarget` of bamboo and its sapling (bone meal always succeeds on them): a
/// sapling with air above inside the build height; a stalk whose column (counted up and down
/// to Paper's maximum) is below 16, whose top is not at `stage` 1, and with air inside the
/// build height above the top.
pub fn is_valid_bonemeal_target(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    match name(state) {
        BAMBOO_SAPLING => {
            let above = relative(pos, Direction::Up);
            is_air(world.state(above)) && inside_build_height(world, above.y)
        }
        BAMBOO => {
            let above = height_above(world, pos);
            let below = height_below(world, pos);
            let top = BlockPos::new(pos.x, pos.y + above, pos.z);
            let growth = relative(top, Direction::Up);
            above + below + 1 < MAX_BAMBOO_HEIGHT
                && get_int(world.state(top), "stage") != Some(1)
                && inside_build_height(world, growth.y)
                && is_air(world.state(growth))
        }
        _ => false,
    }
}

/// `performBonemeal` of bamboo and its sapling, drawing from the level random: a sapling puts
/// bamboo with small leaves above (`setBlockAndUpdate`); a stalk grows its column by
/// `1 + nextInt(2)` blocks, each one `growBamboo` on the current top (Paper's order and
/// heights) while the column stays below 16, the top is bamboo at `stage` 0 and the block
/// above it is air inside the build height.
pub fn perform_bonemeal(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    match name(state) {
        BAMBOO_SAPLING => {
            if let Some(bamboo) = plank_data::default_state!(BAMBOO) {
                let above = relative(pos, Direction::Up);
                world.set_block_default(above, with(bamboo, "leaves", "small"), UpdateFlags::ALL);
            }
        }
        BAMBOO => {
            let above = height_above(world.as_dyn(), pos);
            let below = height_below(world.as_dyn(), pos);
            // Every draw comes from the level random; bone meal's writes are captured, so
            // nothing else draws from it meanwhile.
            let mut random = world.context_ref().random.clone();
            let count = 1 + random.next_int_bounded(2);
            for grown in 0..count {
                let top_pos = BlockPos::new(pos.x, pos.y + above + grown, pos.z);
                let total = above + grown + below + 1;
                let top = world.state(top_pos);
                let growth = relative(top_pos, Direction::Up);
                if total >= MAX_BAMBOO_HEIGHT
                    || !is_bamboo(top)
                    || get_int(top, "stage") == Some(1)
                    || !is_air(world.state(growth))
                    || !inside_build_height(world.as_dyn(), growth.y)
                {
                    break;
                }
                grow(world, top, top_pos, &mut random, total);
            }
            world.context().random = random;
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use plank_data::blocks::{block, default_state};

    use super::*;
    use crate::world::memory::MemoryWorld;

    fn s(name: &str) -> u16 {
        default_state(&format!("minecraft:{name}")).unwrap()
    }

    fn bamboo(age: &str, leaves: &str, stage: &str) -> u16 {
        block(BAMBOO)
            .unwrap()
            .state_with(&[("age", age), ("leaves", leaves), ("stage", stage)])
            .unwrap()
    }

    const fn p(x: i32, y: i32, z: i32) -> BlockPos {
        BlockPos::new(x, y, z)
    }

    fn random_tick_at(world: &mut MemoryWorld, pos: BlockPos, random: &mut SimpleRandom) {
        let state = world.state(pos);
        world.behaviour().random_tick(world, state, pos, random);
    }

    /// A random whose first floats satisfy `accept` in order.
    fn seed_where(accept: &[&dyn Fn(f32) -> bool]) -> SimpleRandom {
        (0..1_000_000)
            .map(SimpleRandom::new)
            .find(|random| {
                let mut copy = random.clone();
                accept.iter().all(|accept| accept(copy.next_float()))
            })
            .unwrap()
    }

    /// Grass at y 63, then `column` from y 64 up.
    fn column(column: &[u16]) -> MemoryWorld {
        let mut world = MemoryWorld::new();
        world.put(p(8, 63, 8), s("grass_block"));
        for (y, state) in (64..).zip(column) {
            world.put(p(8, y, 8), *state);
        }
        world
    }

    #[test]
    fn bamboo_growth_paper_order() {
        let pass = |f: f32| f < GROWTH_CHANCE;
        let fail = |f: f32| f >= GROWTH_CHANCE;

        // A sapling grows bamboo with small leaves above and becomes bamboo itself.
        let mut world = column(&[s("bamboo_sapling")]);
        random_tick_at(&mut world, p(8, 64, 8), &mut seed_where(&[&pass]));
        assert_eq!(world.state(p(8, 65, 8)), bamboo("0", "small", "0"));
        assert_eq!(world.state(p(8, 64, 8)), s("bamboo"));
        // A failed roll, darkness or a block above stop it.
        let mut world = column(&[s("bamboo_sapling")]);
        random_tick_at(&mut world, p(8, 64, 8), &mut seed_where(&[&fail]));
        assert!(is_air(world.state(p(8, 65, 8))));
        let mut world = column(&[s("bamboo_sapling")]);
        world.set_sky_light(p(8, 65, 8), 8);
        random_tick_at(&mut world, p(8, 64, 8), &mut seed_where(&[&pass]));
        assert!(is_air(world.state(p(8, 65, 8))));

        // On a leafy stalk with bamboo two below: the new top (large leaves) is written
        // first, then the stalk below the growing one gets small leaves and the one two below
        // loses its leaves.
        let mut world = column(&[
            bamboo("1", "small", "0"),
            bamboo("1", "large", "0"),
            bamboo("1", "large", "0"),
        ]);
        random_tick_at(&mut world, p(8, 66, 8), &mut seed_where(&[&pass]));
        assert_eq!(world.state(p(8, 67, 8)), bamboo("1", "large", "0"));
        assert_eq!(world.state(p(8, 66, 8)), bamboo("1", "large", "0"));
        assert_eq!(world.state(p(8, 65, 8)), bamboo("1", "small", "0"));
        assert_eq!(world.state(p(8, 64, 8)), bamboo("1", "none", "0"));
        assert_eq!(world.changed(), &[p(8, 67, 8), p(8, 65, 8), p(8, 64, 8)]);

        // A thin stalk with bamboo two below grows a thick top, whose shape updates thicken
        // the stalks below; Paper's later leaf writes put back the states read before the
        // top went up, so the two stalks below the growing one end thin (vanilla writes the
        // leaves first and the whole column ends thick).
        let mut world = column(&[
            bamboo("0", "small", "0"),
            bamboo("0", "large", "0"),
            bamboo("0", "large", "0"),
        ]);
        random_tick_at(&mut world, p(8, 66, 8), &mut seed_where(&[&pass]));
        assert_eq!(world.state(p(8, 67, 8)), bamboo("1", "large", "0"));
        assert_eq!(world.state(p(8, 66, 8)), bamboo("1", "large", "0"));
        assert_eq!(world.state(p(8, 65, 8)), bamboo("0", "small", "0"));
        assert_eq!(world.state(p(8, 64, 8)), bamboo("0", "none", "0"));
        assert_eq!(world.changed().first(), Some(&p(8, 67, 8)));

        // On a leafless stalk: small leaves, thin, only the top written.
        let mut world = column(&[bamboo("0", "none", "0")]);
        random_tick_at(&mut world, p(8, 64, 8), &mut seed_where(&[&pass]));
        assert_eq!(world.state(p(8, 65, 8)), bamboo("0", "small", "0"));
        assert_eq!(world.changed(), &[p(8, 65, 8)]);

        // Stage 1 does not grow.
        let mut world = column(&[bamboo("0", "none", "1")]);
        let mut random = seed_where(&[&pass]);
        let untouched = random.clone();
        random_tick_at(&mut world, p(8, 64, 8), &mut random);
        assert!(is_air(world.state(p(8, 65, 8))));
        assert_eq!(random, untouched);

        // Height 11 (ten below): the stage roll decides; height 15 always ends the stalk;
        // height 16 does not grow.
        let thin = bamboo("0", "none", "0");
        for (below, roll, stage) in [(10, 0.1, "1"), (10, 0.9, "0"), (9, 0.0, "0")] {
            let mut world = column(&vec![thin; below + 1]);
            let top = p(8, 64 + i32::try_from(below).unwrap(), 8);
            let stage_roll = |f: f32| (f < LAST_STAGE_CHANCE) == (roll < 0.25);
            let mut random = seed_where(&[&pass, &stage_roll]);
            random_tick_at(&mut world, top, &mut random);
            assert_eq!(
                get(world.state(relative(top, Direction::Up)), "stage"),
                Some(stage)
            );
        }
        let mut world = column(&[thin; 15]);
        let stage_fails = |f: f32| f >= LAST_STAGE_CHANCE;
        random_tick_at(
            &mut world,
            p(8, 78, 8),
            &mut seed_where(&[&pass, &stage_fails]),
        );
        assert_eq!(get(world.state(p(8, 79, 8)), "stage"), Some("1"));
        let mut world = column(&[thin; 16]);
        random_tick_at(&mut world, p(8, 79, 8), &mut seed_where(&[&pass]));
        assert!(is_air(world.state(p(8, 80, 8))));
    }
}
