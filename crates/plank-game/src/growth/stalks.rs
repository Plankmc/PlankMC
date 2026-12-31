//! Sugar cane and cactus growth (design D12; package PL, GR §1.4). Cactus flowers do not grow.
//!
//! Both grow only with air above and while their column (the block and the same block below
//! it) is shorter than Paper's `max-growth-height` (3 for both). Every random tick raises the
//! `age` by one, written with [`UpdateFlags::NONE`] so clients never see it; at age 15 the
//! block places a new one above (`setBlockAndUpdate`) and goes back to age 0. Clients thus see
//! a new block every 16 random ticks.
//!
//! * **Sugar cane** draws nothing from the random: with Spigot's `growth.cane-modifier` at its
//!   default of 100, Paper skips its modifier rolls (SPIGOT-7159's form).
//! * **Cactus**: counting the column stops early (and the tick does nothing) when it reaches
//!   the maximum height with the block at age 15. At age 8, when a cactus could stand above,
//!   one `next_double` decides a cactus flower above (`<= 0.25` on a column at the maximum
//!   height, `<= 0.1` otherwise); that branch then falls through to the age increment like
//!   every age below 15. At age 15 below the maximum height the new cactus goes above, the
//!   block returns to age 0 and the new block gets a neighbour update carrying the reset
//!   state (vanilla's `neighborChanged(state, above, cactus)`, seen by the debug listener
//!   only).
//!
//! The age write after placing the block above uses the state the tick started with, like
//! vanilla, so a shape update in between cannot leak into it.

use plank_types::BlockPos;

use crate::blocks::families::can_survive;
use crate::blocks::families::state::{get_int, is_air, name, same_block, with_int};
use crate::world::flags::UpdateFlags;
use crate::world::random::SimpleRandom;
use crate::world::updater::neighbor_changed_with_state;
use crate::world::{BlockWorld, Direction, block_id, relative};

/// Paper's `max-growth-height.reeds` (default 3): sugar cane grows while its column is
/// shorter.
pub const MAX_CANE_HEIGHT: i32 = 3;
/// Paper's `max-growth-height.cactus` (default 3).
pub const MAX_CACTUS_HEIGHT: i32 = 3;
/// The age at which a new block goes above (`AGE_15`'s maximum).
const MAX_AGE: i32 = 15;
/// `CactusBlock.ATTEMPT_GROW_CACTUS_FLOWER_AGE`.
const FLOWER_AGE: i32 = 8;
/// The flower chance of a cactus column shorter than the maximum height.
const FLOWER_CHANCE_SHORT: f64 = 0.1;
/// The flower chance of a cactus column at the maximum height.
const FLOWER_CHANCE_TALL: f64 = 0.25;

const SUGAR_CANE: &str = "minecraft:sugar_cane";
const CACTUS: &str = "minecraft:cactus";
const CACTUS_FLOWER: &str = "minecraft:cactus_flower";

/// The random tick of sugar cane and cactus (cactus flowers do not tick); see the module
/// documentation.
pub fn random_tick(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    random: &mut SimpleRandom,
) {
    match name(state) {
        SUGAR_CANE => sugar_cane(world, state, pos),
        CACTUS => cactus(world, state, pos, random),
        _ => {}
    }
}

fn age(state: u16) -> i32 {
    get_int(state, "age").unwrap_or(0)
}

/// `pos.below(n)`.
const fn below(pos: BlockPos, n: i32) -> BlockPos {
    BlockPos::new(pos.x, pos.y - n, pos.z)
}

fn sugar_cane(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let above = relative(pos, Direction::Up);
    if !is_air(world.state(above)) {
        return;
    }
    let mut height = 1;
    while same_block(world.state(below(pos, height)), state) {
        height += 1;
    }
    if height >= MAX_CANE_HEIGHT {
        return;
    }
    let age = age(state);
    if age >= MAX_AGE {
        if let Some(cane) = plank_data::default_state!(SUGAR_CANE) {
            world.set_block_default(above, cane, UpdateFlags::ALL);
        }
        world.set_block_default(pos, with_int(state, "age", 0), UpdateFlags::NONE);
    } else {
        world.set_block_default(pos, with_int(state, "age", age + 1), UpdateFlags::NONE);
    }
}

