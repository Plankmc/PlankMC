//! Crops, stems, nether wart and cocoa (design D11; package CR, GR §1.3): growth by random
//! tick with Paper's growth rolls (`next_float() < modifier / (100 · N)`, D2), the raw light
//! read without darkening (at least 9), beetroot's skipped third, torchflower age 2 becoming
//! the flower, the pitcher crop's lower half, a mature stem placing its fruit on a random side
//! and becoming the attached stem facing it, nether wart, and cocoa with the level random.
//!
//! **Growth speed** ([`growth_speed`], `CropBlock.getGrowthSpeed`, for the crop's block at
//! its position): 1, plus for each of the nine blocks of the 3×3 square below 1 when it is in
//! `#grows_crops` (3 with a moisture above 0), the eight off-centre ones counting a quarter;
//! halved when the same block stands both on the west–east axis and on the north–south axis
//! next to the crop, or otherwise on any diagonal. All in `float`.
//!
//! **Growth rolls.** Vanilla's `nextInt(⌊25 / speed⌋ + 1) == 0` is Spigot's
//! `nextFloat() < modifier / (100 · N)` in Paper, with the modifiers at their default 100
//! ([`GROWTH_MODIFIER`]): crops and stems take N = `⌊25 / speed + 1⌋` ([`growth_chance`]), the
//! pitcher crop N = `⌊25 / speed⌋ + 1` ([`pitcher_growth_chance`]), both compared in `double`;
//! nether wart N = 10 and cocoa N = 5 in `float` ([`float_chance`]). Every roll draws from the
//! random-tick random the loop passes ([`SimpleRandom`]) except cocoa's, which draws from the
//! level random ([`crate::world::WorldContext::random`], D10).
//!
//! Per class:
//! * **crops** (wheat, carrots, potatoes): with raw light (no darkening, D5) of at least 9 and
//!   an age below the maximum (7), the roll, then age + 1 with flags 2;
//! * **beetroots and torchflower crops**: first `nextInt(3)`; on 0 nothing more, else the crop
//!   tick (maximum ages 3 and 2); torchflower age 2 is the `torchflower` block;
//! * **pitcher crops**: only the lower half ticks; the roll (no light check before it), then,
//!   when the crop is below age 4, has raw light of at least 8, the half above is inside the
//!   build height and (from age 3) air or pitcher crop: the lower half at age + 1 with flags 2
//!   and, from age 3, the upper half with the same age (`setBlockAndUpdate`);
//! * **stems** (pumpkin, melon): with raw light of at least 9, the roll; below age 7 age + 1
//!   with flags 2; at 7 a side from `nextInt(4)` over north, east, south, west, and when that
//!   spot is air on a block of the fruit's support tag, the fruit (`setBlockAndUpdate`), then
//!   the attached stem facing it (`setBlockAndUpdate`);
//! * **nether wart**: below age 3, the 1/10 roll, age + 1 with flags 2 (no light);
//! * **cocoa**: the 1/5 roll from the level random, then below age 2 age + 1 with flags 2.
//!
//! Survival (light and soil) is the families' (FA) and is not checked here: darkness alone
//! never removes a crop.

use plank_data::physics;
use plank_types::BlockPos;

use crate::blocks::families::plants::has_crop_light;
use crate::blocks::families::state::{
    self, default_of, get, get_int, in_static_tag, in_tag, is_air, same_block, with, with_dir,
    with_int,
};
use crate::loot::random::RandomSource;
use crate::world::flags::UpdateFlags;
use crate::world::light::raw_brightness;
use crate::world::random::SimpleRandom;
use crate::world::{BlockWorld, Direction, relative};

/// Spigot's growth modifiers at their default, 100 (design D2): `growth.wheat-modifier`,
/// `growth.carrot-modifier`, `growth.potato-modifier`, `growth.beetroot-modifier`,
/// `growth.torchflower-modifier`, `growth.pitcherplant-modifier`, `growth.pumpkin-modifier`,
/// `growth.melon-modifier`, `growth.netherwart-modifier`, `growth.cocoa-modifier` and
/// `growth.sweetberry-modifier`.
pub const GROWTH_MODIFIER: i32 = 100;
/// The raw light (no darkening) crops, stems and sweet berry bushes need to grow.
pub const GROWTH_LIGHT: i32 = 9;
/// The maximum age of wheat, carrots and potatoes (`CropBlock.MAX_AGE`), and of stems.
pub const CROP_MAX_AGE: i32 = 7;
/// The maximum age of beetroots (`BeetrootBlock.MAX_AGE`).
pub const BEETROOT_MAX_AGE: i32 = 3;
/// The maximum age of torchflower crops (`TorchflowerCropBlock.getMaxAge`): age 2 is the
/// `torchflower` block.
pub const TORCHFLOWER_MAX_AGE: i32 = 2;
/// The maximum age of pitcher crops (`PitcherCropBlock.MAX_AGE`).
pub const PITCHER_MAX_AGE: i32 = 4;
/// From this age a pitcher crop has its upper half.
pub const PITCHER_DOUBLE_AGE: i32 = 3;
/// The maximum age of nether wart.
pub const NETHER_WART_MAX_AGE: i32 = 3;
/// The maximum age of cocoa.
pub const COCOA_MAX_AGE: i32 = 2;
/// Nether wart grows on one random tick in this many.
const NETHER_WART_ODDS: f32 = 10.0;
/// Cocoa grows on one random tick in this many.
const COCOA_ODDS: f32 = 5.0;
/// Beetroots and torchflower crops skip the crop tick on one random tick in this many.
const SKIP_ODDS: i32 = 3;

/// `Direction.Plane.HORIZONTAL` in iteration order: north, east, south, west.
pub const PLANE: [Direction; 4] = [
    Direction::North,
    Direction::East,
    Direction::South,
    Direction::West,
];

