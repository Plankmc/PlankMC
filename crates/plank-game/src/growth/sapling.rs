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
//! * **Bone meal** (D34, package BM; [`is_valid_bonemeal_target`], [`is_bonemeal_success`],
//!   [`perform_bonemeal`]): the same stages, with vanilla's failed-tree writes at stage 1.

use plank_types::BlockPos;

use crate::blocks::families::state::{get_bool, get_int, name, same_block, with_int};
use crate::loot::random::RandomSource;
use crate::world::BlockWorld;
use crate::world::flags::UpdateFlags;
use crate::world::light::max_local_raw_brightness;
use crate::world::random::SimpleRandom;
use crate::world::{Direction, fluid_block, relative};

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

// --- Bone meal (M9b design D34; package BM) ----------------------------------------------

/// Bone meal's success roll on saplings and planted propagules: `next_float()` of the level
/// random below this (`SaplingBlock.isBonemealSuccess`, compared in `double`).
const BONEMEAL_SUCCESS: f64 = 0.45;
/// `TreeGrower.removeSapling`'s flags (818): clients, known shape, no drops, no block entity
/// side effects, no `onPlace`.
const REMOVE_SAPLING_FLAGS: UpdateFlags = UpdateFlags(818);

/// A sapling's `TreeGrower`, as far as M9b uses it: the total weights of its feature lists
/// (drawn with `nextInt(total)` when the list is not empty) and the trunk base height of its
/// shortest tree (`worldgen/feature/<tree>.json` of the vanilla data).
#[derive(Debug, Clone, Copy)]
struct Grower {
    /// Total weight of the single-tree list (0: none). Where a grower has flower trees (oak,
    /// birch, cherry, used with flowers within 2 blocks) their total is the same, so the
    /// flower test changes no draw.
    trees: i32,
    /// Total weight of the 2×2 tree list (0: none).
    mega: i32,
    /// `getMinimumHeight`: the shortest tree's trunk base height (0 without one).
    min_height: i32,
}

/// The tree grower of a sapling or a mangrove propagule.
fn grower(state: u16) -> Option<Grower> {
    let (trees, mega, min_height) = match name(state) {
        "minecraft:oak_sapling" => (10, 0, 4),
        "minecraft:spruce_sapling" => (1, 2, 5),
        "minecraft:birch_sapling" | "minecraft:acacia_sapling" => (1, 0, 5),
        "minecraft:jungle_sapling" => (1, 1, 4),
        "minecraft:cherry_sapling" => (1, 0, 7),
        "minecraft:dark_oak_sapling" | "minecraft:pale_oak_sapling" => (0, 1, 0),
        "minecraft:poplar_sapling" => (3, 0, 7),
        PROPAGULE => (100, 0, 2),
        _ => return None,
    };
    Some(Grower {
        trees,
        mega,
        min_height,
    })
}

/// `WeightedList.getRandom` on a list of total weight `total` (the level random): whether the
/// list gave a feature.
fn draw(world: &mut dyn BlockWorld, total: i32) -> bool {
    if total <= 0 {
        return false;
    }
    world.context().random.next_int_bounded(total);
    true
}

/// `TreeGrower.findTwoByTwoSaplingPos`: the first 2×2 square of the same sapling block that
/// holds `pos` (offsets 0 and −1 on x, then z), as its four cells and their states.
fn two_by_two(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> Option<[(BlockPos, u16); 4]> {
    for dx in [0, -1] {
        for dz in [0, -1] {
            let cells = [(dx, dz), (dx + 1, dz), (dx, dz + 1), (dx + 1, dz + 1)].map(|(x, z)| {
                let cell = BlockPos::new(pos.x + x, pos.y, pos.z + z);
                (cell, world.state(cell))
            });
            if cells.iter().all(|(_, cell)| same_block(*cell, state)) {
                return Some(cells);
            }
        }
    }
    None
}

/// `isValidBonemealTarget` of saplings and mangrove propagules. A hanging propagule below age 4
/// and a planted one always are. A sapling: `TreeGrower.canGrow` (draws from the level random
/// for its single-tree list, then its 2×2 list; a grower with only 2×2 trees, dark oak or pale
/// oak, needs a 2×2 square of its sapling), then the shortest tree's trunk base height above
/// the sapling inside the build height.
pub fn is_valid_bonemeal_target(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    if name(state) == PROPAGULE {
        let age = get_int(state, "age").unwrap_or(PROPAGULE_MAX_AGE);
        return !get_bool(state, "hanging") || age < PROPAGULE_MAX_AGE;
    }
    let Some(grower) = grower(state) else {
        return false;
    };
    let single = draw(world, grower.trees);
    let mega = draw(world, grower.mega);
    if !single && mega && two_by_two(world.as_dyn(), state, pos).is_none() {
        return false;
    }
    let top = pos.y + grower.min_height;
    (world.min_y()..world.min_y() + world.height()).contains(&top)
}

/// `isBonemealSuccess`: a hanging propagule always (it is below age 4 when valid), otherwise
/// `next_float() < 0.45` of the level random.
pub fn is_bonemeal_success(world: &mut dyn BlockWorld, state: u16) -> bool {
    if name(state) == PROPAGULE && get_bool(state, "hanging") {
        return get_int(state, "age").is_some_and(|age| age < PROPAGULE_MAX_AGE);
    }
    f64::from(world.context().random.next_float()) < BONEMEAL_SUCCESS
}

/// `performBonemeal` (design D13): a hanging propagule grows `age` by one (flags 2); a sapling
/// or a planted propagule advances its stage ([`advance_tree`]) and, at stage 1, takes
/// vanilla's failed-tree path (`fail_tree`): the tree never grows in M9b.
pub fn perform_bonemeal(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    if name(state) == PROPAGULE && get_bool(state, "hanging") {
        if let Some(age) = get_int(state, "age").filter(|age| *age < PROPAGULE_MAX_AGE) {
            world.set_block_default(pos, with_int(state, "age", age + 1), UpdateFlags::CLIENTS);
        }
        return;
    }
    if !advance_tree(world, state, pos) {
        fail_tree(world, state, pos);
    }
}

/// `TreeGrower.growTree` for a tree that does not fit (every tree in M9b), drawing from the
/// level random: with a 2×2 tree list, the draw, then, in a 2×2 square of the sapling, the
/// four saplings removed (their fluid's block, flags 818) and put back (flags 260); otherwise
/// the single-tree draw and, when the grower has single trees, the sapling removed and put
/// back the same way. Under bone meal's capture these writes leave the saplings as they were,
/// and the replay only notifies the neighbours (Paper's observer notification).
fn fail_tree(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let Some(grower) = grower(state) else {
        return;
    };
    if draw(world, grower.mega)
        && let Some(cells) = two_by_two(world.as_dyn(), state, pos)
    {
        for (cell, _) in cells {
            let emptied = fluid_block(world.state(cell));
            world.set_block_default(cell, emptied, REMOVE_SAPLING_FLAGS);
        }
        for (cell, original) in cells {
            world.set_block_default(cell, original, UpdateFlags::NONE);
        }
        return;
    }
    if !draw(world, grower.trees) {
        return;
    }
    world.set_block_default(pos, fluid_block(state), REMOVE_SAPLING_FLAGS);
    world.set_block_default(pos, state, UpdateFlags::NONE);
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