fn cactus(world: &mut dyn BlockWorld, state: u16, pos: BlockPos, random: &mut SimpleRandom) {
    let above = relative(pos, Direction::Up);
    if !is_air(world.state(above)) {
        return;
    }
    let age = age(state);
    let mut height = 1;
    while same_block(world.state(below(pos, height)), state) {
        height += 1;
        if height == MAX_CACTUS_HEIGHT && age == MAX_AGE {
            return;
        }
    }
    let Some(cactus) = plank_data::default_state!(CACTUS) else {
        return;
    };
    if age == FLOWER_AGE && can_survive(world.as_dyn(), cactus, above) {
        let chance = if height >= MAX_CACTUS_HEIGHT {
            FLOWER_CHANCE_TALL
        } else {
            FLOWER_CHANCE_SHORT
        };
        if random.next_double() <= chance
            && let Some(flower) = plank_data::default_state!(CACTUS_FLOWER)
        {
            world.set_block_default(above, flower, UpdateFlags::ALL);
        }
    } else if age == MAX_AGE && height < MAX_CACTUS_HEIGHT {
        world.set_block_default(above, cactus, UpdateFlags::ALL);
        let reset = with_int(state, "age", 0);
        world.set_block_default(pos, reset, UpdateFlags::NONE);
        neighbor_changed_with_state(world, reset, above, block_id(state), false);
    }
    if age < MAX_AGE {
        world.set_block_default(pos, with_int(state, "age", age + 1), UpdateFlags::NONE);
    }
}

#[cfg(test)]
mod tests {
    use plank_data::blocks::default_state;

    use super::*;
    use crate::world::memory::MemoryWorld;
    use crate::world::updater::UpdateListener;

    fn s(name: &str) -> u16 {
        default_state(&format!("minecraft:{name}")).unwrap()
    }

    const fn p(x: i32, y: i32, z: i32) -> BlockPos {
        BlockPos::new(x, y, z)
    }

    /// Random ticks `pos` through the block behaviour (the reactor's routing included).
    fn random_tick_at(world: &mut MemoryWorld, pos: BlockPos, random: &mut SimpleRandom) {
        let state = world.state(pos);
        world.behaviour().random_tick(world, state, pos, random);
    }

    /// Sand at y 63 with water beside it, `height` cane from y 64.
    fn cane_world(height: i32) -> MemoryWorld {
        let mut world = MemoryWorld::new();
        world.put(p(8, 63, 8), s("sand"));
        world.put(p(9, 63, 8), s("water"));
        for y in 0..height {
            world.put(p(8, 64 + y, 8), s("sugar_cane"));
        }
        world
    }

    #[test]
    fn cane_every_16_invisible_age() {
        let mut world = cane_world(1);
        let mut random = SimpleRandom::new(7);
        let untouched = random.clone();
        let base = p(8, 64, 8);
        // Fifteen ticks raise the age to 15 without telling clients.
        for expected in 1..=15 {
            random_tick_at(&mut world, base, &mut random);
            assert_eq!(age(world.state(base)), expected);
        }
        assert!(world.changed().is_empty(), "age writes are invisible");
        // The sixteenth places a new cane (sent) and resets the age (not sent).
        random_tick_at(&mut world, base, &mut random);
        assert_eq!(world.state(p(8, 65, 8)), s("sugar_cane"));
        assert_eq!(age(world.state(base)), 0);
        assert_eq!(world.changed(), &[p(8, 65, 8)]);
        // The base no longer grows (cane above it); the top grows the same way.
        random_tick_at(&mut world, base, &mut random);
        assert_eq!(age(world.state(base)), 0);
        for _ in 0..16 {
            random_tick_at(&mut world, p(8, 65, 8), &mut random);
        }
        assert_eq!(world.state(p(8, 66, 8)), s("sugar_cane"));
        // At Paper's maximum height of 3 nothing ages any more.
        for _ in 0..32 {
            random_tick_at(&mut world, p(8, 66, 8), &mut random);
        }
        assert_eq!(world.state(p(8, 66, 8)), s("sugar_cane"));
        assert!(is_air(world.state(p(8, 67, 8))));
        assert_eq!(world.changed(), &[p(8, 65, 8), p(8, 66, 8)]);
        // Paper's cane draws nothing with the default modifier.
        assert_eq!(random, untouched);
    }