/// A stem's fruit, attached stem and the tag the fruit needs below it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StemKind {
    /// The fruit block.
    pub fruit: &'static str,
    /// The attached stem block.
    pub attached: &'static str,
    /// The tag the block below the fruit's spot must be in.
    pub fruit_support: &'static str,
}

/// The stem kind of a stem state; `None` for other blocks.
pub fn stem_kind(state: u16) -> Option<StemKind> {
    match state::name(state) {
        "minecraft:pumpkin_stem" => Some(StemKind {
            fruit: "minecraft:pumpkin",
            attached: "minecraft:attached_pumpkin_stem",
            fruit_support: "minecraft:supports_pumpkin_stem_fruit",
        }),
        "minecraft:melon_stem" => Some(StemKind {
            fruit: "minecraft:melon",
            attached: "minecraft:attached_melon_stem",
            fruit_support: "minecraft:supports_melon_stem_fruit",
        }),
        _ => None,
    }
}

/// The probe class of the block of `state` (`""` for unknown states).
fn class(state: u16) -> &'static str {
    physics::block_of_state(state).map_or("", |block| block.class)
}

/// The `age` property (0 when absent).
fn age(state: u16) -> i32 {
    get_int(state, "age").unwrap_or(0)
}

/// The random tick of crops (every `CropBlock` class, pitcher crops included), stems, nether
/// wart and cocoa; see the module documentation.
pub fn random_tick(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    random: &mut SimpleRandom,
) {
    match class(state) {
        "CropBlock" | "CarrotBlock" | "PotatoBlock" => crop_tick(world, state, pos, random),
        "BeetrootBlock" | "TorchflowerCropBlock" => {
            if random.next_int_bounded(SKIP_ODDS) != 0 {
                crop_tick(world, state, pos, random);
            }
        }
        "PitcherCropBlock" => pitcher_tick(world, state, pos, random),
        "StemBlock" => stem_tick(world, state, pos, random),
        "NetherWartBlock" => nether_wart_tick(world, state, pos, random),
        "CocoaBlock" => cocoa_tick(world, state, pos),
        _ => {}
    }
}

/// `CropBlock.getGrowthSpeed(state's block, level, pos)`; see the module documentation.
pub fn growth_speed(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> f32 {
    let mut speed = 1.0_f32;
    for dx in -1..=1 {
        for dz in -1..=1 {
            let soil = world.state(BlockPos::new(pos.x + dx, pos.y - 1, pos.z + dz));
            let mut block_speed = 0.0_f32;
            if in_static_tag(soil, "minecraft:grows_crops") {
                block_speed = if get_int(soil, "moisture").unwrap_or(0) > 0 {
                    3.0
                } else {
                    1.0
                };
            }
            if dx != 0 || dz != 0 {
                block_speed /= 4.0;
            }
            speed += block_speed;
        }
    }
    let same = |dx: i32, dz: i32| {
        same_block(
            world.state(BlockPos::new(pos.x + dx, pos.y, pos.z + dz)),
            state,
        )
    };
    let horizontal = same(-1, 0) || same(1, 0);
    let vertical = same(0, -1) || same(0, 1);
    let diagonal = || same(-1, -1) || same(1, -1) || same(1, 1) || same(-1, 1);
    if (horizontal && vertical) || diagonal() {
        speed /= 2.0;
    }
    speed
}

/// The chance of a crop or stem growth roll at `speed` (Paper's
/// `modifier / (100.0F * Math.floor(25.0F / speed + 1))`, in `double`).
pub fn growth_chance(speed: f32) -> f64 {
    let odds = f64::from(25.0_f32 / speed + 1.0).floor();
    f64::from(GROWTH_MODIFIER) / (100.0 * odds)
}

/// The chance of a pitcher crop's growth roll at `speed` (Paper's
/// `modifier / (100.0F * (Math.floor(25.0F / speed) + 1))`, in `double`).
pub fn pitcher_growth_chance(speed: f32) -> f64 {
    let odds = f64::from(25.0_f32 / speed).floor() + 1.0;
    f64::from(GROWTH_MODIFIER) / (100.0 * odds)
}

/// The chance of a `float` growth roll that succeeds one time in `odds` (Paper's
/// `modifier / (100.0F * odds)`).
pub fn float_chance(odds: f32) -> f32 {
    // The modifier is 100: exact in a float.
    #[allow(clippy::cast_precision_loss)]
    let modifier = GROWTH_MODIFIER as f32;
    modifier / (100.0 * odds)
}

/// A roll that succeeds with `chance`, compared in `double` (`nextFloat()` widened).
fn roll_double(random: &mut dyn RandomSource, chance: f64) -> bool {
    f64::from(random.next_float()) < chance
}

/// The maximum age of a crop of `class` (`getMaxAge`).
pub(crate) fn crop_max_age(class: &str) -> i32 {
    match class {
        "BeetrootBlock" => BEETROOT_MAX_AGE,
        "TorchflowerCropBlock" => TORCHFLOWER_MAX_AGE,
        _ => CROP_MAX_AGE,
    }
}

/// `getStateForAge(age)`: the crop's default state with `age`; torchflower crops become the
/// `torchflower` block at age 2.
pub fn crop_state_for_age(state: u16, age: i32) -> u16 {
    if class(state) == "TorchflowerCropBlock" && age >= TORCHFLOWER_MAX_AGE {
        return plank_data::default_state!("minecraft:torchflower").unwrap_or(state);
    }
    with_int(state::default_state(state), "age", age)
}

/// `CropBlock.randomTick`.
fn crop_tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos, random: &mut SimpleRandom) {
    if raw_brightness(world.as_dyn(), pos, 0) < GROWTH_LIGHT {
        return;
    }
    let age = age(state);
    if age >= crop_max_age(class(state)) {
        return;
    }
    let speed = growth_speed(world.as_dyn(), state, pos);
    if roll_double(random, growth_chance(speed)) {
        world.set_block_default(
            pos,
            crop_state_for_age(state, age + 1),
            UpdateFlags::CLIENTS,
        );
    }
}

