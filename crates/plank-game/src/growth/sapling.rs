//! Saplings, mangrove propagules and azaleas growing into trees (design D13; package PL, GR
//! §1.5; M12).
//!
//! * A **sapling** ticks on when the max-local raw light above it (sky darkening applies) is 9
//!   or more, checked before Spigot's roll (`next_float() < 1/7`, `growth.sapling-modifier`
//!   100). Then `advanceTree`: stage 0 becomes 1 with [`UpdateFlags::NONE`] (clients never see
//!   it); at stage 1 the tree grower grows the tree ([`grow_tree`]) under Paper's tree capture
//!   ([`crate::world::tree_capture`]).
//! * A **planted propagule** rolls the same chance without the light check (its own random
//!   tick) and advances the same way; a **hanging** one grows `age` by one (flags 2) until 4.
//! * **Bone meal** (D34, package BM; [`is_valid_bonemeal_target`], [`is_bonemeal_success`],
//!   [`perform_bonemeal`]): the same stages, the tree drawn from the level random. Azaleas
//!   ([`azalea_valid`]) grow the azalea tree the same way.
//!
//! `TreeGrower.growTree`: with a 2×2 tree list, a draw from it and, when the sapling is part of
//! a 2×2 square of its block, the four saplings removed (their fluid's block, flags 818), the
//! tree placed at the square's north-west corner and, if it fails, the saplings put back
//! (flags 260). Otherwise a draw from the flower-tree list when a flower stands within 2
//! blocks (1 vertically) and the grower has one (oak, birch and cherry: the bee variants),
//! else from the single-tree list; then the sapling is removed, the tree placed at it and the
//! sapling put back if it failed. The features themselves come from the
//! [`FeaturePlacer`](crate::world::features::FeaturePlacer) port.

use plank_types::BlockPos;

use crate::blocks::families::state::{get_bool, get_int, in_tag, name, same_block, with_int};
use crate::loot::random::RandomSource;
use crate::world::BlockWorld;
use crate::world::features::{FeatureRandom, weighted};
use crate::world::flags::UpdateFlags;
use crate::world::light::max_local_raw_brightness;
use crate::world::random::SimpleRandom;
use crate::world::tree_capture::with_capture;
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
            advance_tree(world, state, pos, FeatureRandom::Tick(random));
        }
        return;
    }
    let above = relative(pos, Direction::Up);
    if max_local_raw_brightness(world.as_dyn(), above) >= MIN_LIGHT
        && random.next_float() < GROWTH_CHANCE
    {
        advance_tree(world, state, pos, FeatureRandom::Tick(random));
    }
}

/// `SaplingBlock.advanceTree` (Paper's form): stage 0 → 1 invisibly; at stage 1 the tree
/// grower under the tree capture (bone meal's when it is already on, otherwise its own,
/// replayed at once). Returns whether the stage advanced.
pub fn advance_tree(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    mut random: FeatureRandom<'_>,
) -> bool {
    if get_int(state, "stage") == Some(0) {
        world.set_block_default(pos, with_int(state, "stage", 1), UpdateFlags::NONE);
        return true;
    }
    with_capture(world, pos, |world| {
        grow_tree(world, state, pos, random.reborrow())
    });
    false
}

// --- Bone meal (M9b design D34; package BM) ----------------------------------------------

/// Bone meal's success roll on saplings, planted propagules and azaleas: `next_float()` of the
/// level random below this (`SaplingBlock.isBonemealSuccess`, compared in `double`).
const BONEMEAL_SUCCESS: f64 = 0.45;
/// `TreeGrower.removeSapling`'s flags (818): clients, known shape, no drops, no block entity
/// side effects, no `onPlace`.
const REMOVE_SAPLING_FLAGS: UpdateFlags = UpdateFlags(818);

/// Weighted configured features (`WeightedList<ResourceKey<Feature>>`).
type Features = &'static [(&'static str, i32)];

/// A `TreeGrower`: its three feature lists and the trunk base height of its shortest tree
/// (`worldgen/feature/<tree>.json` of the vanilla data).
#[derive(Debug, Clone, Copy)]
pub struct Grower {
    /// The single trees.
    trees: Features,
    /// The 2×2 trees.
    mega: Features,
    /// The trees grown with a flower nearby (bee variants).
    flowers: Features,
    /// `getMinimumHeight`: the shortest tree's trunk base height (`None` without one).
    min_height: Option<i32>,
}

/// `TreeGrower.AZALEA`.
pub const AZALEA: Grower = Grower {
    trees: &[("minecraft:azalea_tree", 1)],
    mega: &[],
    flowers: &[],
    min_height: Some(4),
};

