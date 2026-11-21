//! Saplings and mangrove propagules (design D13; package PL, GR §1.5): stages only, trees are
//! M12.
//!
//! * A **sapling** ticks on when the max-local raw light above it (sky darkening applies) is 9
//!   or more, checked before Spigot's roll (`next_float() < 1/7`, `growth.sapling-modifier`
//!   100). Then `advanceTree`: stage 0 becomes 1 with [`UpdateFlags::NONE`] (clients never see
//!   it); at stage 1 vanilla's tree grower would place the tree, and in M9b it fails as an
//!   obstructed tree does: nothing changes.
//! * A **planted propagule** rolls the same chance without the light check (its own random
//!   tick) and advances the same way; a **hanging** one grows `age` by one (flags 2) until 4.

use plank_types::BlockPos;

use crate::blocks::families::state::{get_bool, get_int, name, with_int};
use crate::world::BlockWorld;
use crate::world::flags::UpdateFlags;
use crate::world::light::max_local_raw_brightness;
use crate::world::random::SimpleRandom;
use crate::world::{Direction, relative};

/// Spigot's `growth.sapling-modifier` (default 100; Paper uses it for propagules too).
const SAPLING_MODIFIER: f32 = 100.0;
/// The growth roll: `next_float() < modifier / (100 · 7)`.
const GROWTH_CHANCE: f32 = SAPLING_MODIFIER / (100.0 * 7.0);
/// The max-local raw light above a sapling needs.
const MIN_LIGHT: i32 = 9;
/// A hanging propagule's last age (`MangrovePropaguleBlock.isFullyGrown`).
const PROPAGULE_MAX_AGE: i32 = 4;

const PROPAGULE: &str = "minecraft:mangrove_propagule";

/// The random tick of saplings and mangrove propagules; see the module documentation.
pub fn random_tick(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    random: &mut SimpleRandom,
) {
    if name(state) == PROPAGULE {
        if get_bool(state, "hanging") {
            let age = get_int(state, "age").unwrap_or(PROPAGULE_MAX_AGE);
            if age < PROPAGULE_MAX_AGE {
                world.set_block_default(pos, with_int(state, "age", age + 1), UpdateFlags::CLIENTS);
            }
        } else if random.next_float() < GROWTH_CHANCE {
            advance_tree(world, state, pos);
        }
        return;
    }
    let above = relative(pos, Direction::Up);
    if max_local_raw_brightness(world.as_dyn(), above) >= MIN_LIGHT
        && random.next_float() < GROWTH_CHANCE
    {
        advance_tree(world, state, pos);
    }
}

/// `SaplingBlock.advanceTree` (also bone meal's, D13): stage 0 → 1 invisibly; at stage 1 the
/// tree fails and nothing changes. Returns whether the stage advanced.
pub fn advance_tree(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    if get_int(state, "stage") == Some(0) {
        world.set_block_default(pos, with_int(state, "stage", 1), UpdateFlags::NONE);
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use plank_data::blocks::{block, default_state};

    use super::*;
    use crate::world::memory::MemoryWorld;

    fn s(name: &str) -> u16 {
        default_state(&format!("minecraft:{name}")).unwrap()
    }

    fn propagule(hanging: bool, age: i32, stage: i32) -> u16 {
        let (age, stage) = (age.to_string(), stage.to_string());
        block(PROPAGULE)
            .unwrap()
            .state_with(&[
                ("hanging", if hanging { "true" } else { "false" }),
                ("age", &age),
                ("stage", &stage),
            ])
            .unwrap()
    }

    const fn p(x: i32, y: i32, z: i32) -> BlockPos {
        BlockPos::new(x, y, z)
    }

    fn random_tick_at(world: &mut MemoryWorld, pos: BlockPos, random: &mut SimpleRandom) {
        let state = world.state(pos);
        world.behaviour().random_tick(world, state, pos, random);
    }

    fn passing() -> SimpleRandom {
        (0..1_000_000)
            .map(SimpleRandom::new)
            .find(|random| random.clone().next_float() < GROWTH_CHANCE)
            .unwrap()
    }

    fn failing() -> SimpleRandom {
        (0..1_000_000)
            .map(SimpleRandom::new)
            .find(|random| random.clone().next_float() >= GROWTH_CHANCE)
            .unwrap()
    }

    #[test]
    fn sapling_stage_then_nothing() {
        let mut world = MemoryWorld::new();
        let at = p(8, 64, 8);
        world.put(p(8, 63, 8), s("grass_block"));
        world.put(at, s("oak_sapling"));
        // A failed roll keeps stage 0.
        random_tick_at(&mut world, at, &mut failing());
        assert_eq!(get_int(world.state(at), "stage"), Some(0));
        // A passing roll: stage 1, invisible.
        random_tick_at(&mut world, at, &mut passing());
        assert_eq!(get_int(world.state(at), "stage"), Some(1));
        assert!(world.changed().is_empty());
        // Stage 1: the tree fails, nothing changes, forever.
        let mut random = SimpleRandom::new(5);
        for _ in 0..500 {
            random_tick_at(&mut world, at, &mut random);
        }
        assert_eq!(world.state(at), with_int(s("oak_sapling"), "stage", 1));
        assert!(is_air_above(&world, at));
        assert!(world.changed().is_empty());

        // Dark above (raw light 8 after the sky darkening): no roll is drawn.
        let mut world = MemoryWorld::new();
        world.put(p(8, 63, 8), s("grass_block"));
        world.put(at, s("cherry_sapling"));
        world.context().environment.sky_darken = 7;
        let mut random = passing();
        let untouched = random.clone();
        random_tick_at(&mut world, at, &mut random);
        assert_eq!(random, untouched);
        assert_eq!(get_int(world.state(at), "stage"), Some(0));
        // Darkening 6 leaves 9: it grows.
        world.context().environment.sky_darken = 6;
        random_tick_at(&mut world, at, &mut random);
        assert_eq!(get_int(world.state(at), "stage"), Some(1));
    }

    fn is_air_above(world: &MemoryWorld, at: BlockPos) -> bool {
        plank_data::blocks::is_air(world.state(relative(at, Direction::Up)))
    }

    #[test]
    fn propagule_paths() {
        // Planted: the sapling path without the light check.
        let mut world = MemoryWorld::new();
        let at = p(8, 64, 8);
        world.put(p(8, 63, 8), s("mud"));
        world.put(at, propagule(false, 4, 0));
        world.context().environment.sky_darken = 15;
        world.fill_sky_light(0);
        random_tick_at(&mut world, at, &mut failing());
        assert_eq!(world.state(at), propagule(false, 4, 0));
        random_tick_at(&mut world, at, &mut passing());
        assert_eq!(world.state(at), propagule(false, 4, 1));
        assert!(world.changed().is_empty(), "the stage is invisible");
        random_tick_at(&mut world, at, &mut passing());
        assert_eq!(world.state(at), propagule(false, 4, 1), "no tree");

        // Hanging: age + 1 every tick (sent, no draw) up to 4.
        let mut world = MemoryWorld::new();
        world.put(p(8, 65, 8), s("mangrove_leaves"));
        world.put(at, propagule(true, 0, 0));
        let mut random = SimpleRandom::new(3);
        let untouched = random.clone();
        for age in 1..=4 {
            random_tick_at(&mut world, at, &mut random);
            assert_eq!(world.state(at), propagule(true, age, 0));
        }
        random_tick_at(&mut world, at, &mut random);
        assert_eq!(world.state(at), propagule(true, 4, 0));
        assert_eq!(world.changed(), &[at, at, at, at]);
        assert_eq!(random, untouched);
    }
}