/// `PitcherCropBlock.randomTick` (only the lower half randomly ticks).
fn pitcher_tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos, random: &mut SimpleRandom) {
    if get(state, "half") != Some("lower") {
        return;
    }
    let speed = growth_speed(world.as_dyn(), state, pos);
    if !roll_double(random, pitcher_growth_chance(speed)) {
        return;
    }
    pitcher_grow(world, state, pos, 1);
}

/// `PitcherCropBlock.grow`: the lower half `state` at `pos` grows by `increase` (at most to
/// age 4) when it can, with flags 2, and from age 3 writes its upper half
/// (`setBlockAndUpdate`).
fn pitcher_grow(world: &mut dyn BlockWorld, state: u16, pos: BlockPos, increase: i32) {
    let new_age = (age(state) + increase).min(PITCHER_MAX_AGE);
    if !pitcher_can_grow(world.as_dyn(), state, pos, new_age) {
        return;
    }
    let lower = with_int(state, "age", new_age);
    world.set_block_default(pos, lower, UpdateFlags::CLIENTS);
    if new_age >= PITCHER_DOUBLE_AGE {
        let above = relative(pos, Direction::Up);
        world.set_block_default(above, with(lower, "half", "upper"), UpdateFlags::ALL);
    }
}

/// `PitcherCropBlock.canGrow` for the lower half `state` at `pos` growing to `new_age`.
fn pitcher_can_grow(world: &dyn BlockWorld, state: u16, pos: BlockPos, new_age: i32) -> bool {
    let above = relative(pos, Direction::Up);
    let inside = (world.min_y()..world.min_y() + world.height()).contains(&above.y);
    age(state) < PITCHER_MAX_AGE
        && has_crop_light(world, pos)
        && inside
        && (new_age < PITCHER_DOUBLE_AGE || {
            let into = world.state(above);
            is_air(into) || same_block(into, state)
        })
}

/// `StemBlock.randomTick` (also run by bone meal on a stem reaching age 7, with the level
/// random).
fn stem_tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos, random: &mut dyn RandomSource) {
    if raw_brightness(world.as_dyn(), pos, 0) < GROWTH_LIGHT {
        return;
    }
    let speed = growth_speed(world.as_dyn(), state, pos);
    if !roll_double(random, growth_chance(speed)) {
        return;
    }
    let age = age(state);
    if age < CROP_MAX_AGE {
        world.set_block_default(pos, with_int(state, "age", age + 1), UpdateFlags::CLIENTS);
        return;
    }
    // `nextInt(4)` is in 0..4.
    #[allow(clippy::cast_sign_loss)]
    let direction = PLANE[random.next_int_bounded(4) as usize];
    let target = relative(pos, direction);
    let below = world.state(relative(target, Direction::Down));
    let Some(kind) = stem_kind(state) else {
        return;
    };
    if !is_air(world.state(target)) || !in_tag(below, kind.fruit_support) {
        return;
    }
    let (Some(fruit), Some(attached)) = (default_of(kind.fruit), default_of(kind.attached)) else {
        return;
    };
    world.set_block_default(target, fruit, UpdateFlags::ALL);
    world.set_block_default(
        pos,
        with_dir(attached, "facing", direction),
        UpdateFlags::ALL,
    );
}

/// `NetherWartBlock.randomTick`.
fn nether_wart_tick(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    random: &mut SimpleRandom,
) {
    let age = age(state);
    if age < NETHER_WART_MAX_AGE && random.next_float() < float_chance(NETHER_WART_ODDS) {
        world.set_block_default(pos, with_int(state, "age", age + 1), UpdateFlags::CLIENTS);
    }
}

/// `CocoaBlock.randomTick`: the roll draws from the level random, not the random tick's.
fn cocoa_tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    if world.context().random.next_float() >= float_chance(COCOA_ODDS) {
        return;
    }
    let age = age(state);
    if age < COCOA_MAX_AGE {
        world.set_block_default(pos, with_int(state, "age", age + 1), UpdateFlags::CLIENTS);
    }
}

// --- Bone meal (M9b design D34; package BM) ----------------------------------------------

/// `isValidBonemealTarget` of crops, stems, pitcher crops and cocoa (every one succeeds):
/// a crop below its maximum age, a stem below 7, cocoa below 2, and a pitcher crop whose
/// lower half (itself or the block below) could grow one age now.
pub fn is_valid_bonemeal_target(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    match class(state) {
        class @ ("CropBlock"
        | "CarrotBlock"
        | "PotatoBlock"
        | "BeetrootBlock"
        | "TorchflowerCropBlock") => age(state) < crop_max_age(class),
        "StemBlock" => age(state) != CROP_MAX_AGE,
        "PitcherCropBlock" => {
            pitcher_lower_half(world, state, pos).is_some_and(|(lower_pos, lower)| {
                pitcher_can_grow(world, lower, lower_pos, age(lower) + 1)
            })
        }
        "CocoaBlock" => age(state) < COCOA_MAX_AGE,
        _ => false,
    }
}