/// The tree grower of a sapling, a mangrove propagule or an azalea.
pub fn grower(state: u16) -> Option<Grower> {
    let (trees, mega, flowers, min_height): (Features, Features, Features, Option<i32>) =
        match name(state) {
            "minecraft:oak_sapling" => (
                &[("minecraft:oak", 9), ("minecraft:fancy_oak", 1)],
                &[],
                &[
                    ("minecraft:oak_bees_005", 9),
                    ("minecraft:fancy_oak_bees_005", 1),
                ],
                Some(4),
            ),
            "minecraft:spruce_sapling" => (
                &[("minecraft:spruce", 1)],
                &[("minecraft:mega_spruce", 1), ("minecraft:mega_pine", 1)],
                &[],
                Some(5),
            ),
            "minecraft:birch_sapling" => (
                &[("minecraft:birch", 1)],
                &[],
                &[("minecraft:birch_bees_005", 1)],
                Some(5),
            ),
            "minecraft:jungle_sapling" => (
                &[("minecraft:jungle_tree_no_vine", 1)],
                &[("minecraft:mega_jungle_tree", 1)],
                &[],
                Some(4),
            ),
            "minecraft:acacia_sapling" => (&[("minecraft:acacia", 1)], &[], &[], Some(5)),
            "minecraft:cherry_sapling" => (
                &[("minecraft:cherry", 1)],
                &[],
                &[("minecraft:cherry_bees_005", 1)],
                Some(7),
            ),
            "minecraft:dark_oak_sapling" => (&[], &[("minecraft:dark_oak", 1)], &[], None),
            "minecraft:pale_oak_sapling" => {
                (&[], &[("minecraft:pale_oak_bonemeal", 1)], &[], None)
            }
            "minecraft:poplar_sapling" => (
                &[
                    ("minecraft:red_poplar", 1),
                    ("minecraft:orange_poplar", 1),
                    ("minecraft:yellow_poplar", 1),
                ],
                &[],
                &[],
                Some(7),
            ),
            PROPAGULE => (
                &[("minecraft:mangrove", 15), ("minecraft:tall_mangrove", 85)],
                &[],
                &[],
                Some(2),
            ),
            "minecraft:azalea" | "minecraft:flowering_azalea" => return Some(AZALEA),
            _ => return None,
        };
    Some(Grower {
        trees,
        mega,
        flowers,
        min_height,
    })
}

impl Grower {
    /// `getMinimumHeight`.
    pub const fn min_height(&self) -> Option<i32> {
        self.min_height
    }

    /// `getConfiguredFeature(random, hasFlowers)`.
    fn single(
        &self,
        world: &mut dyn BlockWorld,
        random: &mut FeatureRandom<'_>,
        flowers: bool,
    ) -> Option<&'static str> {
        let list = if flowers && !self.flowers.is_empty() {
            self.flowers
        } else {
            self.trees
        };
        random.with(world, |random| weighted(list, random))
    }

    /// `getConfiguredMegaFeature(random)`.
    fn mega(
        &self,
        world: &mut dyn BlockWorld,
        random: &mut FeatureRandom<'_>,
    ) -> Option<&'static str> {
        random.with(world, |random| weighted(self.mega, random))
    }
}

/// `TreeGrower.hasFlowers`: a block of `#flowers` in the box from (−2, −1, −2) to (2, 1, 2).
fn has_flowers(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    (-2..=2).any(|dx| {
        (-1..=1).any(|dy| {
            (-2..=2).any(|dz| {
                let at = BlockPos::new(pos.x + dx, pos.y + dy, pos.z + dz);
                in_tag(world.state(at), "minecraft:flowers")
            })
        })
    })
}

/// The four cells of a 2×2 square with their states.
type Square = [(BlockPos, u16); 4];

/// `TreeGrower.findTwoByTwoSaplingPos`: the first 2×2 square of the same block that holds
/// `pos` (offsets 0 and −1 on x, then z): its north-west offset and its four cells with their
/// states.
fn two_by_two(
    world: &dyn BlockWorld,
    state: u16,
    pos: BlockPos,
) -> Option<(i32, i32, Square)> {
    for dx in [0, -1] {
        for dz in [0, -1] {
            let cells = [(dx, dz), (dx + 1, dz), (dx, dz + 1), (dx + 1, dz + 1)].map(|(x, z)| {
                let cell = BlockPos::new(pos.x + x, pos.y, pos.z + z);
                (cell, world.state(cell))
            });
            if cells.iter().all(|(_, cell)| same_block(*cell, state)) {
                return Some((dx, dz, cells));
            }
        }
    }
    None
}

/// `TreeGrower.removeSapling`: the sapling's fluid block, flags 818.
fn remove_sapling(world: &mut dyn BlockWorld, pos: BlockPos) {
    let emptied = fluid_block(world.state(pos));
    world.set_block_default(pos, emptied, REMOVE_SAPLING_FLAGS);
}

