//! Brown and red mushrooms spreading (design D12, D13; package PL, GR §1.5). Mushrooms grow
//! huge only by bone meal ([`super::feature_plants`], M12), as in vanilla.
//!
//! A random tick that passes Spigot's roll (`next_float() < 1/25`, `growth.mushroom-modifier`
//! 100) gives up when more than four of the same mushroom stand in the 9×3×9 box around it
//! (itself included). Otherwise it walks: a first offset from the mushroom (`next_int(3) − 1`,
//! `next_int(2) − next_int(2)`, `next_int(3) − 1` on x, y and z), then four steps, each moving
//! the walk to the offset when that is air where the mushroom could survive and drawing the
//! next offset from there. The last offset gets the mushroom (same state, flags 2) when it is
//! air where the mushroom could survive. Survival is the families' (raw light below 13 on a
//! solid render block, or `#overrides_mushroom_light_requirement` below).

use plank_types::BlockPos;

use crate::blocks::families::can_survive;
use crate::blocks::families::state::{is_air, same_block};
use crate::world::BlockWorld;
use crate::world::flags::UpdateFlags;
use crate::world::random::SimpleRandom;

/// Spigot's `growth.mushroom-modifier` (default 100).
const MUSHROOM_MODIFIER: f32 = 100.0;
/// The spread roll: `next_float() < modifier / (100 · 25)`.
const SPREAD_CHANCE: f32 = MUSHROOM_MODIFIER / (100.0 * 25.0);
/// A mushroom spreads while at most this many of its kind stand in its box (itself included).
const MAX_NEARBY: usize = 4;
/// The walk's steps after the first offset.
const WALK_STEPS: usize = 4;

/// The random tick of brown and red mushrooms; see the module documentation.
pub fn random_tick(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    random: &mut SimpleRandom,
) {
    if random.next_float() >= SPREAD_CHANCE || !can_spread(world.as_dyn(), state, pos) {
        return;
    }
    let mut from = pos;
    let mut offset = step(from, random);
    for _ in 0..WALK_STEPS {
        if takes(world.as_dyn(), state, offset) {
            from = offset;
        }
        offset = step(from, random);
    }
    if takes(world.as_dyn(), state, offset) {
        world.set_block_default(offset, state, UpdateFlags::CLIENTS);
    }
}

/// One random offset from `from`.
fn step(from: BlockPos, random: &mut SimpleRandom) -> BlockPos {
    let x = random.next_int_bounded(3) - 1;
    let y = random.next_int_bounded(2) - random.next_int_bounded(2);
    let z = random.next_int_bounded(3) - 1;
    BlockPos::new(from.x + x, from.y + y, from.z + z)
}

/// Air where the mushroom could survive.
fn takes(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    is_air(world.state(pos)) && can_survive(world, state, pos)
}

/// `canSpread`: at most four of the same mushroom in the 9×3×9 box around `pos`.
fn can_spread(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    let mut count = 0;
    for x in -4..=4 {
        for y in -1..=1 {
            for z in -4..=4 {
                let at = BlockPos::new(pos.x + x, pos.y + y, pos.z + z);
                if same_block(world.state(at), state) {
                    count += 1;
                    if count > MAX_NEARBY {
                        return false;
                    }
                }
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use plank_data::blocks::default_state;

    use super::*;
    use crate::world::memory::MemoryWorld;

    fn s(name: &str) -> u16 {
        default_state(&format!("minecraft:{name}")).unwrap()
    }

    const fn p(x: i32, y: i32, z: i32) -> BlockPos {
        BlockPos::new(x, y, z)
    }

    fn random_tick_at(world: &mut MemoryWorld, pos: BlockPos, random: &mut SimpleRandom) {
        let state = world.state(pos);
        world.behaviour().random_tick(world, state, pos, random);
    }

    /// A stone floor at y 63 over x, z 0..15, dark (block and sky light 0 above it), with a
    /// red mushroom at (8, 64, 8).
    fn floor() -> (MemoryWorld, BlockPos) {
        let mut world = MemoryWorld::new();
        for x in 0..16 {
            for z in 0..16 {
                world.put(p(x, 63, z), s("stone"));
            }
        }
        world.fill_sky_light(0);
        let at = p(8, 64, 8);
        world.put(at, s("red_mushroom"));
        (world, at)
    }

    /// Replays the walk on `random` (after the roll) and returns where it ends.
    fn expected_walk(
        world: &MemoryWorld,
        state: u16,
        pos: BlockPos,
        random: &SimpleRandom,
    ) -> Option<BlockPos> {
        let mut copy = random.clone();
        copy.next_float();
        let mut from = pos;
        let mut offset = step(from, &mut copy);
        for _ in 0..WALK_STEPS {
            if takes(world, state, offset) {
                from = offset;
            }
            offset = step(from, &mut copy);
        }
        takes(world, state, offset).then_some(offset)
    }

    fn passing_roll(seed_from: i64) -> SimpleRandom {
        (seed_from..seed_from + 1_000_000)
            .map(SimpleRandom::new)
            .find(|random| random.clone().next_float() < SPREAD_CHANCE)
            .unwrap()
    }

    #[test]
    fn mushroom_limit_and_walk() {
        // The walk: the spot replayed from the same draws gets the mushroom, flags 2.
        let mut spread = 0;
        for seed in 0..100_000 {
            let mut random = SimpleRandom::new(seed);
            if random.clone().next_float() >= SPREAD_CHANCE {
                continue;
            }
            let (mut world, at) = floor();
            let target = expected_walk(&world, s("red_mushroom"), at, &random);
            random_tick_at(&mut world, at, &mut random);
            match target {
                Some(target) => {
                    assert_eq!(world.state(target), s("red_mushroom"));
                    assert_eq!(world.changed(), &[target]);
                    assert!(target.y == 64 && target != at);
                    spread += 1;
                }
                None => assert!(world.changed().is_empty()),
            }
            if spread == 8 {
                break;
            }
        }
        assert_eq!(spread, 8);

        // A failed roll draws one float and nothing else.
        let (mut world, at) = floor();
        let mut random = (0..1_000_000)
            .map(SimpleRandom::new)
            .find(|random| random.clone().next_float() >= SPREAD_CHANCE)
            .unwrap();
        let mut expected = random.clone();
        expected.next_float();
        random_tick_at(&mut world, at, &mut random);
        assert_eq!(random, expected);

        // Five red mushrooms in the box (itself included): no walk is drawn.
        let (mut world, at) = floor();
        for x in [4, 5, 11, 12] {
            world.put(p(x, 65, 12), s("red_mushroom"));
        }
        let mut random = passing_roll(0);
        let mut expected = random.clone();
        expected.next_float();
        random_tick_at(&mut world, at, &mut random);
        assert_eq!(random, expected);
        assert!(world.changed().is_empty());
        // Brown mushrooms do not count against red ones.
        let (mut world, at) = floor();
        for x in [4, 5, 11, 12] {
            world.put(p(x, 65, 12), s("brown_mushroom"));
        }
        let mut random = passing_roll(0);
        let mut expected = random.clone();
        expected.next_float();
        random_tick_at(&mut world, at, &mut random);
        assert_ne!(random, expected, "the walk is drawn");

        // Full daylight: nowhere to survive, nothing placed.
        let (mut world, at) = floor();
        world.fill_sky_light(15);
        let mut random = SimpleRandom::new(11);
        for _ in 0..20_000 {
            random_tick_at(&mut world, at, &mut random);
        }
        assert!(world.changed().is_empty());
    }
}