/// `performBonemeal` of crops, stems, pitcher crops and cocoa, drawing from the level random:
/// * a crop grows by `Mth.nextInt(2, 5)` (a beetroot by a third of it, rounded down, so
///   possibly 0; a torchflower crop by 1 without a draw), capped at its maximum age, flags 2
///   (torchflower age 2 is the flower);
/// * a stem grows by `Mth.nextInt(2, 5)` up to 7 with flags 2 and, at 7, runs its random tick
///   with the level random (light, growth roll, then the fruit on a random side);
/// * a pitcher crop's lower half grows one age as in its random tick (no roll);
/// * cocoa grows one age, flags 2.
pub fn perform_bonemeal(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    match class(state) {
        class @ ("CropBlock"
        | "CarrotBlock"
        | "PotatoBlock"
        | "BeetrootBlock"
        | "TorchflowerCropBlock") => {
            let increase = match class {
                "TorchflowerCropBlock" => 1,
                "BeetrootBlock" => world.context().random.next_int_in_range(2, 5) / 3,
                _ => world.context().random.next_int_in_range(2, 5),
            };
            let grown = (age(state) + increase).min(crop_max_age(class));
            world.set_block_default(pos, crop_state_for_age(state, grown), UpdateFlags::CLIENTS);
        }
        "StemBlock" => {
            let increase = world.context().random.next_int_in_range(2, 5);
            let grown_age = (age(state) + increase).min(CROP_MAX_AGE);
            let grown = with_int(state, "age", grown_age);
            world.set_block_default(pos, grown, UpdateFlags::CLIENTS);
            if grown_age == CROP_MAX_AGE {
                // The tick draws from the level random; nothing else draws from it meanwhile
                // (bone meal's writes are captured, so they run no block behaviour).
                let mut random = world.context_ref().random.clone();
                stem_tick(world, grown, pos, &mut random);
                world.context().random = random;
            }
        }
        "PitcherCropBlock" => {
            if let Some((lower_pos, lower)) = pitcher_lower_half(world.as_dyn(), state, pos) {
                pitcher_grow(world, lower, lower_pos, 1);
            }
        }
        "CocoaBlock" => {
            world.set_block_default(
                pos,
                with_int(state, "age", age(state) + 1),
                UpdateFlags::CLIENTS,
            );
        }
        _ => {}
    }
}

/// `PitcherCropBlock.getLowerHalf`: the pitcher crop's lower half, `state` itself or the
/// block below.
fn pitcher_lower_half(
    world: &dyn BlockWorld,
    state: u16,
    pos: BlockPos,
) -> Option<(BlockPos, u16)> {
    let is_lower =
        |state: u16| class(state) == "PitcherCropBlock" && get(state, "half") == Some("lower");
    if is_lower(state) {
        return Some((pos, state));
    }
    let below = relative(pos, Direction::Down);
    let below_state = world.state(below);
    is_lower(below_state).then_some((below, below_state))
}

#[cfg(test)]
mod tests {
    //! Crops, stems, wart and cocoa on [`MemoryWorld`]. The rolls draw from seeded randoms:
    //! the tests replay the expected draws on a copy, or count outcomes over many random
    //! ticks against the chance within 5σ.

    use plank_data::blocks::{block, default_state};

    use super::*;
    use crate::loot::random::LegacyRandom;
    use crate::world::memory::MemoryWorld;

    fn s(name: &str) -> u16 {
        default_state(&format!("minecraft:{name}")).unwrap()
    }

    fn sw(name: &str, properties: &[(&str, &str)]) -> u16 {
        block(&format!("minecraft:{name}"))
            .unwrap()
            .state_with(properties)
            .unwrap()
    }

    const fn p(x: i32, y: i32, z: i32) -> BlockPos {
        BlockPos::new(x, y, z)
    }

    /// The crop's position in most tests (chunk-local 8, 8).
    const C: BlockPos = p(8, 64, 8);

    fn farmland(moisture: i32) -> u16 {
        with_int(s("farmland"), "moisture", moisture)
    }

    fn aged(name: &str, age: i32) -> u16 {
        with_int(s(name), "age", age)
    }

    fn pitcher(half: &str, age: i32) -> u16 {
        sw("pitcher_crop", &[("half", half), ("age", &age.to_string())])
    }

    /// Farmland with `moisture` under the 3×3 square centred below `pos`.
    fn soil(world: &mut MemoryWorld, pos: BlockPos, moisture: i32) {
        for dx in -1..=1 {
            for dz in -1..=1 {
                world.put(p(pos.x + dx, pos.y - 1, pos.z + dz), farmland(moisture));
            }
        }
    }

    /// Whether `count` successes in `n` trials agree with probability `p` within 5σ.
    fn within_5_sigma(count: u32, n: u32, p: f64) -> bool {
        let expected = f64::from(n) * p;
        let sigma = (f64::from(n) * p * (1.0 - p)).sqrt();
        (f64::from(count) - expected).abs() <= 5.0 * sigma
    }

    /// `n` random ticks of the block at `pos`, each from `state` (put back after every
    /// tick): how many changed it.
    fn changes(world: &mut MemoryWorld, pos: BlockPos, state: u16, n: u32, seed: i64) -> u32 {
        let mut random = SimpleRandom::new(seed);
        let mut count = 0;
        for _ in 0..n {
            world.put(pos, state);
            random_tick(world, state, pos, &mut random);
            if world.state(pos) != state {
                count += 1;
            }
        }
        world.put(pos, state);
        count
    }

    /// Random ticks of the block at `pos` until it changes (at most `limit`).
    fn tick_until_change(world: &mut MemoryWorld, pos: BlockPos, seed: i64, limit: u32) -> bool {
        let mut random = SimpleRandom::new(seed);
        let before = world.state(pos);
        for _ in 0..limit {
            let state = world.state(pos);
            random_tick(world, state, pos, &mut random);
            if world.state(pos) != before {
                return true;
            }
        }
        false
    }

    /// Builds a layout around a crop at `C`: `soil` is the 3×3 square below (rows north to
    /// south, columns west to east; `w` wet farmland, `d` dry farmland, `x` dirt, `.` air),
    /// `around` the 3×3 square at the crop's level (`W` wheat, `c` carrots; the centre is the
    /// crop itself).
    fn layout(world: &mut MemoryWorld, soil: &str, around: &str) {
        let cells = |grid: &str| -> Vec<(i32, i32, char)> {
            (-1..=1)
                .zip(grid.split(' '))
                .flat_map(|(dz, row)| (-1..=1).zip(row.chars()).map(move |(dx, c)| (dx, dz, c)))
                .collect()
        };
        for (dx, dz, c) in cells(soil) {
            let below = match c {
                'w' => farmland(7),
                'd' => farmland(0),
                'x' => s("dirt"),
                _ => 0,
            };
            world.put(p(C.x + dx, C.y - 1, C.z + dz), below);
        }
        for (dx, dz, c) in cells(around) {
            let crop = match c {
                'W' => s("wheat"),
                'c' => s("carrots"),
                _ => 0,
            };
            world.put(p(C.x + dx, C.y, C.z + dz), crop);
        }
    }