/// `TreeGrower.growTree` of the grower of `state` at `pos` (see the module documentation):
/// whether a tree grew.
pub fn grow_tree(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    mut random: FeatureRandom<'_>,
) -> bool {
    let Some(grower) = grower(state) else {
        return false;
    };
    let placer = std::sync::Arc::clone(&world.context().features);
    if let Some(feature) = grower.mega(world, &mut random)
        && let Some((dx, dz, cells)) = two_by_two(world.as_dyn(), state, pos)
    {
        for (cell, _) in cells {
            remove_sapling(world, cell);
        }
        let origin = BlockPos::new(pos.x + dx, pos.y, pos.z + dz);
        if placer.place_configured(world, feature, origin, random.reborrow()) {
            return true;
        }
        for (cell, original) in cells {
            world.set_block_default(cell, original, UpdateFlags::NONE);
        }
        return false;
    }
    let flowers = has_flowers(world.as_dyn(), pos);
    let Some(feature) = grower.single(world, &mut random, flowers) else {
        return false;
    };
    remove_sapling(world, pos);
    if placer.place_configured(world, feature, pos, random.reborrow()) {
        return true;
    }
    world.set_block_default(pos, state, UpdateFlags::NONE);
    false
}

/// `TreeGrower.canGrow`: draws from the level random for the single-tree list (the flower
/// list with a flower nearby), then the 2×2 list; a grower with only 2×2 trees (dark oak, pale
/// oak) needs a 2×2 square of its block.
fn can_grow(world: &mut dyn BlockWorld, grower: Grower, state: u16, pos: BlockPos) -> bool {
    let flowers = has_flowers(world.as_dyn(), pos);
    let mut random = FeatureRandom::Level;
    let single = grower.single(world, &mut random, flowers);
    let mega = grower.mega(world, &mut random);
    !(single.is_none() && mega.is_some() && two_by_two(world.as_dyn(), state, pos).is_none())
}

/// `isValidBonemealTarget` of saplings and mangrove propagules. A hanging propagule below age 4
/// and a planted one always are. A sapling: `TreeGrower.canGrow`, then the shortest tree's
/// trunk base height above the sapling inside the build height.
pub fn is_valid_bonemeal_target(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    if name(state) == PROPAGULE {
        let age = get_int(state, "age").unwrap_or(PROPAGULE_MAX_AGE);
        return !get_bool(state, "hanging") || age < PROPAGULE_MAX_AGE;
    }
    let Some(grower) = grower(state) else {
        return false;
    };
    if !can_grow(world, grower, state, pos) {
        return false;
    }
    let top = pos.y + grower.min_height.unwrap_or(0);
    (world.min_y()..world.min_y() + world.height()).contains(&top)
}

/// `AzaleaBlock.isValidBonemealTarget`: the azalea tree's trunk base height plus two above
/// the azalea inside the build height, and no fluid above it.
pub fn azalea_valid(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    let top = pos.y + AZALEA.min_height.unwrap_or(0) + 2;
    let above = world.state(relative(pos, Direction::Up));
    (world.min_y()..world.min_y() + world.height()).contains(&top)
        && plank_data::physics::state(above)
            .is_none_or(|above| above.fluid == plank_data::physics::Fluid::Empty)
}

/// `isBonemealSuccess`: a hanging propagule always (it is below age 4 when valid), otherwise
/// `next_float() < 0.45` of the level random (azaleas too).
pub fn is_bonemeal_success(world: &mut dyn BlockWorld, state: u16) -> bool {
    if name(state) == PROPAGULE && get_bool(state, "hanging") {
        return get_int(state, "age").is_some_and(|age| age < PROPAGULE_MAX_AGE);
    }
    f64::from(world.context().random.next_float()) < BONEMEAL_SUCCESS
}

/// `performBonemeal` (design D13): a hanging propagule grows `age` by one (flags 2); a sapling
/// or a planted propagule advances its stage or grows its tree ([`advance_tree`]) from the
/// level random; an azalea grows the azalea tree.
pub fn perform_bonemeal(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    if name(state) == PROPAGULE && get_bool(state, "hanging") {
        if let Some(age) = get_int(state, "age").filter(|age| *age < PROPAGULE_MAX_AGE) {
            world.set_block_default(pos, with_int(state, "age", age + 1), UpdateFlags::CLIENTS);
        }
        return;
    }
    if matches!(
        name(state),
        "minecraft:azalea" | "minecraft:flowering_azalea"
    ) {
        grow_tree(world, state, pos, FeatureRandom::Level);
        return;
    }
    advance_tree(world, state, pos, FeatureRandom::Level);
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