    /// Sand at y 63, a cactus column of `height` from y 64 with its top at age `age`.
    fn cactus_world(height: i32, age: i32) -> (MemoryWorld, BlockPos) {
        let mut world = MemoryWorld::new();
        world.put(p(8, 63, 8), s("sand"));
        for y in 0..height {
            world.put(p(8, 64 + y, 8), s("cactus"));
        }
        let top = p(8, 63 + height, 8);
        world.put(top, with_int(s("cactus"), "age", age));
        (world, top)
    }

    /// A random whose first `next_double` satisfies `accept`.
    fn seed_where(accept: impl Fn(f64) -> bool) -> SimpleRandom {
        (0..1_000_000)
            .map(SimpleRandom::new)
            .find(|random| accept(random.clone().next_double()))
            .unwrap()
    }

    #[test]
    fn cactus_flower_falls_through() {
        // A flower roll that passes on a short column: the flower goes above and the cactus
        // still ages from 8 to 9.
        let (mut world, top) = cactus_world(1, FLOWER_AGE);
        let mut random = seed_where(|d| d <= FLOWER_CHANCE_SHORT);
        random_tick_at(&mut world, top, &mut random);
        assert_eq!(world.state(p(8, 65, 8)), s("cactus_flower"));
        assert_eq!(age(world.state(top)), FLOWER_AGE + 1);
        assert_eq!(world.changed(), &[p(8, 65, 8)]);

        // A roll that fails: no flower, the age still goes up.
        let (mut world, top) = cactus_world(1, FLOWER_AGE);
        let mut random = seed_where(|d| d > FLOWER_CHANCE_TALL);
        random_tick_at(&mut world, top, &mut random);
        assert!(is_air(world.state(p(8, 65, 8))));
        assert_eq!(age(world.state(top)), FLOWER_AGE + 1);

        // A roll between the two chances passes only on a column at the maximum height.
        let between = |d: f64| d > FLOWER_CHANCE_SHORT && d <= FLOWER_CHANCE_TALL;
        let (mut world, top) = cactus_world(1, FLOWER_AGE);
        random_tick_at(&mut world, top, &mut seed_where(between));
        assert!(is_air(world.state(relative(top, Direction::Up))));
        let (mut world, top) = cactus_world(3, FLOWER_AGE);
        random_tick_at(&mut world, top, &mut seed_where(between));
        assert_eq!(
            world.state(relative(top, Direction::Up)),
            s("cactus_flower")
        );

        // No flower roll when a cactus could not stand above (a solid block beside the spot).
        let (mut world, top) = cactus_world(1, FLOWER_AGE);
        world.put(p(9, 65, 8), s("stone"));
        let mut random = SimpleRandom::new(3);
        let untouched = random.clone();
        random_tick_at(&mut world, top, &mut random);
        assert_eq!(random, untouched);
        assert_eq!(age(world.state(top)), FLOWER_AGE + 1);

        // At 15 a new cactus goes above and the block resets to 0 (no increment); the last
        // update the new block hears is the full neighbour update, after the reset write's
        // shape update.
        let (mut world, top) = cactus_world(1, MAX_AGE);
        let above = relative(top, Direction::Up);
        world
            .context()
            .updater
            .set_listener(UpdateListener::Collect(Vec::new()));
        random_tick_at(&mut world, top, &mut SimpleRandom::new(1));
        assert_eq!(world.state(above), s("cactus"));
        assert_eq!(age(world.state(top)), 0);
        assert_eq!(world.changed(), &[above]);
        assert!(
            world
                .context()
                .updater
                .take_trace()
                .ends_with(&[above, above])
        );

        // A column at the maximum height with its top at 15 returns early.
        let (mut world, top) = cactus_world(3, MAX_AGE);
        random_tick_at(&mut world, top, &mut SimpleRandom::new(1));
        assert_eq!(age(world.state(top)), MAX_AGE);
        assert!(is_air(world.state(relative(top, Direction::Up))));
    }
}