    /// Fourteen hand-computed layouts around a wheat crop: the speed and the N of its roll.
    #[test]
    #[allow(clippy::float_cmp, reason = "speeds are exact sums of quarters")]
    fn growth_speed_layouts() {
        // (layout, soil, around, speed, N); see `layout`.
        let cases = [
            ("dry farmland alone", "... .d. ...", "... ... ...", 2.0, 13),
            ("wet farmland alone", "... .w. ...", "... ... ...", 4.0, 7),
            ("dry 3x3, isolated", "ddd ddd ddd", "... ... ...", 4.0, 7),
            ("wet 3x3, isolated", "www www www", "... ... ...", 10.0, 3),
            (
                "wet 3x3, row along x",
                "www www www",
                "... W.W ...",
                10.0,
                3,
            ),
            (
                "wet 3x3, row along z",
                "www www www",
                ".W. ... .W.",
                10.0,
                3,
            ),
            (
                "wet 3x3, west and north",
                "www www www",
                ".W. W.. ...",
                5.0,
                6,
            ),
            (
                "wet 3x3, one diagonal",
                "www www www",
                "..W ... ...",
                5.0,
                6,
            ),
            ("dry field", "ddd ddd ddd", "WWW WWW WWW", 2.0, 13),
            ("wet field", "www www www", "WWW WWW WWW", 5.0, 6),
            (
                "wet centre, dry around",
                "ddd dwd ddd",
                "... ... ...",
                6.0,
                5,
            ),
            (
                "dry centre, wet around",
                "www wdw www",
                "... ... ...",
                8.0,
                4,
            ),
            (
                "wet plus, dirt corners",
                "xwx www xwx",
                "... ... ...",
                7.0,
                4,
            ),
            (
                "wet 3x3, carrots around",
                "www www www",
                "ccc c.c ccc",
                10.0,
                3,
            ),
        ];
        let wheat = s("wheat");
        for (name, soil, around, speed, odds) in cases {
            let mut world = MemoryWorld::new();
            layout(&mut world, soil, around);
            world.put(C, wheat);
            let found = growth_speed(&world, wheat, C);
            assert_eq!(found, speed, "{name}");
            assert_eq!(growth_chance(found), 1.0 / f64::from(odds), "{name}");
        }
        // The neighbours counted are of the crop's own block: carrots amid wheat.
        let mut world = MemoryWorld::new();
        layout(&mut world, "www www www", "WWW WWW WWW");
        world.put(C, s("carrots"));
        assert_eq!(growth_speed(&world, s("carrots"), C), 10.0);
    }

    /// The roll is Paper's `nextFloat() < 1 / N` (`double` for crops, stems and the pitcher
    /// crop; `float` for wart and cocoa), one draw per random tick.
    #[test]
    #[allow(clippy::float_cmp, reason = "exact chances")]
    fn chance_formula_paper_form() {
        for (speed, odds) in [
            (1.0, 26),
            (2.0, 13),
            (2.5, 11),
            (3.0, 9),
            (4.0, 7),
            (5.0, 6),
            (6.0, 5),
            (8.0, 4),
            (10.0, 3),
        ] {
            assert_eq!(growth_chance(speed), 1.0 / f64::from(odds), "speed {speed}");
            assert_eq!(
                pitcher_growth_chance(speed),
                1.0 / f64::from(odds),
                "speed {speed}"
            );
        }
        assert_eq!(float_chance(10.0), 0.1_f32);
        assert_eq!(float_chance(5.0), 0.2_f32);

        // Replay: one float per random tick decides against 1/3 (speed 10), for wheat, a
        // stem and the pitcher crop. One random runs through each loop (the first draws of
        // neighbouring seeds lie close together).
        let mut world = MemoryWorld::new();
        soil(&mut world, C, 7);
        let mut random = SimpleRandom::new(1);
        for state in [s("wheat"), aged("pumpkin_stem", 3), pitcher("lower", 1)] {
            let mut grown = 0;
            for tick in 0..200 {
                world.put(C, state);
                world.put(relative(C, Direction::Up), 0);
                let mut replay = random.clone();
                random_tick(&mut world, state, C, &mut random);
                let grows = f64::from(replay.next_float()) < 1.0 / 3.0;
                assert_eq!(world.state(C) != state, grows, "{state} tick {tick}");
                assert_eq!(random, replay, "{state} tick {tick}");
                grown += u32::from(grows);
            }
            assert!((30..110).contains(&grown), "{state}: {grown}");
        }
    }

    /// Beetroots and torchflower crops first draw `nextInt(3)`: on 0 the tick stops there,
    /// otherwise the crop roll follows.
    #[test]
    fn beetroot_skips_a_third() {
        let mut world = MemoryWorld::new();
        soil(&mut world, C, 7);
        for name in ["beetroots", "torchflower_crop"] {
            let state = s(name);
            let mut skipped = 0;
            let mut random = SimpleRandom::new(1);
            for tick in 0..300 {
                world.put(C, state);
                let mut replay = random.clone();
                random_tick(&mut world, state, C, &mut random);
                let skip = replay.next_int_bounded(3) == 0;
                let grows = !skip && f64::from(replay.next_float()) < 1.0 / 3.0;
                if skip {
                    skipped += 1;
                }
                assert_eq!(world.state(C) != state, grows, "{name} tick {tick}");
                assert_eq!(random, replay, "{name} tick {tick}");
            }
            assert!((60..140).contains(&skipped), "{name}: {skipped}");
        }
        // The rate over many ticks: 2/3 of 1/3.
        let n = 100_000;
        let count = changes(&mut world, C, s("beetroots"), n, 7);
        assert!(within_5_sigma(count, n, 2.0 / 9.0), "{count}");
        // Mature beetroots (age 3) do not grow.
        assert_eq!(changes(&mut world, C, aged("beetroots", 3), 1000, 8), 0);
    }

    /// A torchflower crop grows 0 → 1, then becomes the `torchflower` block (flags 2: the
    /// clients hear of both).
    #[test]
    fn torchflower_becomes_flower() {
        let mut world = MemoryWorld::new();
        soil(&mut world, C, 7);
        let young = s("torchflower_crop");
        let grown = aged("torchflower_crop", 1);
        world.put(C, young);
        assert!(tick_until_change(&mut world, C, 3, 1000));
        assert_eq!(world.state(C), grown);
        assert!(tick_until_change(&mut world, C, 4, 1000));
        assert_eq!(world.state(C), s("torchflower"));
        assert_eq!(world.changed(), [C, C]);
        assert_eq!(crop_state_for_age(young, 2), s("torchflower"));
        assert_eq!(crop_state_for_age(young, 1), grown);
    }

    /// The pitcher crop: only the lower half ticks; from age 3 the upper half is written with
    /// the same age (flags 3); it needs raw light 8 (not 9), room above and the build height.
    #[test]
    fn pitcher_upper_half_from_3() {
        let above = relative(C, Direction::Up);
        let mut world = MemoryWorld::new();
        soil(&mut world, C, 7);

        // 0 → 1, and 2 → 3 with the upper half.
        world.put(C, pitcher("lower", 0));
        assert!(tick_until_change(&mut world, C, 1, 1000));
        assert_eq!(world.state(C), pitcher("lower", 1));
        assert!(is_air(world.state(above)));
        world.put(C, pitcher("lower", 2));
        assert!(tick_until_change(&mut world, C, 2, 1000));
        assert_eq!(world.state(C), pitcher("lower", 3));
        assert_eq!(world.state(above), pitcher("upper", 3));
        assert_eq!(world.changed().last(), Some(&above));
        // 3 → 4 rewrites the upper half.
        assert!(tick_until_change(&mut world, C, 3, 1000));
        assert_eq!(world.state(C), pitcher("lower", 4));
        assert_eq!(world.state(above), pitcher("upper", 4));
        // The upper half never ticks, nor does a mature crop.
        assert_eq!(changes(&mut world, above, pitcher("upper", 3), 500, 4), 0);
        assert_eq!(changes(&mut world, C, pitcher("lower", 4), 500, 5), 0);

        // Blocked above: age 2 cannot grow into stone, age 1 → 2 still can.
        world.put(above, s("stone"));
        assert_eq!(changes(&mut world, C, pitcher("lower", 2), 500, 6), 0);
        assert!(changes(&mut world, C, pitcher("lower", 1), 500, 7) > 0);
        world.put(above, 0);

        // Light: raw 8 is enough, 7 is not (sky light only).
        world.set_sky_light(C, 8);
        assert!(changes(&mut world, C, pitcher("lower", 0), 500, 8) > 0);
        world.set_sky_light(C, 7);
        assert_eq!(changes(&mut world, C, pitcher("lower", 0), 500, 9), 0);
        // The roll is drawn before the light is checked.
        let mut random = SimpleRandom::new(10);
        let mut replay = random.clone();
        world.put(C, pitcher("lower", 0));
        random_tick(&mut world, pitcher("lower", 0), C, &mut random);
        replay.next_float();
        assert_eq!(random, replay);

        // At the top of the build height nothing grows.
        let top = p(8, 319, 8);
        let mut world = MemoryWorld::new();
        soil(&mut world, top, 7);
        assert_eq!(changes(&mut world, top, pitcher("lower", 0), 500, 11), 0);
    }

    /// A stem below 7 ages; at 7 it picks a side with `nextInt(4)` (north, east, south,
    /// west), and when that spot is air on a fruit support it places the fruit and becomes
    /// the attached stem facing it; otherwise nothing changes.
    #[test]
    fn stem_fruit_side_and_attach() {
        let mut world = MemoryWorld::new();
        soil(&mut world, C, 7);
        // The four sides stand on farmland, a fruit support.
        for direction in PLANE {
            let below = relative(relative(C, direction), Direction::Down);
            assert!(in_tag(
                world.state(below),
                "minecraft:supports_pumpkin_stem_fruit"
            ));
        }
        world.put(C, aged("pumpkin_stem", 6));
        assert!(tick_until_change(&mut world, C, 1, 1000));
        assert_eq!(world.state(C), aged("pumpkin_stem", 7));

        let mature = aged("pumpkin_stem", 7);
        let mut seen = [false; 4];
        let mut random = SimpleRandom::new(2);
        for tick in 0..400 {
            world.put(C, mature);
            for direction in PLANE {
                world.put(relative(C, direction), 0);
            }
            let mut replay = random.clone();
            random_tick(&mut world, mature, C, &mut random);
            if f64::from(replay.next_float()) >= 1.0 / 3.0 {
                assert_eq!(world.state(C), mature, "tick {tick}");
                assert_eq!(random, replay, "tick {tick}");
                continue;
            }
            // `nextInt(4)` is in 0..4.
            #[allow(clippy::cast_sign_loss)]
            let side = replay.next_int_bounded(4) as usize;
            let direction = PLANE[side];
            seen[side] = true;
            assert_eq!(world.state(relative(C, direction)), s("pumpkin"));
            assert_eq!(
                world.state(C),
                with_dir(s("attached_pumpkin_stem"), "facing", direction)
            );
            for other in PLANE.into_iter().filter(|d| *d != direction) {
                assert!(is_air(world.state(relative(C, other))));
            }
            assert_eq!(random, replay, "tick {tick}");
        }
        assert_eq!(seen, [true; 4]);

        // A side that is not air, or that stands on a block outside the tag, gets nothing.
        for direction in PLANE {
            world.put(relative(C, direction), s("stone"));
        }
        assert_eq!(changes(&mut world, C, aged("melon_stem", 7), 500, 3), 0);
        for direction in PLANE {
            let side = relative(C, direction);
            world.put(side, 0);
            world.put(relative(side, Direction::Down), s("glass"));
        }
        assert_eq!(changes(&mut world, C, aged("melon_stem", 7), 500, 4), 0);
        // A melon stem places a melon on the one side with soil.
        let east = relative(C, Direction::East);
        world.put(relative(east, Direction::Down), s("dirt"));
        let melon_stem = aged("melon_stem", 7);
        world.put(C, melon_stem);
        let mut ticks = 0;
        while world.state(C) == melon_stem {
            random_tick(&mut world, melon_stem, C, &mut random);
            ticks += 1;
            assert!(ticks < 1000);
        }
        assert_eq!(world.state(east), s("melon"));
        assert_eq!(
            world.state(C),
            with_dir(s("attached_melon_stem"), "facing", Direction::East)
        );
    }

    /// Nether wart grows on 1 in 10 random ticks up to 3 with no light; cocoa on 1 in 5 up to
    /// 2 (flags 2). Sweet berries are [`super::super::berries`]'.
    #[test]
    fn wart_berries_cocoa() {
        let mut world = MemoryWorld::new();
        let pos = p(8, 64, 8);
        world.put(relative(pos, Direction::Down), s("soul_sand"));
        // In the dark.
        world.set_sky_light(pos, 0);
        let wart = s("nether_wart");
        let mut random = SimpleRandom::new(1);
        for tick in 0..200 {
            world.put(pos, wart);
            let mut replay = random.clone();
            random_tick(&mut world, wart, pos, &mut random);
            let grows = replay.next_float() < 0.1_f32;
            assert_eq!(
                world.state(pos) == aged("nether_wart", 1),
                grows,
                "tick {tick}"
            );
            assert_eq!(random, replay, "tick {tick}");
        }
        let n = 100_000;
        let count = changes(&mut world, pos, wart, n, 1);
        assert!(within_5_sigma(count, n, 0.1), "{count}");
        // Mature wart does not draw.
        let mut random = SimpleRandom::new(2);
        let before = random.clone();
        world.put(pos, aged("nether_wart", 3));
        random_tick(&mut world, aged("nether_wart", 3), pos, &mut random);
        assert_eq!(random, before);
        assert_eq!(world.state(pos), aged("nether_wart", 3));

        // Cocoa on a jungle log, facing it.
        world.put(relative(pos, Direction::North), s("jungle_log"));
        let cocoa = with_dir(s("cocoa"), "facing", Direction::North);
        world.context().random = LegacyRandom::new(5);
        let count = changes(&mut world, pos, cocoa, n, 3);
        assert!(within_5_sigma(count, n, 0.2), "{count}");
        world.put(pos, with_int(cocoa, "age", 1));
        assert!(tick_until_change(&mut world, pos, 4, 1000));
        assert_eq!(world.state(pos), with_int(cocoa, "age", 2));
        assert_eq!(world.changed().last(), Some(&pos));
    }

    /// Cocoa draws its roll from the level random: the random tick's random is untouched and
    /// the level random advances by one float (also at the maximum age). Paper's float roll
    /// is not vanilla's `nextInt(5)` on that random.
    #[test]
    fn cocoa_uses_level_random() {
        let mut world = MemoryWorld::new();
        let pos = p(8, 64, 8);
        world.put(relative(pos, Direction::North), s("jungle_log"));
        let cocoa = with_dir(s("cocoa"), "facing", Direction::North);
        let mut vanilla_differs = 0;
        let mut grown = 0;
        world.context().random = LegacyRandom::new(1);
        let mut random = SimpleRandom::new(2);
        for tick in 0..200 {
            world.put(pos, cocoa);
            let mut level_replay = world.context_ref().random.clone();
            let mut vanilla = level_replay.clone();
            let before = random.clone();
            random_tick(&mut world, cocoa, pos, &mut random);
            assert_eq!(random, before, "tick {tick}");
            let grows = level_replay.next_float() < 0.2_f32;
            assert_eq!(world.state(pos) != cocoa, grows, "tick {tick}");
            let mut after = world.context_ref().random.clone();
            assert_eq!(after.next_long(), level_replay.next_long(), "tick {tick}");
            grown += u32::from(grows);
            if (vanilla.next_int_bounded(5) == 0) != grows {
                vanilla_differs += 1;
            }
        }
        assert!((15..70).contains(&grown), "{grown}");
        assert!(vanilla_differs > 0);
        // At age 2 the roll is still drawn, and nothing changes.
        let mature = with_int(cocoa, "age", 2);
        world.put(pos, mature);
        world.context().random = LegacyRandom::new(9);
        let mut level_replay = LegacyRandom::new(9);
        level_replay.next_float();
        random_tick(&mut world, mature, pos, &mut SimpleRandom::new(0));
        assert_eq!(world.state(pos), mature);
        assert_eq!(world.context().random.next_long(), level_replay.next_long());
    }

    /// The growth light is raw light without darkening: 9 grows, 8 does not even draw; block
    /// light counts; the level's sky darkening does not matter.
    #[test]
    fn raw_light_9_without_darkening() {
        for state in [s("wheat"), s("carrots"), s("melon_stem")] {
            let name = state::name(state);
            let mut world = MemoryWorld::new();
            soil(&mut world, C, 7);
            world.put(C, state);
            // Midnight: the darkening is 11.
            world.context().environment.sky_darken = 11;
            let draws = |world: &mut MemoryWorld| {
                let mut random = SimpleRandom::new(1);
                let before = random.clone();
                random_tick(world, state, C, &mut random);
                world.put(C, state);
                random != before
            };
            world.set_sky_light(C, 15);
            assert!(draws(&mut world), "{name}: sky 15");
            world.set_sky_light(C, 9);
            assert!(draws(&mut world), "{name}: sky 9");
            world.set_sky_light(C, 8);
            assert!(!draws(&mut world), "{name}: sky 8");
            world.set_block_light(C, 9);
            assert!(draws(&mut world), "{name}: sky 8, block 9");
            world.set_sky_light(C, 0);
            world.set_block_light(C, 8);
            assert!(!draws(&mut world), "{name}: block 8");
            world.set_sky_light(C, 9);
            world.set_block_light(C, 0);
            assert!(
                changes(&mut world, C, state, 300, 2) > 0,
                "{name} grows at 9"
            );
        }
    }

    /// Mean and variance of `min(cap, X)` for `X ~ Binomial(n, q)`.
    fn capped_binomial(n: u32, q: f64, cap: u32) -> (f64, f64) {
        let mut pmf = (1.0 - q).powf(f64::from(n));
        let (mut mean, mut square, mut below) = (0.0, 0.0, 0.0);
        for k in 0..cap {
            let value = f64::from(k);
            mean += value * pmf;
            square += value * value * pmf;
            below += pmf;
            pmf *= f64::from(n - k) / (value + 1.0) * q / (1.0 - q);
        }
        let top = f64::from(cap);
        mean += top * (1.0 - below);
        square += top * top * (1.0 - below);
        (mean, square - mean * mean)
    }

    /// The rate of crops, stems and the pitcher crop over 10⁵ random ticks of one block
    /// (seeded) against their chance (beetroots, wart, cocoa and berries have theirs in their
    /// own tests), and whole fields through the random-tick loop against
    /// `K · E[min(7, Binomial(T · S, p / 4096))]` (S5's layouts: speed 10 in watered rows,
    /// speed 2 in a dense dry field), all within 5σ.
    #[test]
    #[allow(clippy::float_cmp, reason = "speeds are exact sums of quarters")]
    fn growth_rate_statistics() {
        let n = 100_000;
        // (state, wet soil, chance).
        let cases = [
            (s("wheat"), true, 1.0 / 3.0),
            (s("wheat"), false, 1.0 / 7.0),
            (aged("pumpkin_stem", 2), true, 1.0 / 3.0),
            (pitcher("lower", 0), false, 1.0 / 7.0),
        ];
        for (seed, (state, wet, chance)) in (100..).zip(cases) {
            let mut world = MemoryWorld::new();
            soil(&mut world, C, if wet { 7 } else { 0 });
            let count = changes(&mut world, C, state, n, seed);
            assert!(
                within_5_sigma(count, n, chance),
                "{}: {count} of {n} vs {chance}",
                state::name(state)
            );
        }

        // Fields through `MemoryWorld::step`: wheat at age 0, speed S, T steps.
        let speed = 1024;
        let steps = 20;
        let mut world = MemoryWorld::new();
        world.context().rules.random_tick_speed = speed;
        let y = 64;
        // Watered rows (speed 10, p 1/3): water lines at z 0, 8, 16 and 24 at the farmland's
        // level, farmland between them, rows of wheat at z 2, 4, 6, 10, ... (two apart: no
        // neighbours across rows), x 1..=28 on farmland x 0..=29.
        let mut wet = Vec::new();
        for z in 0..=24 {
            for x in 0..=29 {
                let below = if z % 8 == 0 { s("water") } else { farmland(7) };
                world.put(p(x, y - 1, z), below);
                if z % 8 != 0 && z % 2 == 0 && (1..=28).contains(&x) {
                    world.put(p(x, y, z), s("wheat"));
                    wet.push(p(x, y, z));
                }
            }
        }
        // A dense dry field (speed (1 + 1 + 2) / 2, p 1/13): x and z 72..=87 on dry farmland
        // 71..=88 whose rim carries fence gates, which keep it farmland.
        let mut dry = Vec::new();
        for x in 71..=88 {
            for z in 71..=88 {
                world.put(p(x, y - 1, z), farmland(0));
                if (72..=87).contains(&x) && (72..=87).contains(&z) {
                    world.put(p(x, y, z), s("wheat"));
                    dry.push(p(x, y, z));
                } else {
                    world.put(p(x, y, z), s("oak_fence_gate"));
                }
            }
        }
        for (blocks, expected) in [(&wet, 10.0), (&dry, 2.0)] {
            for &pos in blocks {
                assert_eq!(growth_speed(&world, s("wheat"), pos), expected, "{pos:?}");
            }
        }
        world.step(steps);
        let draws = u32::try_from(speed).unwrap() * steps;
        for (blocks, chance) in [(&wet, 1.0 / 3.0), (&dry, 1.0 / 13.0)] {
            let sum: i32 = blocks.iter().map(|&pos| age(world.state(pos))).sum();
            let (mean, variance) = capped_binomial(draws, chance / 4096.0, 7);
            let k = f64::from(u32::try_from(blocks.len()).unwrap());
            let (expected, sigma) = (k * mean, (k * variance).sqrt());
            assert!(
                (f64::from(sum) - expected).abs() <= 5.0 * sigma,
                "{} wheat at p {chance}: sum {sum} vs {expected:.1} ± {sigma:.1}",
                blocks.len()
            );
        }
        // The farmland kept its moisture and nothing turned to dirt.
        assert_eq!(world.state(p(4, y - 1, 4)), farmland(7));
        assert_eq!(world.state(p(71, y - 1, 71)), farmland(0));
    }
}
